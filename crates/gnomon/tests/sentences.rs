//! Seam 1 for storing a Sentence (ADR-0013, `0004_search.sql`): the Pipeline
//! stores the Sentence of one Edge Version after the Version commits, through
//! the Rust core's Store API against real Postgres. Its token rows and BM25
//! counts are written in the same transaction, so full-text Search finds the
//! Version at commit. A replaced Sentence's old embedding goes with it. The
//! adversarial cases live in sql_boundary.rs, and the gap listing in gaps.rs.

#![allow(clippy::unwrap_used)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use gnomon::model::{
    AttemptBudget, ModelClient, ModelError, ModelFuture, ModelReply, ModelRequest, Models,
};
use gnomon::pipeline::{Ontology, Pipeline};
use gnomon::{
    AsOf, EpisodeId, Error, Gap, Scope, StageStatus, StageWrite, ValidTime, VersionId, Versioned,
};
use serde_json::json;
use support::branches;
use support::erasure::{
    SCOPE, World, assert_no_unused_full_vector, assert_search_counts_match_the_token_rows, at,
};
use support::vectors::{Rng, embed_text, text_hash};
use tokio_postgres::Client;
use tokio_postgres::types::Type;
use uuid::Uuid;

fn now() -> AsOf {
    AsOf::current(at(2024, 6, 1))
}

/// An account, a company and an Edge between them, with no Sentence yet.
async fn owned(w: &World) -> (gnomon::EdgeId, VersionId) {
    let e = w.episode(at(2024, 1, 1), None).await;
    let ada = w
        .node("account", e, ValidTime::UNKNOWN, json!({ "name": "Ada" }))
        .await;
    let acme = w
        .node("company", e, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;
    let owns = w
        .edge(ada, acme, e, ValidTime::UNKNOWN, json!({ "share": 7 }))
        .await;
    let version = w.current_edge_version(owns, at(2024, 6, 1)).await;
    (owns, version)
}

/// Every Version row, with its Recorded time and values, read past RLS.
async fn versions(admin: &Client) -> Vec<(Uuid, String, String, String)> {
    admin
        .query_typed(
            "select id, recorded_from::text, recorded_to::text, props::text
             from gnomon.version order by id",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
        .collect()
}

async fn found(w: &World, query: &str) -> Vec<Versioned> {
    branches::full_text(&w.caller(), w.tenant, query, now(), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.of)
        .collect()
}

#[tokio::test]
async fn storing_a_sentence_creates_no_version_changes_no_recorded_time_and_is_found_at_once() {
    let w = World::new().await;
    let (owns, version) = owned(&w).await;
    let admin = w.db.admin().await;
    let before = versions(&admin).await;
    assert_eq!(found(&w, "holds").await, vec![]);

    w.caller()
        .store_sentence(
            w.tenant,
            version,
            "Ada holds seven percent of Acme",
            w.erasure_count(SCOPE).await,
        )
        .await
        .unwrap();

    assert_eq!(
        versions(&admin).await,
        before,
        "no Version is added, removed or changed"
    );
    let read = w
        .caller()
        .read_edge(w.tenant, owns, now())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read.id, version);
    assert_eq!(
        read.sentence.as_deref(),
        Some("Ada holds seven percent of Acme")
    );
    // The next call finds it by a word only the Sentence holds, before any
    // embedding exists.
    assert_eq!(found(&w, "holds").await, vec![Versioned::Edge(owns)]);
    let embeddings: i64 = admin
        .query_typed("select count(*) from gnomon.embedding", &[])
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(embeddings, 0);
    assert_search_counts_match_the_token_rows(&admin).await;
}

#[tokio::test]
async fn a_sentences_words_and_counts_are_written_in_its_own_transaction() {
    let w = World::new().await;
    let (owns, version) = owned(&w).await;
    let search = "select edge_id from gnomon.search_full_text($1, 'holds', $2, null, 10)";
    let store = "select gnomon.store_sentence($1, $2, 'Ada holds seven percent of Acme', 0)";

    // Inside the transaction that stores it, the Sentence's words are found
    // already, with the transaction's own changes to the counts.
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;
    tx.execute_typed(
        store,
        &[(&w.tenant.0, Type::UUID), (&version.0, Type::UUID)],
    )
    .await
    .unwrap();
    let rows = tx
        .query_typed(
            search,
            &[
                (&w.tenant.0, Type::UUID),
                (&at(2024, 6, 1), Type::TIMESTAMPTZ),
            ],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get::<_, Uuid>(0), owns.0);
    tx.rollback().await.unwrap();

    // A rolled-back store leaves no Sentence, no word and no count.
    let admin = w.db.admin().await;
    assert_eq!(w.sentence_of(version).await, None);
    assert_eq!(found(&w, "holds").await, vec![]);
    assert_search_counts_match_the_token_rows(&admin).await;

    // Committed, the counts are applied at commit and match the token rows.
    let tx = w.raw(&mut client).await;
    tx.execute_typed(
        store,
        &[(&w.tenant.0, Type::UUID), (&version.0, Type::UUID)],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(found(&w, "holds").await, vec![Versioned::Edge(owns)]);
    assert_search_counts_match_the_token_rows(&admin).await;
}

#[tokio::test]
async fn storing_again_replaces_the_sentence_and_its_words() {
    let w = World::new().await;
    let (owns, version) = owned(&w).await;
    let admin = w.db.admin().await;
    let before = versions(&admin).await;
    w.caller()
        .store_sentence(
            w.tenant,
            version,
            "Ada holds seven percent of Acme",
            w.erasure_count(SCOPE).await,
        )
        .await
        .unwrap();
    w.caller()
        .store_sentence(
            w.tenant,
            version,
            "Ada owns a stake in Acme",
            w.erasure_count(SCOPE).await,
        )
        .await
        .unwrap();

    assert_eq!(
        w.sentence_of(version).await.as_deref(),
        Some("Ada owns a stake in Acme")
    );
    assert_eq!(found(&w, "holds").await, vec![]);
    assert_eq!(found(&w, "stake").await, vec![Versioned::Edge(owns)]);
    assert_search_counts_match_the_token_rows(&admin).await;

    // The same text again changes nothing.
    w.caller()
        .store_sentence(
            w.tenant,
            version,
            "Ada owns a stake in Acme",
            w.erasure_count(SCOPE).await,
        )
        .await
        .unwrap();
    assert_eq!(found(&w, "stake").await, vec![Versioned::Edge(owns)]);
    assert_eq!(versions(&admin).await, before);
    assert_search_counts_match_the_token_rows(&admin).await;
}

/// The search texts of a Scope's Edge Versions that have bits, and its full
/// vectors, read past RLS: `(version, hash)` and the hashes.
async fn embeddings(admin: &Client, scope: &str) -> (Vec<(Uuid, String)>, Vec<String>) {
    let bits = admin
        .query_typed(
            "select t.version_id, t.text_hash from gnomon.search_text t
             join gnomon.version v on v.id = t.version_id and v.edge_id is not null
             where t.scope = $1 and t.q is not null order by 1, 2",
            &[(&scope, Type::TEXT)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    let full = admin
        .query_typed(
            "select text_hash from gnomon.embedding where scope = $1 order by 1",
            &[(&scope, Type::TEXT)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    (bits, full)
}

#[tokio::test]
async fn replacing_a_sentence_removes_its_old_embedding_from_vector_search_and_the_tables() {
    let w = World::new().await;
    let (owns, version) = owned(&w).await;
    let admin = w.db.admin().await;
    let mut rng = Rng::new(26);
    let (old_vector, new_vector) = (rng.unit(), rng.unit());
    let old = "Ada holds seven percent of Acme";
    w.caller()
        .store_sentence(w.tenant, version, old, w.erasure_count(SCOPE).await)
        .await
        .unwrap();
    embed_text(&w, "support", old, &old_vector).await.unwrap();
    let hits = branches::vector(&w.caller(), w.tenant, &old_vector, now(), 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].of, Versioned::Edge(owns));

    let new = "Ada owns a stake in Acme";
    w.caller()
        .store_sentence(w.tenant, version, new, w.erasure_count(SCOPE).await)
        .await
        .unwrap();

    // The old text's bits and full vector are gone, so vector Search no
    // longer finds the Version by them, and nothing of the old text is left
    // for an Erasure to miss.
    assert_eq!(
        branches::vector(&w.caller(), w.tenant, &old_vector, now(), 10)
            .await
            .unwrap(),
        vec![]
    );
    assert_eq!(embeddings(&admin, "support").await, (vec![], vec![]));
    assert_no_unused_full_vector(&admin).await;

    // The new Sentence is embedded as any other.
    let new_hash = text_hash(&w, new).await;
    embed_text(&w, "support", new, &new_vector).await.unwrap();
    let hits = branches::vector(&w.caller(), w.tenant, &new_vector, now(), 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].version, version);
    assert_eq!(
        embeddings(&admin, "support").await,
        (vec![(version.0, new_hash.clone())], vec![new_hash])
    );
}

#[tokio::test]
async fn storing_the_same_sentence_again_keeps_its_embedding() {
    let w = World::new().await;
    let (owns, version) = owned(&w).await;
    let v = Rng::new(27).unit();
    let text = "Ada holds seven percent of Acme";
    w.caller()
        .store_sentence(w.tenant, version, text, w.erasure_count(SCOPE).await)
        .await
        .unwrap();
    embed_text(&w, "support", text, &v).await.unwrap();

    w.caller()
        .store_sentence(w.tenant, version, text, w.erasure_count(SCOPE).await)
        .await
        .unwrap();

    let hits = branches::vector(&w.caller(), w.tenant, &v, now(), 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].of, Versioned::Edge(owns));
}

#[tokio::test]
async fn a_caller_of_two_scopes_stores_a_sentence_in_its_versions_own_scope() {
    // An Edge of billing is written first, then one of support, and this
    // caller writes in both.
    let w = World::new().await;
    let billing = w
        .episode_in("billing", at(2024, 1, 1), "a billing Episode")
        .await;
    let a = w
        .node_in("billing", "account", billing, json!({ "name": "Cy" }))
        .await;
    let b = w
        .node_in("billing", "company", billing, json!({ "name": "Globex" }))
        .await;
    w.edge_in("billing", a, b, billing, json!({ "share": 3 }))
        .await;
    let (owns, version) = owned(&w).await;

    w.seeing(&["support", "billing"])
        .store_sentence(
            w.tenant,
            version,
            "Ada holds seven percent of Acme",
            w.erasure_count(SCOPE).await,
        )
        .await
        .unwrap();

    assert_eq!(
        w.sentence_of(version).await.as_deref(),
        Some("Ada holds seven percent of Acme")
    );
    assert_eq!(found(&w, "seven").await, vec![Versioned::Edge(owns)]);
}

#[tokio::test]
async fn replacing_a_sentence_keeps_a_full_vector_another_version_or_a_name_still_uses() {
    let w = World::new().await;
    let (_, version) = owned(&w).await;
    let admin = w.db.admin().await;
    let mut rng = Rng::new(27);
    let shared = "Acme Holdings";
    let shared_hash = text_hash(&w, shared).await;
    let vector = rng.unit();

    // Another Edge's Version and a Node's name have the same text, and use
    // the same full vector.
    let e = w.episode(at(2024, 1, 2), None).await;
    let bob = w
        .node("account", e, ValidTime::UNKNOWN, json!({ "name": "Bob" }))
        .await;
    let holdings = w
        .node("company", e, ValidTime::UNKNOWN, json!({ "name": shared }))
        .await;
    let other_edge = w
        .edge(bob, holdings, e, ValidTime::UNKNOWN, json!({ "share": 1 }))
        .await;
    let other = w.current_edge_version(other_edge, at(2024, 6, 1)).await;
    for v in [version, other] {
        w.caller()
            .store_sentence(w.tenant, v, shared, w.erasure_count(SCOPE).await)
            .await
            .unwrap();
    }
    embed_text(&w, "support", shared, &vector).await.unwrap();

    w.caller()
        .store_sentence(
            w.tenant,
            version,
            "Ada owns a stake in Acme",
            w.erasure_count(SCOPE).await,
        )
        .await
        .unwrap();

    // Only the replaced Version's bits go. The full vector stays while the
    // other Version's row uses it.
    let (bits, full) = embeddings(&admin, "support").await;
    assert_eq!(bits, vec![(other.0, shared_hash.clone())]);
    assert_eq!(full, vec![shared_hash.clone()]);

    // With that Version's Sentence replaced too, the Node's name and text
    // still use it.
    w.caller()
        .store_sentence(
            w.tenant,
            other,
            "Bob owns one percent of Acme Holdings",
            w.erasure_count(SCOPE).await,
        )
        .await
        .unwrap();
    let (bits, full) = embeddings(&admin, "support").await;
    assert_eq!(bits, vec![]);
    assert_eq!(full, vec![shared_hash]);
    let resolved = w
        .caller()
        .resolve(w.tenant, &gnomon::Mention::embedding(&vector), 5)
        .await
        .expect("the name is still matched by its vector");
    assert_eq!(resolved[0].node, holdings);
}

#[tokio::test]
async fn a_node_version_a_version_the_caller_cannot_see_and_an_empty_sentence_are_refused() {
    let w = World::new().await;
    let (_, version) = owned(&w).await;
    let e = w.episode(at(2024, 1, 1), None).await;
    let node = w
        .node(
            "company",
            e,
            ValidTime::UNKNOWN,
            json!({ "name": "Initech" }),
        )
        .await;
    let node_version = w.read(node, at(2024, 6, 1)).await.unwrap().id;
    let billing = w
        .episode_in("billing", at(2024, 1, 1), "a billing Episode")
        .await;
    let a = w
        .node_in("billing", "account", billing, json!({ "name": "Cy" }))
        .await;
    let b = w
        .node_in("billing", "company", billing, json!({ "name": "Globex" }))
        .await;
    let billing_edge = w
        .edge_in("billing", a, b, billing, json!({ "share": 3 }))
        .await;
    let billing_version = w
        .worker_in("billing")
        .read_edge(w.tenant, billing_edge, now())
        .await
        .unwrap()
        .unwrap()
        .id;

    for (v, what) in [
        (node_version, "a Node Version"),
        (billing_version, "another Scope's Edge Version"),
        (VersionId(Uuid::new_v4()), "no Version at all"),
    ] {
        // Whatever count it comes with: there is no Scope to check it in.
        let refused = w
            .caller()
            .store_sentence(w.tenant, v, "A Sentence.", w.erasure_count(SCOPE).await + 1)
            .await
            .unwrap_err();
        assert!(
            matches!(refused, Error::InvalidWrite(_)),
            "{what}: {refused:?}"
        );
    }
    for empty in ["", "   "] {
        let refused = w
            .caller()
            .store_sentence(w.tenant, version, empty, w.erasure_count(SCOPE).await)
            .await
            .unwrap_err();
        assert_eq!(
            refused.sqlstate(),
            Some(tokio_postgres::error::SqlState::INVALID_PARAMETER_VALUE.code()),
            "{empty:?}: {refused:?}"
        );
    }
    let refused = w
        .caller()
        .store_sentence(
            support::tenant(),
            version,
            "A Sentence.",
            w.erasure_count(SCOPE).await,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(refused, Error::TenantMismatch(_)),
        "another Tenant: {refused:?}"
    );
    assert_eq!(w.sentence_of(version).await, None);
    assert_eq!(w.sentence_of(billing_version).await, None);
}

#[tokio::test]
async fn a_sentence_of_a_closed_version_is_stored_and_found_as_of_then() {
    let w = World::new().await;
    let (owns, first) = owned(&w).await;
    let written = w
        .caller()
        .read_edge(w.tenant, owns, now())
        .await
        .unwrap()
        .unwrap()
        .recorded_from;
    let later = w.episode(at(2024, 2, 1), None).await;
    w.write_edge(owns, later, ValidTime::UNKNOWN, json!({ "share": 9 }))
        .await;
    assert_ne!(w.current_edge_version(owns, at(2024, 6, 1)).await, first);

    // The Pipeline may store a Sentence after a later write closed its
    // Version. It is found at a known-at instant the Version held.
    w.caller()
        .store_sentence(
            w.tenant,
            first,
            "Ada holds seven percent of Acme",
            w.erasure_count(SCOPE).await,
        )
        .await
        .unwrap();
    let past = branches::full_text(
        &w.caller(),
        w.tenant,
        "holds",
        AsOf::at(at(2024, 6, 1), written),
        10,
    )
    .await
    .unwrap();
    assert_eq!(past.len(), 1);
    assert_eq!(past[0].version, first);
    assert_eq!(found(&w, "holds").await, vec![]);
}

#[tokio::test]
async fn a_sentence_commits_with_the_stage_records_of_its_transaction() {
    let w = World::new().await;
    let (_, version) = owned(&w).await;
    let e = w.episode(at(2024, 3, 1), None).await;
    let caller = w.caller();
    let mut tx = caller.transaction(w.tenant).await.unwrap();
    tx.store_sentence(
        version,
        "Ada holds seven percent of Acme",
        w.erasure_count(SCOPE).await,
    )
    .await
    .unwrap();
    tx.write_stages(&[StageWrite::pending(e, "embeddings")])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let records = w.caller().stage_records(w.tenant, e).await.unwrap();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].stage, "embeddings");

    // A refused store fails its transaction, which then commits nothing.
    let f = w.episode(at(2024, 3, 2), None).await;
    let mut tx = caller.transaction(w.tenant).await.unwrap();
    let refused = tx
        .store_sentence(
            VersionId(Uuid::new_v4()),
            "A Sentence.",
            w.erasure_count(SCOPE).await,
        )
        .await;
    assert!(
        matches!(refused, Err(gnomon::Error::InvalidWrite(_))),
        "{refused:?}"
    );
    let _ = tx
        .write_stages(&[StageWrite::pending(f, "embeddings")])
        .await;
    assert!(matches!(tx.commit().await, Err(gnomon::Error::RolledBack)));
    assert_eq!(w.caller().stage_records(w.tenant, f).await.unwrap(), vec![]);
}

#[tokio::test]
async fn a_sentence_erase_episode_removes_for_a_lost_name_is_listed_again_and_stored_again() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    let ada = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "name": "Ada" }))
        .await;
    // Only e names the company, and f states the Edge to it.
    let acme = w
        .node("company", e, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;
    let owns = w
        .edge(ada, acme, f, ValidTime::UNKNOWN, json!({ "share": 7 }))
        .await;
    let version = w.current_edge_version(owns, at(2024, 6, 1)).await;
    w.store_sentence(version, "Ada holds seven percent of Acme")
        .await;

    w.erase(e).await;

    assert_eq!(w.sentence_of(version).await, None);
    assert_eq!(found(&w, "percent").await, vec![]);
    let gaps = w
        .caller()
        .list_gaps(w.tenant, &Scope::new(SCOPE), None, 100)
        .await
        .unwrap()
        .gaps;
    assert!(
        gaps.contains(&Gap::Sentence {
            version,
            edge: owns
        }),
        "{gaps:?}"
    );
    w.store_sentence(version, "Ada holds seven percent of a company")
        .await;
    assert_eq!(found(&w, "percent").await, vec![Versioned::Edge(owns)]);
}

#[tokio::test]
async fn a_scopes_erasure_count_holds_while_nothing_is_erased() {
    let w = World::new().await;
    let read = w.erasure_count(SCOPE).await;
    assert_eq!(read, 0, "no Erasure has reached the Scope");
    let (_, version) = owned(&w).await;

    w.caller()
        .store_sentence(w.tenant, version, "Ada holds seven percent of Acme", read)
        .await
        .unwrap();

    assert_eq!(
        w.erasure_count(SCOPE).await,
        read,
        "a write advances nothing"
    );
}

#[tokio::test]
async fn a_sentence_written_from_a_count_an_erasure_moved_is_refused_and_writes_nothing() {
    let w = World::new().await;
    let (_, version) = owned(&w).await;
    let read = w.erasure_count(SCOPE).await;
    // An Erasure in the Scope that leaves the Version as it was.
    let e = w.episode(at(2024, 3, 1), None).await;
    let bob = w
        .node("account", e, ValidTime::UNKNOWN, json!({ "name": "Bob" }))
        .await;
    w.erase_node(bob).await;

    let refused = w
        .caller()
        .store_sentence(w.tenant, version, "Ada holds seven percent of Bob", read)
        .await;

    assert_count_moved(refused);
    assert_eq!(w.sentence_of(version).await, None);
    assert_eq!(found(&w, "percent").await, vec![]);
    assert_search_counts_match_the_token_rows(&w.db.admin().await).await;

    // Read again, the write goes through.
    let read = w.erasure_count(SCOPE).await;
    w.caller()
        .store_sentence(w.tenant, version, "Ada holds seven percent of Acme", read)
        .await
        .unwrap();
    assert_eq!(found(&w, "percent").await.len(), 1);
}

#[tokio::test]
async fn a_sentence_write_cannot_leave_the_erasure_count_out() {
    let w = World::new().await;
    let (_, version) = owned(&w).await;
    let mut client = w.db.login().await;
    let tx = w.raw(&mut client).await;

    let refused = tx
        .execute_typed(
            "select gnomon.store_sentence($1, $2, 'Ada holds seven percent of Acme', null)",
            &[(&w.tenant.0, Type::UUID), (&version.0, Type::UUID)],
        )
        .await
        .unwrap_err();

    assert_eq!(refused.code().map(|c| c.code()), Some("22023"), "{refused}");
    tx.rollback().await.unwrap();
    assert_eq!(w.sentence_of(version).await, None);
}

fn assert_count_moved(refused: Result<(), Error>) {
    match refused {
        Err(Error::Database(d)) => {
            assert_eq!(d.code(), Some(gnomon::ERASURE_COUNT_MOVED), "{d}");
        }
        other => panic!("expected the refusal of a moved count, got {other:?}"),
    }
}

/// An Edge from Ada to Acme and one from Acme to Bob. Only `named` states
/// Ada's name, so Erase Episode of it takes the name from Ada and removes the
/// Sentences of Ada's Edges, and it locks neither Edge.
struct Chain {
    w: World,
    /// The Episode that states both Edges, and Acme's and Bob's names.
    stated: EpisodeId,
    named: EpisodeId,
    ada: gnomon::NodeId,
    acme: gnomon::NodeId,
    ada_acme: VersionId,
    acme_bob: VersionId,
}

async fn chain() -> Chain {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let named = w.episode(at(2024, 2, 1), None).await;
    let ada = w
        .node(
            "account",
            named,
            ValidTime::UNKNOWN,
            json!({ "name": "Ada" }),
        )
        .await;
    let acme = w
        .node("company", f, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;
    let bob = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "name": "Bob" }))
        .await;
    let first = w
        .edge(ada, acme, f, ValidTime::UNKNOWN, json!({ "share": 7 }))
        .await;
    let second = w
        .edge(bob, acme, f, ValidTime::UNKNOWN, json!({ "share": 8 }))
        .await;
    let ada_acme = w.current_edge_version(first, at(2024, 6, 1)).await;
    let acme_bob = w.current_edge_version(second, at(2024, 6, 1)).await;
    Chain {
        w,
        stated: f,
        named,
        ada,
        acme,
        ada_acme,
        acme_bob,
    }
}

#[tokio::test]
async fn a_sentence_write_waits_for_a_running_erasure_of_its_scope_and_is_refused() {
    // Each leaves the Edge of Bob and takes no lock of it.
    for erasure in ["episode", "node"] {
        let c = chain().await;
        let w = &c.w;
        let caller = w.caller();
        let read = w.erasure_count(SCOPE).await;
        let lonely = w
            .node(
                "account",
                c.named,
                ValidTime::UNKNOWN,
                json!({ "plan": "pro" }),
            )
            .await;
        let mut erasing = caller.transaction(w.tenant).await.unwrap();
        if erasure == "episode" {
            erasing.erase_episode(c.named).await.unwrap();
        } else {
            erasing.erase_node(lonely).await.unwrap();
        }
        // A read made while the Erasure runs sees the count from before it.
        assert_eq!(w.erasure_count(SCOPE).await, read, "{erasure}");

        let writer = w.caller();
        let mut writing =
            Box::pin(writer.store_sentence(w.tenant, c.acme_bob, "Bob owns Acme", read));
        tokio::select! {
            done = &mut writing => panic!("{erasure}: the write did not wait: {done:?}"),
            () = w.until_waiting(1) => {}
        }
        erasing.commit().await.unwrap();

        assert_count_moved(writing.await);
        assert_eq!(w.sentence_of(c.acme_bob).await, None, "{erasure}");
    }
}

#[tokio::test]
async fn erase_episode_waits_for_a_running_sentence_write_and_removes_what_it_stored() {
    let c = chain().await;
    let w = &c.w;
    let read = w.erasure_count(SCOPE).await;
    let caller = w.caller();
    let mut writing = caller.transaction(w.tenant).await.unwrap();
    writing
        .store_sentence(c.ada_acme, "Ada owns seven percent of Acme", read)
        .await
        .unwrap();

    let eraser = w.caller();
    let mut erasing = Box::pin(eraser.erase_episode(w.tenant, c.named));
    tokio::select! {
        done = &mut erasing => panic!("the Erasure did not wait: {done:?}"),
        () = w.until_waiting(1) => {}
    }
    writing.commit().await.unwrap();
    erasing.await.unwrap();

    assert!(w.exists("node", c.ada.0).await, "Ada stays, with no name");
    assert_eq!(w.sentence_of(c.ada_acme).await, None);
    assert_eq!(found(w, "seven").await, vec![]);
    assert_eq!(w.erasure_count(SCOPE).await, read + 1);
    assert_count_moved(
        w.caller()
            .store_sentence(w.tenant, c.ada_acme, "Ada owns Acme", read)
            .await,
    );
}

/// The Pipeline stores a batch of Sentences in one transaction, which holds
/// the count's lock from the first of them.
#[tokio::test]
async fn a_batch_of_sentences_does_not_deadlock_with_an_erasure_of_a_later_edge() {
    for erasure in ["edge", "episode"] {
        let c = chain().await;
        let w = &c.w;
        let read = w.erasure_count(SCOPE).await;
        let caller = w.caller();
        // Only this Episode states the Edge, so each Erasure locks and
        // erases it.
        let said = w.episode(at(2024, 3, 1), None).await;
        let owns = w
            .edge(
                c.ada,
                c.acme,
                said,
                ValidTime::UNKNOWN,
                json!({ "share": 9 }),
            )
            .await;
        let last = w.current_edge_version(owns, at(2024, 6, 1)).await;
        let mut writing = caller.transaction(w.tenant).await.unwrap();
        writing
            .store_sentence(c.acme_bob, "Bob owns Acme", read)
            .await
            .unwrap();

        let eraser = w.caller();
        let mut erasing = Box::pin(async {
            let mut tx = eraser.transaction(w.tenant).await?;
            if erasure == "edge" {
                tx.erase_edge(owns).await?;
            } else {
                tx.erase_episode(said).await?;
            }
            tx.commit().await
        });
        tokio::select! {
            done = &mut erasing => panic!("{erasure}: the Erasure did not wait: {done:?}"),
            () = w.until_waiting(1) => {}
        }
        let batch = async {
            writing
                .store_sentence(last, "Ada owns nine percent of Acme", read)
                .await?;
            writing.commit().await
        };
        let (erased, stored) = tokio::join!(erasing, batch);

        stored.unwrap_or_else(|e| panic!("{erasure}: the batch failed: {e:?}"));
        erased.unwrap_or_else(|e| panic!("{erasure}: the Erasure failed: {e:?}"));
        assert_eq!(
            w.sentence_of(c.acme_bob).await.as_deref(),
            Some("Bob owns Acme"),
            "{erasure}"
        );
        assert_eq!(w.sentence_of(last).await, None, "{erasure}");
    }
}

#[tokio::test]
async fn a_caller_of_two_scopes_reads_and_writes_by_each_scopes_own_count() {
    let w = World::new().await;
    let (_, version) = owned(&w).await;
    let e = w.episode(at(2024, 3, 1), None).await;
    let lonely = w
        .node("account", e, ValidTime::UNKNOWN, json!({ "plan": "pro" }))
        .await;
    w.erase_node(lonely).await;
    w.erase_scope("billing").await;
    w.erase_scope("billing").await;
    let both = w.seeing(&[SCOPE, "billing"]);

    for (scope, count) in [(SCOPE, 1), ("billing", 2)] {
        let read = both.erasure_count(w.tenant, &Scope::new(scope)).await;
        assert_eq!(read.unwrap(), count, "{scope}");
    }

    // The Version is of support, so support's count writes it.
    assert_count_moved(
        both.store_sentence(w.tenant, version, "Ada owns Acme", 2)
            .await,
    );
    both.store_sentence(w.tenant, version, "Ada owns Acme", 1)
        .await
        .unwrap();
}

/// A small model that erases an Episode while it answers its first Sentence
/// call, and states what each request it gets tells it.
struct ErasesMeanwhile {
    w: Arc<World>,
    erase: Mutex<Option<EpisodeId>>,
    asked: Mutex<Vec<String>>,
}

impl ModelClient for ErasesMeanwhile {
    fn complete<'a>(&'a self, request: &'a ModelRequest) -> ModelFuture<'a> {
        Box::pin(async move {
            if request.schema["properties"].get("sentences").is_none() {
                return Err(ModelError::CutOff);
            }
            let text = &request.messages[0].text;
            self.asked.lock().unwrap().push(text.clone());
            let erase = self.erase.lock().unwrap().take();
            if let Some(episode) = erase {
                self.w.erase(episode).await;
            }
            let versions: Vec<serde_json::Value> =
                serde_json::from_str(text.split_once('\n').unwrap().1).unwrap();
            let sentences: Vec<_> = versions
                .iter()
                .map(|v| {
                    let (source, target) = (&v["source"], &v["target"]);
                    json!({ "index": v["index"], "sentence": format!("{source} owns {target}") })
                })
                .collect();
            Ok(ModelReply::new(
                json!({ "sentences": sentences }).to_string(),
            ))
        })
    }
}

/// The Pipeline reads the count before what it gives the model, and passes
/// that count with the reply. So a Sentence that holds a name erased during
/// the call is never stored, and only a new call writes the next one.
#[tokio::test]
async fn a_sentence_the_model_wrote_while_its_input_was_erased_is_never_stored() {
    for path in ["stage", "maintain"] {
        let c = chain().await;
        let (named, stated, ada_acme) = (c.named, c.stated, c.ada_acme);
        let w = Arc::new(c.w);
        let model = Arc::new(ErasesMeanwhile {
            w: w.clone(),
            erase: Mutex::new(Some(named)),
            asked: Mutex::default(),
        });
        let models = Models::new(model.clone(), model.clone()).with_budget(AttemptBudget {
            retries: 0,
            first_wait: Duration::ZERO,
            longest_wait: Duration::ZERO,
        });
        let ontology = Ontology {
            node_kinds: vec![],
            edge_kinds: vec![],
        };
        let pipeline = Pipeline::new(models, ontology);
        let caller = w.caller();
        let scope = Scope::new(SCOPE);

        if path == "stage" {
            caller
                .write_stages(w.tenant, &[StageWrite::pending(stated, "sentences")])
                .await
                .unwrap();
            let report = pipeline
                .run_queue(&caller, w.tenant, Duration::from_secs(60), 1)
                .await
                .unwrap();
            assert_eq!((report.stages, report.retried), (1, 1), "{report:?}");
            let records = w.stage_records_of(SCOPE, stated).await;
            assert_eq!(records[0].status, StageStatus::Retry);
        } else {
            // Whether the run reports the failure or ends on it is not of
            // interest here.
            let _ = pipeline
                .maintain(&caller, w.tenant, &scope, now().valid_at)
                .await;
        }

        let asked = std::mem::take(&mut *model.asked.lock().unwrap());
        assert_eq!(asked.len(), 1, "{path}: the refusal ends the pass");
        assert!(asked[0].contains("Ada"), "{path}: {}", asked[0]);
        for version in [c.ada_acme, c.acme_bob] {
            assert_eq!(w.sentence_of(version).await, None, "{path}");
        }

        // The next pass reads again and calls the model again.
        let _ = pipeline
            .maintain(&caller, w.tenant, &scope, now().valid_at)
            .await;
        let asked = model.asked.lock().unwrap().join("\n");
        assert!(
            !asked.is_empty() && !asked.contains("Ada"),
            "{path}: {asked}"
        );
        let sentence = w.sentence_of(ada_acme).await;
        assert!(
            sentence.as_ref().is_some_and(|s| !s.contains("Ada")),
            "{path}: {sentence:?}"
        );
    }
}
