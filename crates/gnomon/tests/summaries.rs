//! Seam 1, Summaries and Communities (ADR-0003, ADR-0014, ADR-0015,
//! `0003_reads_and_writes.sql`), through the Rust core's Store API against real
//! Postgres: writing and reading a Summary of a Node and a Community of Nodes
//! with their Citations, regenerating one by closing the old row, the one-Scope
//! rule, Tenant and Scope isolation, and Erasure of an Episode, a Node and a
//! Scope, and what an erased Edge reaches (ADR-0054). The adversarial cases
//! live in sql_boundary/summaries.rs, and the no-residue test in
//! erase_episode.rs covers all five tables.

#![allow(clippy::unwrap_used)]

mod support;

use gnomon::{
    AsOf, Community, CommunityId, DerivedCitation, EdgeId, EpisodeId, Error, KindOf, NewCommunity,
    NewEdge, NewKind, NewSummary, NodeId, Patch, Scope, SearchHit, SearchRequest, Summary,
    SummaryId, ValidTime, VersionId, Versioned,
};
use serde_json::json;
use std::collections::BTreeSet;
use support::erasure::{
    ALL_SCOPES, Residue, SCOPE, World, assert_count_moved, assert_no_residue, at, values,
};
use tokio_postgres::types::Type;
use uuid::Uuid;

const BILLING: &str = "billing";

fn summary(scope: &str, node: NodeId, content: &str, cites: &[EpisodeId]) -> NewSummary {
    NewSummary {
        scope: Scope::new(scope),
        node,
        content: content.into(),
        as_of_valid: at(2024, 6, 1),
        citations: cites.iter().map(|e| DerivedCitation::of(*e)).collect(),
    }
}

fn community(
    scope: &str,
    members: &[NodeId],
    content: &str,
    cites: &[EpisodeId],
    replaces: &[CommunityId],
) -> NewCommunity {
    NewCommunity {
        scope: Scope::new(scope),
        replaces: replaces.to_vec(),
        inherits: None,
        members: members.to_vec(),
        content: content.into(),
        as_of_valid: at(2024, 6, 1),
        citations: cites.iter().map(|e| DerivedCitation::of(*e)).collect(),
    }
}

async fn write_summary(w: &World, s: &NewSummary) -> SummaryId {
    w.write_summary(&w.seeing(ALL_SCOPES), s).await.unwrap()
}

async fn write_community(w: &World, c: &NewCommunity) -> CommunityId {
    w.write_community(&w.seeing(ALL_SCOPES), c).await.unwrap()
}

/// The current Summaries of a Node that a user of every Scope reads at a
/// valid-at instant after every `as_of_valid` the tests write.
async fn current_summaries(w: &World, node: NodeId) -> Vec<Summary> {
    w.seeing(ALL_SCOPES)
        .read_summaries(w.tenant, node, AsOf::current(at(2025, 1, 1)))
        .await
        .unwrap()
}

async fn current_communities(w: &World, node: NodeId) -> Vec<Community> {
    w.seeing(ALL_SCOPES)
        .read_communities(w.tenant, node, AsOf::current(at(2025, 1, 1)))
        .await
        .unwrap()
}

/// How many rows of a table name `id` in `column`, past RLS.
async fn rows_naming(w: &World, table: &str, column: &str, id: Uuid) -> i64 {
    w.db.admin()
        .await
        .query_typed(
            &format!("select count(*) from gnomon.{table} where {column} = $1"),
            &[(&id, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0)
}

fn assert_invalid_write<T: std::fmt::Debug>(r: Result<T, Error>, says: &str, what: &str) {
    match r {
        Err(Error::InvalidWrite(m)) => assert!(m.contains(says), "{what}: {m}"),
        other => panic!("{what}: expected an invalid write saying {says:?}, got {other:?}"),
    }
}

#[tokio::test]
async fn a_summary_of_a_node_is_read_with_its_citations_from_the_valid_at_instant_it_was_written_for()
 {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let g = w.episode(at(2024, 2, 1), None).await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    let mut new = summary(SCOPE, a, "An account on the pro plan since January.", &[f]);
    new.citations.push(DerivedCitation {
        episode: g,
        property: Some("plan".into()),
        place: Some("line 3".into()),
    });
    let id = write_summary(&w, &new).await;

    let read = current_summaries(&w, a).await;
    assert_eq!(read.len(), 1, "{read:?}");
    let s = &read[0];
    assert_eq!(s.id, id);
    assert_eq!(s.scope, Scope::new(SCOPE));
    assert_eq!(s.node, a);
    assert_eq!(s.content, "An account on the pro plan since January.");
    assert_eq!(s.as_of_valid, at(2024, 6, 1));
    assert_eq!(s.recorded_to, None, "it is current");
    let mut expected = new.citations.clone();
    expected.sort_by_key(|c| c.episode.0);
    assert_eq!(s.citations, expected);

    // At a valid-at instant before the one it was written for, a read finds
    // no Summary, and at that instant it finds this one (ADR-0015).
    for (valid_at, found) in [(at(2024, 5, 31), 0), (at(2024, 6, 1), 1)] {
        let n = w
            .caller()
            .read_summaries(w.tenant, a, AsOf::current(valid_at))
            .await
            .unwrap()
            .len();
        assert_eq!(n, found, "read at {valid_at}");
    }
}

#[tokio::test]
async fn regenerating_a_summary_closes_the_old_row_which_an_earlier_known_at_still_reads_and_deletes_nothing()
 {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let g = w.episode(at(2024, 2, 1), None).await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    let first = write_summary(&w, &summary(SCOPE, a, "first", &[f])).await;
    let first_row = current_summaries(&w, a).await.remove(0);
    let second = write_summary(&w, &summary(SCOPE, a, "second", &[f, g])).await;

    let now = current_summaries(&w, a).await;
    assert_eq!(now.len(), 1, "one current Summary per Node and Scope");
    assert_eq!((now[0].id, now[0].content.as_str()), (second, "second"));

    // The first row is closed when the second was written, and a read at a
    // known-at instant before that still finds it with its Citation.
    let then = w
        .caller()
        .read_summaries(
            w.tenant,
            a,
            AsOf::at(at(2025, 1, 1), first_row.recorded_from),
        )
        .await
        .unwrap();
    assert_eq!(then.len(), 1, "{then:?}");
    assert_eq!((then[0].id, then[0].content.as_str()), (first, "first"));
    assert_eq!(then[0].recorded_to, Some(now[0].recorded_from));
    assert_eq!(then[0].citations, vec![DerivedCitation::of(f)]);

    // Nothing was deleted: both rows and all three Citations stand.
    assert_eq!(rows_naming(&w, "summary", "node_id", a.0).await, 2);
    assert_eq!(
        rows_naming(&w, "summary_citation", "summary_id", first.0).await,
        1
    );
    assert_eq!(
        rows_naming(&w, "summary_citation", "summary_id", second.0).await,
        2
    );
}

#[tokio::test]
async fn regenerating_a_summary_its_own_transaction_wrote_replaces_that_row_alone() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let pro = json!({ "plan": "pro" });
    let a = w.node("account", f, gnomon::ValidTime::UNKNOWN, pro).await;
    let basic = json!({ "plan": "basic" });
    let b = w
        .node("account", f, gnomon::ValidTime::UNKNOWN, basic)
        .await;
    let caller = w.seeing(ALL_SCOPES);
    let mut tx = caller.transaction(w.tenant).await.unwrap();
    w.write_summary_in(&mut tx, &summary(SCOPE, a, "a first draft", &[f]))
        .await
        .unwrap();
    let other = w
        .write_summary_in(&mut tx, &summary(SCOPE, b, "the other account", &[f]))
        .await
        .unwrap();
    w.write_summary_in(&mut tx, &summary(SCOPE, a, "a second draft", &[f]))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let contents = |s: Vec<Summary>| s.into_iter().map(|s| s.content).collect::<Vec<_>>();
    assert_eq!(contents(current_summaries(&w, a).await), ["a second draft"]);
    assert_eq!(
        contents(current_summaries(&w, b).await),
        ["the other account"]
    );
    // The first draft left no row, and the other Summary keeps its Citation.
    assert_eq!(rows_naming(&w, "summary", "node_id", a.0).await, 1);
    assert_eq!(
        rows_naming(&w, "summary_citation", "summary_id", other.0).await,
        1
    );
    // Only an Erasure that removes a Summary asks for a run of maintain.
    assert_eq!(maintain_requests(&w).await, vec![]);
}

#[tokio::test]
async fn a_node_joined_by_an_edge_of_another_scope_has_one_summary_in_each_scope() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    let acme = w
        .node_in(BILLING, "company", b, json!({ "name": "Acme" }))
        .await;
    w.edge_in(BILLING, a, acme, b, json!({ "share": 5 })).await;
    write_summary(&w, &summary(SCOPE, a, "support's account", &[f])).await;
    write_summary(&w, &summary(BILLING, a, "owns 5% of Acme", &[b])).await;

    let both = current_summaries(&w, a).await;
    let seen: Vec<(&str, &str)> = both
        .iter()
        .map(|s| (s.scope.as_str(), s.content.as_str()))
        .collect();
    assert_eq!(
        seen,
        vec![(BILLING, "owns 5% of Acme"), (SCOPE, "support's account")]
    );
    // Each Scope's caller reads only its own.
    for (scope, content) in [(SCOPE, "support's account"), (BILLING, "owns 5% of Acme")] {
        let own = w
            .seeing(&[scope])
            .read_summaries(w.tenant, a, AsOf::current(at(2025, 1, 1)))
            .await
            .unwrap();
        assert_eq!(own.len(), 1, "{scope}: {own:?}");
        assert_eq!(own[0].content, content);
    }
}

#[tokio::test]
async fn a_summary_cites_only_episodes_of_its_own_scope_and_at_least_one() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let hr = w.episode_in("hr", at(2024, 1, 3), "hr's").await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    let both = w.seeing(&[SCOPE, BILLING]);

    // An Episode of another Scope the caller sees is refused by its Scope
    // (ADR-0014), and one of a Scope it cannot see is not visible.
    assert_invalid_write(
        w.write_summary(&both, &summary(SCOPE, a, "mixed", &[f, b]))
            .await,
        "cites only Episodes of its own Scope",
        "an Episode of billing in a Summary of support",
    );
    assert_invalid_write(
        w.write_summary(&both, &summary(SCOPE, a, "hidden", &[f, hr]))
            .await,
        "is not visible to the caller",
        "an Episode of a Scope the caller cannot see",
    );
    assert_invalid_write(
        w.write_summary(&both, &summary(SCOPE, a, "uncited", &[]))
            .await,
        "at least one Episode",
        "a Summary with no Citation",
    );
    // A Summary in a Scope the caller cannot see, or of a Node it cannot see.
    assert_invalid_write(
        w.write_summary(&both, &summary("hr", a, "elsewhere", &[hr]))
            .await,
        "Scope hr is not visible",
        "a Summary in a Scope the caller cannot see",
    );
    assert_invalid_write(
        w.write_summary(
            &w.seeing(&[BILLING]),
            &summary(BILLING, a, "of support's Node", &[b]),
        )
        .await,
        "is not visible to the caller",
        "a Summary of a Node the caller cannot see",
    );
    assert_eq!(rows_naming(&w, "summary", "node_id", a.0).await, 0);
}

#[tokio::test]
async fn another_tenant_and_another_scope_read_no_summary_or_community() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    write_summary(&w, &summary(SCOPE, a, "support's", &[f])).await;
    let support_community = write_community(
        &w,
        &community(SCOPE, &[a], "support's Community", &[f], &[]),
    )
    .await;
    assert_eq!(current_summaries(&w, a).await.len(), 1);
    assert_eq!(current_communities(&w, a).await.len(), 1);

    let as_of = AsOf::current(at(2025, 1, 1));
    let billing = w.seeing(&[BILLING]);
    assert!(
        billing
            .read_summaries(w.tenant, a, as_of)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        billing
            .read_communities(w.tenant, a, as_of)
            .await
            .unwrap()
            .is_empty()
    );
    // One Community by its ID is read only by a caller who sees its Scope.
    let own = w
        .seeing(&[SCOPE])
        .read_community(w.tenant, support_community, as_of)
        .await
        .unwrap()
        .expect("the Community is readable in its own Scope");
    assert_eq!(own.members, vec![a]);
    assert!(
        billing
            .read_community(w.tenant, support_community, as_of)
            .await
            .unwrap()
            .is_none()
    );
    let other = support::tenant();
    let stranger = w.store.as_worker(other, Scope::new(SCOPE), None);
    assert!(
        stranger
            .read_community(other, support_community, as_of)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        stranger
            .read_summaries(other, a, as_of)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        stranger
            .read_communities(other, a, as_of)
            .await
            .unwrap()
            .is_empty()
    );
    // Naming the first Tenant from the second's claims is refused.
    assert!(matches!(
        stranger.read_summaries(w.tenant, a, as_of).await,
        Err(Error::TenantMismatch(_))
    ));
    assert!(matches!(
        w.write_summary(&stranger, &summary(SCOPE, a, "forged", &[f]))
            .await,
        Err(Error::TenantMismatch(_))
    ));
}

#[tokio::test]
async fn a_community_is_read_with_its_nodes_and_citations_and_regenerating_it_closes_the_old_one() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let g = w.episode(at(2024, 2, 1), None).await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    let acme = w
        .node(
            "company",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "name": "Acme" }),
        )
        .await;
    let globex = w
        .node(
            "company",
            g,
            gnomon::ValidTime::UNKNOWN,
            json!({ "name": "Globex" }),
        )
        .await;
    let first = write_community(&w, &community(SCOPE, &[acme, a], "a and Acme", &[f], &[])).await;
    let first_row = current_communities(&w, a).await.remove(0);
    let mut expected_members = vec![a, acme];
    expected_members.sort_by_key(|n| n.0);
    assert_eq!(first_row.id, first);
    assert_eq!(first_row.members, expected_members);
    assert_eq!(first_row.content, "a and Acme");
    assert_eq!(first_row.citations, vec![DerivedCitation::of(f)]);
    assert_eq!(first_row.recorded_to, None);
    assert!(current_communities(&w, globex).await.is_empty());

    // Globex joins: the regenerated Community replaces the first.
    let second = write_community(
        &w,
        &community(
            SCOPE,
            &[a, acme, globex],
            "a, Acme and Globex",
            &[f, g],
            &[first],
        ),
    )
    .await;
    for node in [a, acme, globex] {
        let now = current_communities(&w, node).await;
        assert_eq!(now.len(), 1, "{now:?}");
        assert_eq!(now[0].id, second);
        assert_eq!(now[0].members.len(), 3);
    }
    let then = w
        .caller()
        .read_communities(
            w.tenant,
            a,
            AsOf::at(at(2025, 1, 1), first_row.recorded_from),
        )
        .await
        .unwrap();
    assert_eq!(then.len(), 1);
    assert_eq!(then[0].id, first);
    assert!(then[0].recorded_to.is_some(), "the first was closed");
    assert_eq!(
        rows_naming(&w, "community_member", "community_id", first.0).await,
        2,
        "nothing was deleted"
    );

    // A Community it already replaced is not current, so it cannot be
    // replaced again. Nor can a Node of no Community start one with none.
    assert_invalid_write(
        w.write_community(
            &w.caller(),
            &community(SCOPE, &[a], "again", &[f], &[first]),
        )
        .await,
        "is not a current Community",
        "replacing a closed Community",
    );
    assert_invalid_write(
        w.write_community(&w.caller(), &community(SCOPE, &[], "empty", &[f], &[]))
            .await,
        "at least one Node",
        "a Community of no Node",
    );
}

#[tokio::test]
async fn a_community_holds_only_nodes_of_its_own_scope_even_one_the_caller_sees() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    let acme = w
        .node_in(BILLING, "company", b, json!({ "name": "Acme" }))
        .await;
    // Edges of billing join both, but a Community is detected over one
    // Scope's Nodes (ADR-0014), and `a` is support's.
    w.edge_in(BILLING, a, acme, b, json!({ "share": 5 })).await;
    let both = w.seeing(&[SCOPE, BILLING]);
    assert_invalid_write(
        w.write_community(&both, &community(BILLING, &[acme, a], "across", &[b], &[]))
            .await,
        "holds only Nodes of its own Scope",
        "a Node of support in a Community of billing",
    );
    assert_invalid_write(
        w.write_community(&both, &community(SCOPE, &[a], "cites billing", &[b], &[]))
            .await,
        "cites only Episodes of its own Scope",
        "a Community citing another Scope's Episode",
    );
    let admin = w.db.admin().await;
    let n: i64 = admin
        .query_typed("select count(*) from gnomon.community", &[])
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(n, 0);
    // In billing alone it is written.
    write_community(&w, &community(BILLING, &[acme], "Acme", &[b], &[])).await;
    assert_eq!(current_communities(&w, acme).await.len(), 1);
}

#[tokio::test]
async fn a_community_replaces_only_a_current_community_of_its_own_scope() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let pro = json!({ "plan": "pro" });
    let a = w.node("account", f, gnomon::ValidTime::UNKNOWN, pro).await;
    let acme = w
        .node_in(BILLING, "company", b, json!({ "name": "Acme" }))
        .await;
    let billing = write_community(&w, &community(BILLING, &[acme], "Acme alone", &[b], &[])).await;

    let replaced = w
        .write_community(
            &w.seeing(ALL_SCOPES),
            &community(SCOPE, &[a], "the account alone", &[f], &[billing]),
        )
        .await;
    assert_invalid_write(
        replaced,
        &format!(
            "Community {} is not a current Community of Scope {SCOPE} the caller sees",
            billing.0
        ),
        "replacing a Community of another Scope",
    );
    assert_eq!(current_communities(&w, acme).await.len(), 1);
}

#[tokio::test]
async fn ending_or_replacing_a_community_takes_that_community_alone() {
    // Communities an earlier transaction wrote, and in one transaction more
    // that it ends or replaces beside one it keeps.
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let mut accounts = Vec::new();
    for plan in ["a", "c", "d", "e", "g"] {
        let values = json!({ "plan": plan });
        accounts.push(
            w.node("account", f, gnomon::ValidTime::UNKNOWN, values)
                .await,
        );
    }
    let [a, c, d, e, g] = <[NodeId; 5]>::try_from(accounts).unwrap();
    let acme = w
        .node_in(BILLING, "company", b, json!({ "name": "Acme" }))
        .await;
    let first = write_community(&w, &community(SCOPE, &[a], "a", &[f], &[])).await;
    let kept = write_community(&w, &community(SCOPE, &[c], "c", &[f], &[])).await;
    let billing = write_community(&w, &community(BILLING, &[acme], "Acme", &[b], &[])).await;

    let caller = w.seeing(ALL_SCOPES);
    let mut tx = caller.transaction(w.tenant).await.unwrap();
    let ended = w
        .write_community_in(&mut tx, &community(SCOPE, &[d], "d", &[f], &[]))
        .await
        .unwrap();
    let stays = w
        .write_community_in(&mut tx, &community(SCOPE, &[e], "e", &[f], &[]))
        .await
        .unwrap();
    let draft = w
        .write_community_in(&mut tx, &community(SCOPE, &[g], "g draft", &[f], &[]))
        .await
        .unwrap();
    let redrafted = w
        .write_community_in(&mut tx, &community(SCOPE, &[g], "g", &[f], &[draft]))
        .await
        .unwrap();
    let support = Scope::new(SCOPE);
    tx.end_community(&support, ended).await.unwrap();
    tx.end_community(&support, first).await.unwrap();
    tx.commit().await.unwrap();

    let mut current: Vec<CommunityId> = Vec::new();
    for node in [a, c, d, e, g, acme] {
        current.extend(current_communities(&w, node).await.iter().map(|c| c.id));
    }
    assert_eq!(current, [kept, stays, redrafted, billing]);
    // What the transaction wrote and then ended or replaced left no row, and
    // what it kept has its Node and its Citation.
    for (id, rows) in [(ended, 0), (draft, 0), (stays, 1), (redrafted, 1)] {
        assert_eq!(rows_naming(&w, "community", "id", id.0).await, rows);
        for table in ["community_member", "community_citation"] {
            assert_eq!(
                rows_naming(&w, table, "community_id", id.0).await,
                rows,
                "{table} of {id:?}"
            );
        }
    }

    // A Community of another Scope is not ended through this one.
    let refused = caller.end_community(w.tenant, &support, billing).await;
    assert_invalid_write(
        refused,
        &format!(
            "Community {} is not a current Community of Scope {SCOPE} the caller sees",
            billing.0
        ),
        "ending a Community of another Scope",
    );
    assert_eq!(current_communities(&w, acme).await.len(), 1);
}

#[tokio::test]
async fn ending_a_community_holds_the_lock_of_each_of_its_nodes_and_of_no_other() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let pro = json!({ "plan": "pro" });
    let held = w.node("account", f, gnomon::ValidTime::UNKNOWN, pro).await;
    let basic = json!({ "plan": "basic" });
    let other = w
        .node("account", f, gnomon::ValidTime::UNKNOWN, basic)
        .await;
    let ended = write_community(&w, &community(SCOPE, &[held], "held", &[f], &[])).await;
    write_community(&w, &community(SCOPE, &[other], "other", &[f], &[])).await;

    let caller = w.seeing(ALL_SCOPES);
    let mut tx = caller.transaction(w.tenant).await.unwrap();
    tx.end_community(&Scope::new(SCOPE), ended).await.unwrap();
    let admin = w.db.admin().await;
    let mut free = Vec::new();
    for (name, node) in [("held", held), ("other", other)] {
        let taken: bool = admin
            .query_typed(
                "select pg_try_advisory_xact_lock(gnomon.node_lock_key($1, $2))",
                &[(&w.tenant.0, Type::UUID), (&node.0, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
        if taken {
            free.push(name);
        }
    }
    tx.commit().await.unwrap();
    assert_eq!(free, ["other"], "the locks the end did not hold");
}

#[tokio::test]
async fn a_community_another_transaction_replaced_or_ended_meanwhile_is_refused() {
    // The first transaction closes the Community and holds its row. The
    // second, which read it as current, waits for the row, and then finds
    // it closed: it retries, and is refused.
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let mut accounts = Vec::new();
    for plan in ["a", "b", "c"] {
        let values = json!({ "plan": plan });
        accounts.push(
            w.node("account", f, gnomon::ValidTime::UNKNOWN, values)
                .await,
        );
    }
    let [a, b, c] = <[NodeId; 3]>::try_from(accounts).unwrap();
    for end in [false, true] {
        let old = write_community(&w, &community(SCOPE, &[a], "a", &[f], &[])).await;
        let caller = w.seeing(ALL_SCOPES);
        let mut first = caller.transaction(w.tenant).await.unwrap();
        w.write_community_in(&mut first, &community(SCOPE, &[b], "b", &[f], &[old]))
            .await
            .unwrap();
        let tenant = w.tenant;
        let count = w.count_of(&Scope::new(SCOPE)).await;
        let second = tokio::spawn({
            let store = w.db.store().await;
            async move {
                let caller = store.as_user(values(json!({
                    "role": "authenticated",
                    "app_metadata": { "tenant_id": tenant.0.to_string(), "scopes": ALL_SCOPES },
                })));
                if end {
                    caller.end_community(tenant, &Scope::new(SCOPE), old).await
                } else {
                    caller
                        .write_community(tenant, &community(SCOPE, &[c], "c", &[f], &[old]), count)
                        .await
                        .map(|_| ())
                }
            }
        });
        let admin = w.db.admin().await;
        let mut waiting = 0;
        for _ in 0..200 {
            waiting = admin
                .query_typed(
                    "select count(*) from pg_stat_activity
                     where wait_event_type = 'Lock' and datname = current_database()",
                    &[],
                )
                .await
                .unwrap()[0]
                .get::<_, i64>(0);
            if waiting >= 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(waiting, 1, "the second transaction waits on the first");
        first.commit().await.unwrap();
        let second = tokio::time::timeout(std::time::Duration::from_secs(30), second)
            .await
            .unwrap()
            .unwrap();
        assert_invalid_write(
            second,
            &format!("Community {} is not a current Community", old.0),
            if end { "ending" } else { "replacing" },
        );
        // Clear the way for the next round.
        let current = current_communities(&w, b).await;
        caller
            .end_community(w.tenant, &Scope::new(SCOPE), current[0].id)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn the_reads_of_a_scope_and_a_community_take_their_own_rows_as_of_the_instants_asked() {
    // A Summary and a Community of `a`, each regenerated once, a Community
    // of `c` citing another Episode, and a Summary of billing's Node.
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let g = w.episode(at(2024, 1, 3), None).await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let pro = json!({ "plan": "pro" });
    let a = w.node("account", f, gnomon::ValidTime::UNKNOWN, pro).await;
    let basic = json!({ "plan": "basic" });
    let c = w
        .node("account", g, gnomon::ValidTime::UNKNOWN, basic)
        .await;
    let acme = w
        .node_in(BILLING, "company", b, json!({ "name": "Acme" }))
        .await;
    write_summary(&w, &summary(SCOPE, a, "a first", &[f])).await;
    let second = write_summary(&w, &summary(SCOPE, a, "a second", &[f])).await;
    write_summary(&w, &summary(BILLING, acme, "Acme", &[b])).await;
    let old = write_community(&w, &community(SCOPE, &[a], "a first", &[f], &[])).await;
    let new = write_community(&w, &community(SCOPE, &[a], "a second", &[f], &[old])).await;
    let other = write_community(&w, &community(SCOPE, &[c], "c", &[g], &[])).await;
    let caller = w.seeing(ALL_SCOPES);
    let support = Scope::new(SCOPE);
    let late = at(2025, 1, 1);
    // `at(2024, 6, 1)` is the valid-at instant every row was written for.
    let written_for = at(2024, 6, 1);
    let too_early = at(2024, 5, 31);
    let summaries = caller
        .read_scope_summaries(w.tenant, &support, AsOf::current(late))
        .await
        .unwrap();
    let replaced_at = summaries[0].recorded_from;
    let episodes = |c: &[DerivedCitation]| c.iter().map(|c| c.episode).collect::<Vec<_>>();

    // The Scope's Summaries: at the instant the second replaced the first,
    // the second alone, with its Citation; none before the valid-at instant
    // they were written for.
    let then = caller
        .read_scope_summaries(w.tenant, &support, AsOf::at(late, replaced_at))
        .await
        .unwrap();
    let seen: Vec<_> = then
        .iter()
        .map(|s| (s.id, episodes(&s.citations)))
        .collect();
    assert_eq!(seen, [(second, vec![f])]);
    let ids = |s: &[Summary]| s.iter().map(|s| s.id).collect::<Vec<_>>();
    assert_eq!(ids(&summaries), [second], "support's alone, not billing's");
    // A Node's Summaries, likewise.
    let of_a = caller
        .read_summaries(w.tenant, a, AsOf::at(late, replaced_at))
        .await
        .unwrap();
    assert_eq!(ids(&of_a), [second]);
    let early = caller
        .read_scope_summaries(w.tenant, &support, AsOf::current(too_early))
        .await
        .unwrap();
    assert!(early.is_empty(), "{early:?}");

    // A Node's Communities: at the instant the new one replaced the old, the
    // new one alone, with its own Nodes and Citation; none too early.
    let new_row = caller
        .read_community(w.tenant, new, AsOf::current(late))
        .await
        .unwrap()
        .unwrap();
    let swapped = AsOf::at(late, new_row.recorded_from);
    let held = caller.read_communities(w.tenant, a, swapped).await.unwrap();
    let seen: Vec<_> = held
        .iter()
        .map(|k| (k.id, k.members.clone(), episodes(&k.citations)))
        .collect();
    assert_eq!(seen, [(new, vec![a], vec![f])]);
    let early = caller
        .read_communities(w.tenant, a, AsOf::current(too_early))
        .await
        .unwrap();
    assert!(early.is_empty(), "{early:?}");

    // One Community by ID, likewise.
    assert_eq!(
        (new_row.members.clone(), episodes(&new_row.citations)),
        (vec![a], vec![f])
    );
    let other_row = caller
        .read_community(w.tenant, other, AsOf::current(late))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            other_row.id,
            other_row.members,
            episodes(&other_row.citations)
        ),
        (other, vec![c], vec![g])
    );
    let read = async |id: CommunityId, as_of: AsOf| {
        caller
            .read_community(w.tenant, id, as_of)
            .await
            .unwrap()
            .map(|k| k.id)
    };
    assert_eq!(read(new, swapped).await, Some(new));
    assert_eq!(
        read(old, swapped).await,
        None,
        "the old one was closed then"
    );
    assert_eq!(read(old, AsOf::current(late)).await, None);
    let first_known = AsOf::at(
        late,
        new_row.recorded_from - jiff::SignedDuration::from_micros(1),
    );
    assert_eq!(
        read(new, first_known).await,
        None,
        "the new one was not yet held"
    );
    assert_eq!(read(new, AsOf::current(written_for)).await, Some(new));
    assert_eq!(read(new, AsOf::current(too_early)).await, None);
}

#[tokio::test]
async fn retract_episode_leaves_every_summary_and_community_as_it_was() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    write_summary(&w, &summary(SCOPE, a, "cites e", &[e])).await;
    write_community(&w, &community(SCOPE, &[a], "cites e", &[e], &[])).await;
    let (summaries, communities) = (
        current_summaries(&w, a).await,
        current_communities(&w, a).await,
    );
    w.caller().retract_episode(w.tenant, e).await.unwrap();
    assert_eq!(current_summaries(&w, a).await, summaries);
    assert_eq!(current_communities(&w, a).await, communities);
}

#[tokio::test]
async fn a_summary_or_community_that_cites_a_retracted_episode_is_refused_at_commit() {
    // A retracted Episode takes no new Citation, of a Summary or a Community
    // either (#258, ADR-0028), even beside an Episode that stands.
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    w.caller().retract_episode(w.tenant, e).await.unwrap();

    assert_invalid_write(
        w.write_summary(
            &w.seeing(ALL_SCOPES),
            &summary(SCOPE, a, "cites e", &[f, e]),
        )
        .await,
        "is retracted",
        "a Summary",
    );
    assert_invalid_write(
        w.write_community(
            &w.seeing(ALL_SCOPES),
            &community(SCOPE, &[a], "cites e", &[f, e], &[]),
        )
        .await,
        "is retracted",
        "a Community",
    );

    assert!(current_summaries(&w, a).await.is_empty());
    assert!(current_communities(&w, a).await.is_empty());
    for table in ["summary_citation", "community_citation"] {
        assert_eq!(
            rows_naming(&w, table, "episode_id", e.0).await,
            0,
            "{table}"
        );
    }
    // Without the retracted Episode, both commit.
    write_summary(&w, &summary(SCOPE, a, "cites f", &[f])).await;
    write_community(&w, &community(SCOPE, &[a], "cites f", &[f], &[])).await;
}

#[tokio::test]
async fn erase_episode_removes_every_summary_and_community_closed_or_open_that_cites_it_and_no_other()
 {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    let c = w
        .node(
            "company",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "name": "Acme" }),
        )
        .await;
    // a's Summary cited E, and its regeneration cites F alone. E is
    // retracted, which changes nothing: its Citations still count.
    let closed = write_summary(&w, &summary(SCOPE, a, "cites e", &[f, e])).await;
    let open = write_summary(&w, &summary(SCOPE, a, "cites f", &[f])).await;
    let c_summary = write_summary(&w, &summary(SCOPE, c, "c cites e", &[e])).await;
    let closed_community = write_community(&w, &community(SCOPE, &[a, c], "e's", &[e], &[])).await;
    let open_community = write_community(
        &w,
        &community(SCOPE, &[a, c], "f's", &[f], &[closed_community]),
    )
    .await;
    // A Node is in one current Community, so this one holds another Node.
    let d = w
        .node(
            "company",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "name": "Globex" }),
        )
        .await;
    let other_community =
        write_community(&w, &community(SCOPE, &[d], "e and f", &[f, e], &[])).await;
    w.caller().retract_episode(w.tenant, e).await.unwrap();

    w.erase(e).await;

    for (table, id) in [
        ("summary", closed.0),
        ("summary", c_summary.0),
        ("community", closed_community.0),
        ("community", other_community.0),
    ] {
        assert!(
            !w.exists(table, id).await,
            "{table} {id} cites E and stands"
        );
    }
    for (table, column, id) in [
        ("summary_citation", "summary_id", closed.0),
        ("summary_citation", "summary_id", c_summary.0),
        ("community_citation", "community_id", closed_community.0),
        ("community_member", "community_id", closed_community.0),
        ("community_citation", "community_id", other_community.0),
        ("community_member", "community_id", other_community.0),
        ("summary_citation", "episode_id", e.0),
        ("community_citation", "episode_id", e.0),
    ] {
        assert_eq!(
            rows_naming(&w, table, column, id).await,
            0,
            "{table}.{column}"
        );
    }
    // What cites F alone stands, and is current.
    assert!(w.exists("summary", open.0).await);
    assert!(w.exists("community", open_community.0).await);
    assert_eq!(current_summaries(&w, a).await[0].id, open);
    assert!(
        current_summaries(&w, c).await.is_empty(),
        "c's Summary goes"
    );
    let communities: Vec<CommunityId> = current_communities(&w, c)
        .await
        .into_iter()
        .map(|k| k.id)
        .collect();
    assert_eq!(communities, vec![open_community]);
}

#[tokio::test]
async fn erasing_a_node_removes_its_summaries_in_every_scope_even_one_the_caller_cannot_see_and_its_communities()
 {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let x = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    let y = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "basic" }),
        )
        .await;
    let acme = w
        .node_in(BILLING, "company", b, json!({ "name": "Acme" }))
        .await;
    w.edge_in(BILLING, x, acme, b, json!({ "share": 5 })).await;
    w.edge_in(BILLING, y, acme, b, json!({ "share": 6 })).await;
    // Summaries of x and of y in both Scopes, and Communities of support.
    let x_support = write_summary(&w, &summary(SCOPE, x, "x in support", &[f])).await;
    let x_billing = write_summary(&w, &summary(BILLING, x, "x in billing", &[b])).await;
    let y_billing = write_summary(&w, &summary(BILLING, y, "y in billing", &[b])).await;
    let y_support = write_summary(&w, &summary(SCOPE, y, "y in support", &[f])).await;
    let xy = write_community(&w, &community(SCOPE, &[x, y], "x and y", &[f], &[])).await;
    // A Node is in one current Community, so this one holds another Node.
    let z = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "basic" }),
        )
        .await;
    let just_y = write_community(&w, &community(SCOPE, &[z], "z", &[f], &[])).await;
    let billing_community =
        write_community(&w, &community(BILLING, &[acme], "Acme", &[b], &[])).await;

    // The worker of support erases x. It cannot see billing.
    let erasure = w.erase_node(x).await;
    assert_eq!(erasure.erased_nodes, vec![x]);

    for (table, id) in [
        ("summary", x_support.0),
        ("summary", x_billing.0),
        ("community", xy.0),
    ] {
        assert!(!w.exists(table, id).await, "{table} {id} of x stands");
    }
    assert_eq!(rows_naming(&w, "summary", "node_id", x.0).await, 0);
    assert_eq!(
        rows_naming(&w, "summary_citation", "summary_id", x_billing.0).await,
        0
    );
    assert_eq!(rows_naming(&w, "community_member", "node_id", x.0).await, 0);
    // Acme's Community drew on the Edge from x, which went with x.
    assert!(!w.exists("community", billing_community.0).await);
    // y is Acme's other neighbour. Its Summary in billing, which the worker
    // cannot see either, stands, and so does every row that does not draw on x
    // or on an Edge of x.
    for (table, id) in [
        ("summary", y_billing.0),
        ("summary", y_support.0),
        ("community", just_y.0),
    ] {
        assert!(w.exists(table, id).await, "{table} {id} went with x");
    }
    assert_eq!(
        rows_naming(&w, "summary_citation", "summary_id", y_billing.0).await,
        1
    );
}

#[tokio::test]
async fn erasing_a_scope_removes_its_summaries_and_communities_and_the_summaries_of_its_nodes_elsewhere()
 {
    let w = World::new().await;
    let h = w.episode_in("hr", at(2024, 1, 1), "hr's").await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let f = w.episode(at(2024, 1, 3), None).await;
    let person = w
        .node_in("hr", "account", h, json!({ "plan": "staff" }))
        .await;
    let acme = w
        .node_in(BILLING, "company", b, json!({ "name": "Acme" }))
        .await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    w.edge_in(BILLING, person, acme, b, json!({ "share": 1 }))
        .await;
    let dept = w
        .node_in("hr", "company", h, json!({ "name": "People" }))
        .await;
    w.edge_in("hr", a, dept, h, json!({ "share": 2 })).await;
    // A Node of billing that no Edge of hr or of hr's Nodes joins.
    let other = w
        .node_in(BILLING, "company", b, json!({ "name": "Other" }))
        .await;
    // hr's own Summaries and Community, among them a Summary in hr of
    // support's Node a; a Summary in billing of hr's Node; Summaries of the
    // Nodes the erased Edges join, which drew on those Edges; and rows that
    // owe nothing to hr.
    let in_hr = write_summary(&w, &summary("hr", person, "in hr", &[h])).await;
    let a_in_hr = write_summary(&w, &summary("hr", a, "a seen from hr", &[h])).await;
    let hr_community = write_community(&w, &community("hr", &[person], "hr", &[h], &[])).await;
    let person_in_billing = write_summary(&w, &summary(BILLING, person, "in billing", &[b])).await;
    let acme_in_billing = write_summary(&w, &summary(BILLING, acme, "Acme", &[b])).await;
    let a_in_support = write_summary(&w, &summary(SCOPE, a, "a", &[f])).await;
    let billing_community =
        write_community(&w, &community(BILLING, &[acme], "Acme", &[b], &[])).await;
    let other_summary = write_summary(&w, &summary(BILLING, other, "Other", &[b])).await;
    let other_community =
        write_community(&w, &community(BILLING, &[other], "Other", &[b], &[])).await;

    // The worker of hr erases hr. It cannot see billing or support.
    w.erase_scope("hr").await;

    for (table, id) in [
        ("summary", in_hr.0),
        ("summary", a_in_hr.0),
        ("community", hr_community.0),
        ("summary", person_in_billing.0),
        ("summary", acme_in_billing.0),
        ("summary", a_in_support.0),
        ("community", billing_community.0),
    ] {
        assert!(!w.exists(table, id).await, "{table} {id} stands");
    }
    for (table, id) in [
        ("summary", other_summary.0),
        ("community", other_community.0),
    ] {
        assert!(w.exists(table, id).await, "{table} {id} went with hr");
    }
    let admin = w.db.admin().await;
    for table in [
        "summary",
        "summary_citation",
        "community",
        "community_member",
        "community_citation",
    ] {
        let n: i64 = admin
            .query_typed(
                &format!("select count(*) from gnomon.{table} where scope = 'hr'"),
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(n, 0, "gnomon.{table} keeps rows of hr");
    }
}

#[tokio::test]
async fn erasing_a_scope_removes_the_sentences_other_scopes_hold_of_edges_to_its_nodes() {
    let w = World::new().await;
    let h = w.episode_in(HR, at(2024, 1, 1), "hr's").await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let person = w
        .node_in(HR, "account", h, json!({ "name": NAME, "plan": "staff" }))
        .await;
    let customer = w
        .node_in(BILLING, "account", b, json!({ "plan": "pro" }))
        .await;
    let acme = w
        .node_in(BILLING, "company", b, json!({ "name": "Acme" }))
        .await;
    // Both Edges are billing's and only billing's Episode states them. One
    // joins hr's Node, and has a closed Version beside its current one.
    let reaching = w
        .edge_in(BILLING, person, acme, b, json!({ "share": 1 }))
        .await;
    w.seeing(ALL_SCOPES)
        .write_edge(
            w.tenant,
            reaching,
            &Patch::new(b, ValidTime::UNKNOWN, values(json!({ "share": 2 }))),
        )
        .await
        .unwrap();
    let within = w
        .edge_in(BILLING, customer, acme, b, json!({ "share": 3 }))
        .await;
    let versions = edge_versions(&w, reaching).await;
    assert_eq!(versions.len(), 2, "one closed and one current");
    for v in &versions {
        w.store_sentence_in(BILLING, v.0, &format!("{NAME} owns Acme"))
            .await;
    }
    let kept = edge_versions(&w, within).await[0];
    w.store_sentence_in(BILLING, kept.0, "a customer owns Acme")
        .await;

    // The worker of hr cannot see billing.
    w.erase_scope(HR).await;

    for v in versions {
        assert_eq!(w.sentence_of(v).await, None);
    }
    assert_no_residue(
        &w.db.admin().await,
        &Residue {
            markers: NAME_MARKERS,
            ..Residue::default()
        },
    )
    .await;
    assert_eq!(
        w.sentence_of(kept).await.as_deref(),
        Some("a customer owns Acme")
    );
}

#[tokio::test]
async fn a_node_an_erasure_would_leave_bare_stays_while_a_summary_that_cites_another_episode_names_it()
 {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    // Only E describes b, but b's Summary cites F alone.
    let b = w
        .node(
            "account",
            e,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    let s = write_summary(&w, &summary(SCOPE, b, "cites f", &[f])).await;
    let erasure = w.erase(e).await;
    assert!(!erasure.erased_nodes.contains(&b), "{erasure:?}");
    assert!(w.exists("node", b.0).await, "b stays as a bare identity");
    assert!(w.exists("summary", s.0).await);
    // Erasing b itself takes its Summary.
    w.erase_node(b).await;
    assert!(!w.exists("summary", s.0).await);
}

#[tokio::test]
async fn a_summary_commits_with_the_stage_records_of_its_transaction() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let a = w
        .node(
            "account",
            f,
            gnomon::ValidTime::UNKNOWN,
            json!({ "plan": "pro" }),
        )
        .await;
    let caller = w.caller();
    let mut tx = caller.transaction(w.tenant).await.unwrap();
    w.write_summary_in(&mut tx, &summary(SCOPE, a, "with its stage", &[f]))
        .await
        .unwrap();
    tx.write_stages(&[gnomon::StageWrite::pending(f, "summaries")])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let stages: Vec<String> = w
        .stage_records_of(SCOPE, f)
        .await
        .into_iter()
        .map(|r| r.stage)
        .collect();
    assert_eq!(stages, vec!["summaries".to_owned()]);
}

/// Text only a Summary or Community that an Erasure must remove holds.
const DOOMED: &str = "doomed-8d21";

/// The Scope that holds the Edge the tests erase.
const HR: &str = "hr";

/// An Edge of hr from x to y, two Nodes of support, and another of support
/// from z to y, with a Summary or Community of each kind that drew on the hr
/// Edge and each kind that did not. All are written by hand and cite only
/// Episodes that no test erases, so only what an erased Edge reaches removes
/// them.
struct Neighbours {
    w: World,
    x: NodeId,
    edge: EdgeId,
    /// The Summaries and Communities that drew on the hr Edge or on x.
    doomed: Vec<(&'static str, Uuid)>,
    /// Those that drew on neither.
    kept: Vec<(&'static str, Uuid)>,
}

async fn neighbours() -> Neighbours {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let h = w.episode_in(HR, at(2024, 1, 3), "hr's").await;
    let x = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "plan": "pro" }))
        .await;
    let y = w
        .node("company", f, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;
    let z = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "plan": "basic" }))
        .await;
    let edge = w.edge_in(HR, x, y, h, json!({ "share": 5 })).await;
    w.edge(z, y, f, ValidTime::UNKNOWN, json!({ "share": 6 }))
        .await;

    let doomed_summary = |scope, node, cites, what: &str| {
        summary(scope, node, &format!("{DOOMED} {what}"), &[cites])
    };
    // y's Summary, then the one that closes it, and one in billing, which no
    // caller that erases reads.
    let y_closed = write_summary(&w, &doomed_summary(SCOPE, y, f, "y before")).await;
    let y_open = write_summary(&w, &doomed_summary(SCOPE, y, f, "y now")).await;
    let y_billing = write_summary(&w, &doomed_summary(BILLING, y, b, "y in billing")).await;
    // The same of x, the Edge's other end: a closed Summary, an open one and a
    // Community of its own.
    let x_closed = write_summary(&w, &doomed_summary(SCOPE, x, f, "x before")).await;
    let x_open = write_summary(&w, &doomed_summary(SCOPE, x, f, "x now")).await;
    let x_community = write_community(
        &w,
        &community(SCOPE, &[x], &format!("{DOOMED} x's group"), &[f], &[]),
    )
    .await;
    // z's Community, closed by one that holds y as well, and y's before it.
    let z_closed = write_community(&w, &community(SCOPE, &[z], "z alone", &[f], &[])).await;
    let y_community = write_community(
        &w,
        &community(SCOPE, &[y], &format!("{DOOMED} y's group"), &[f], &[]),
    )
    .await;
    let yz_community = write_community(
        &w,
        &community(
            SCOPE,
            &[y, z],
            &format!("{DOOMED} y and z"),
            &[f],
            &[y_community, z_closed],
        ),
    )
    .await;
    let z_summary = write_summary(&w, &summary(SCOPE, z, "z's", &[f])).await;
    let z_billing = write_summary(&w, &summary(BILLING, z, "z in billing", &[b])).await;

    let mut rng = support::vectors::Rng::new(3);
    for scope in [SCOPE, BILLING] {
        support::vectors::embed_every_gap(&w, scope, &mut rng).await;
    }

    Neighbours {
        x,
        edge,
        doomed: vec![
            ("summary", y_closed.0),
            ("summary", y_open.0),
            ("summary", y_billing.0),
            ("community", y_community.0),
            ("community", yz_community.0),
            ("summary", x_closed.0),
            ("summary", x_open.0),
            ("community", x_community.0),
        ],
        kept: vec![
            ("summary", z_summary.0),
            ("summary", z_billing.0),
            ("community", z_closed.0),
        ],
        w,
    }
}

/// Each Scope asked for a run of `maintain` and the times it was asked, past
/// RLS.
async fn maintain_requests(w: &World) -> Vec<(String, i64)> {
    w.db.admin()
        .await
        .query_typed(
            "select scope, request_seq from gnomon.maintain_request order by 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect()
}

fn once_each(scopes: &[&str]) -> Vec<(String, i64)> {
    scopes.iter().map(|s| (s.to_string(), 1)).collect()
}

/// How many of these Summaries and Communities have a search text with a full
/// vector, past RLS.
async fn embedded(w: &World, texts: &[(&str, Uuid)]) -> i64 {
    let ids: Vec<Uuid> = texts.iter().map(|(_, id)| *id).collect();
    w.db.admin()
        .await
        .query_typed(
            "select count(*) from gnomon.search_text t
             join gnomon.embedding e using (tenant_id, scope, text_hash)
             where t.id = any($1)",
            &[(&ids, Type::UUID_ARRAY)],
        )
        .await
        .unwrap()[0]
        .get(0)
}

#[tokio::test]
async fn erasing_a_node_an_edge_or_a_scope_removes_the_texts_that_drew_on_each_erased_edge() {
    for erasure in ["node", "edge", "scope"] {
        let n = neighbours().await;
        let w = &n.w;
        assert_eq!(embedded(w, &n.doomed).await, 8, "each is embedded");
        assert_eq!(embedded(w, &n.kept).await, 3, "each is embedded");

        match erasure {
            // The worker of support reads neither hr nor billing.
            "node" => {
                let done = w.erase_node(n.x).await;
                assert_eq!(done.erased_nodes, vec![n.x]);
                assert_eq!(done.erased_edges, vec![], "the Edge is hr's");
            }
            // The worker of hr reads hr alone.
            "edge" => {
                let done = w.worker_in(HR).erase_edge(w.tenant, n.edge).await.unwrap();
                assert_eq!(done.erased_nodes, vec![]);
                assert_eq!(done.erased_edges, vec![n.edge]);
            }
            _ => {
                let done = w.erase_scope(HR).await;
                assert_eq!(done.erased_nodes, vec![]);
                assert_eq!(done.erased_edges, vec![n.edge]);
            }
        }

        // x's own texts go with x; an Erasure of the Edge or of hr takes them
        // because x is an end of the Edge.
        let gone: Vec<String> = n.doomed.iter().map(|(_, id)| id.to_string()).collect();
        let mut markers: Vec<&str> = gone.iter().map(String::as_str).collect();
        markers.push(DOOMED);
        assert_no_residue(
            &w.db.admin().await,
            &Residue {
                markers: &markers,
                ..Residue::default()
            },
        )
        .await;
        // The kept texts and the vectors that embed them stay.
        for (table, id) in &n.kept {
            assert!(w.exists(table, *id).await, "{erasure}: {table} {id} went");
        }
        assert_eq!(embedded(w, &n.kept).await, 3, "{erasure}");
        // billing loses a Summary and nothing else. An erased Scope has
        // nothing left to rebuild.
        let asked: &[&str] = if erasure == "scope" {
            &[BILLING, SCOPE]
        } else {
            &[BILLING, HR, SCOPE]
        };
        assert_eq!(maintain_requests(w).await, once_each(asked), "{erasure}");
    }
}

#[tokio::test]
async fn a_scope_that_loses_only_a_community_is_asked_for_a_run_of_maintain() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let h = w.episode_in(HR, at(2024, 1, 3), "hr's").await;
    let x = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "plan": "pro" }))
        .await;
    let y = w
        .node("company", f, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;
    let edge = w.edge_in(HR, x, y, h, json!({ "share": 5 })).await;
    let group = write_community(&w, &community(SCOPE, &[y], "y's group", &[f], &[])).await;

    w.worker_in(HR).erase_edge(w.tenant, edge).await.unwrap();

    assert!(!w.exists("community", group.0).await);
    assert_eq!(maintain_requests(&w).await, once_each(&[HR, SCOPE]));
}

#[tokio::test]
async fn erase_episode_removes_the_texts_that_drew_on_an_edge_it_erases_and_no_others() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let account = async |plan: &str| {
        w.node("account", f, ValidTime::UNKNOWN, json!({ "plan": plan }))
            .await
    };
    let company = async |name: &str| {
        w.node("company", f, ValidTime::UNKNOWN, json!({ "name": name }))
            .await
    };
    // Only e states the Edge from x to y. f states the one from z to w, and e
    // writes to it, so the Erasure recomputes it and it stays.
    let (x, y) = (account("pro").await, company("Acme").await);
    let (z, other) = (account("basic").await, company("Other").await);
    w.edge(x, y, e, ValidTime::UNKNOWN, json!({ "share": 5 }))
        .await;
    let kept_edge = w
        .edge(z, other, f, ValidTime::UNKNOWN, json!({ "share": 6 }))
        .await;
    w.write_edge(kept_edge, e, ValidTime::UNKNOWN, json!({ "share": 7 }))
        .await;
    let gone = [
        write_summary(&w, &summary(SCOPE, x, "x", &[f])).await.0,
        write_summary(&w, &summary(SCOPE, y, "y", &[f])).await.0,
        write_summary(&w, &summary(BILLING, y, "y in billing", &[b]))
            .await
            .0,
    ];
    let y_community = write_community(&w, &community(SCOPE, &[y], "y", &[f], &[])).await;
    let kept = [
        write_summary(&w, &summary(SCOPE, z, "z", &[f])).await.0,
        write_summary(&w, &summary(SCOPE, other, "other", &[f]))
            .await
            .0,
    ];
    let z_community = write_community(&w, &community(SCOPE, &[z], "z", &[f], &[])).await;

    let erasure = w.erase(e).await;

    assert_eq!(erasure.erased_edges.len(), 1, "{erasure:?}");
    assert_eq!(erasure.erased_nodes, vec![], "x and y keep their values");
    for id in gone {
        assert!(!w.exists("summary", id).await, "summary {id} stands");
    }
    assert!(!w.exists("community", y_community.0).await);
    for id in kept {
        assert!(w.exists("summary", id).await, "summary {id} went");
    }
    assert!(w.exists("community", z_community.0).await);
    // billing loses a Summary and nothing else.
    assert_eq!(maintain_requests(&w).await, once_each(&[BILLING, SCOPE]));
}

#[tokio::test]
async fn a_bare_end_of_an_erased_edge_goes_with_the_summary_that_drew_on_the_edge() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    let x = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "plan": "pro" }))
        .await;
    // No Episode describes b, so only its Edge and its Summary say anything
    // of it, and the Summary was written from the Edge.
    let b = w.bare_node_in(SCOPE, "company").await;
    w.edge(x, b, e, ValidTime::UNKNOWN, json!({ "share": 5 }))
        .await;
    let s = write_summary(&w, &summary(SCOPE, b, "b is owned", &[f])).await;

    let erasure = w.erase(e).await;

    assert!(!w.exists("summary", s.0).await);
    assert!(!w.exists("node", b.0).await);
    assert_eq!(erasure.erased_nodes, vec![b]);
}

/// A name only the erased Episode states in these tests. Search's token rows
/// hold it in lower case, so both spellings mark it.
const NAME: &str = "Zephyrine";
const NAME_MARKERS: &[&str] = &[NAME, "zephyrine"];

/// The IDs of every Version of an Edge, current and closed, in the order they
/// were written, past RLS.
async fn edge_versions(w: &World, edge: EdgeId) -> Vec<VersionId> {
    w.db.admin()
        .await
        .query_typed(
            "select id from gnomon.version where edge_id = $1 order by id",
            &[(&edge.0, Type::UUID)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| VersionId(r.get(0)))
        .collect()
}

/// What a Search for `query` finds for a user of every Scope.
async fn found(w: &World, query: &str) -> Vec<SearchHit> {
    w.seeing(ALL_SCOPES)
        .search(
            w.tenant,
            &SearchRequest::text(query, AsOf::current(at(2025, 1, 1))),
            50,
        )
        .await
        .unwrap()
        .results
        .into_iter()
        .map(|r| r.hit)
        .collect()
}

#[tokio::test]
async fn erasing_the_only_episode_that_states_a_name_removes_the_texts_of_other_nodes_that_hold_it()
{
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    let b = w.episode_in(BILLING, at(2024, 1, 2), "billing's").await;
    let h = w.episode_in(HR, at(2024, 1, 3), "hr's").await;
    let account = async |plan: &str| {
        w.node("account", f, ValidTime::UNKNOWN, json!({ "plan": plan }))
            .await
    };
    // Only e names y. The other Episodes state its Edges.
    let y = w
        .node("company", e, ValidTime::UNKNOWN, json!({ "name": NAME }))
        .await;
    let (x, z) = (account("pro").await, account("basic").await);
    let other = w
        .node("company", f, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;
    let owns = w
        .edge(x, y, f, ValidTime::UNKNOWN, json!({ "share": 5 }))
        .await;
    w.write_edge(owns, f, ValidTime::UNKNOWN, json!({ "share": 6 }))
        .await;
    let hr_owns = w.edge_in(HR, z, y, h, json!({ "share": 7 })).await;
    let elsewhere = w
        .edge(x, other, f, ValidTime::UNKNOWN, json!({ "share": 8 }))
        .await;

    // Each text is written by hand, and none cites e.
    let versions = edge_versions(&w, owns).await;
    assert_eq!(versions.len(), 2, "one closed and one current");
    for v in &versions {
        w.store_sentence(*v, &format!("x owns {NAME}")).await;
    }
    let hr_version = edge_versions(&w, hr_owns).await[0];
    w.store_sentence_in(HR, hr_version.0, &format!("z owns {NAME} too"))
        .await;
    let kept_version = edge_versions(&w, elsewhere).await[0];
    w.store_sentence(kept_version, "x owns Acme").await;

    let drew =
        |scope, node, cites, what: &str| summary(scope, node, &format!("{what} {NAME}"), &[cites]);
    let gone = [
        write_summary(&w, &drew(SCOPE, y, f, "about")).await.0,
        write_summary(&w, &drew(SCOPE, x, f, "x before")).await.0,
        write_summary(&w, &drew(SCOPE, x, f, "x owns")).await.0,
        write_summary(&w, &drew(BILLING, x, b, "x pays for"))
            .await
            .0,
        write_summary(&w, &drew(SCOPE, z, f, "z owns")).await.0,
    ];
    let closed_group = write_community(
        &w,
        &community(SCOPE, &[x], &format!("{NAME}'s owner"), &[f], &[]),
    )
    .await;
    let open_group = write_community(
        &w,
        &community(
            SCOPE,
            &[x],
            &format!("who owns {NAME}"),
            &[f],
            &[closed_group],
        ),
    )
    .await;
    // other is a neighbour of a neighbour of y, so its texts never held the
    // name.
    let kept = write_summary(&w, &summary(SCOPE, other, "Acme is owned", &[f]))
        .await
        .0;
    let other_group = write_community(&w, &community(SCOPE, &[other], "Acme", &[f], &[])).await;

    let mut rng = support::vectors::Rng::new(5);
    for scope in [SCOPE, BILLING, HR] {
        support::vectors::embed_every_gap(&w, scope, &mut rng).await;
    }
    assert!(found(&w, NAME).await.len() >= 6, "Search holds the name");

    let erasure = w.erase(e).await;

    assert_eq!(erasure.erased_nodes, vec![], "y's Edges still join it");
    assert_eq!(erasure.erased_edges, vec![]);
    // The result names what the Erasure recomputed, as before, and nothing
    // of the texts it removed.
    assert_eq!(erasure.recomputed_nodes, vec![y]);
    assert_eq!(erasure.recomputed_edges, vec![]);
    let reached: Vec<uuid::Uuid> = versions.iter().chain([&hr_version]).map(|v| v.0).collect();
    assert_no_residue(
        &w.db.admin().await,
        &Residue {
            episodes: &[e.0],
            recomputed: &reached,
            markers: NAME_MARKERS,
            ..Residue::default()
        },
    )
    .await;
    for id in gone {
        assert!(!w.exists("summary", id).await, "summary {id} stands");
    }
    assert!(!w.exists("community", closed_group.0).await);
    assert!(!w.exists("community", open_group.0).await);
    assert_eq!(found(&w, NAME).await, vec![]);
    assert!(w.exists("summary", kept).await);
    assert!(w.exists("community", other_group.0).await);
    assert_eq!(
        w.sentence_of(kept_version).await.as_deref(),
        Some("x owns Acme")
    );
    assert_eq!(
        maintain_requests(&w).await,
        once_each(&[BILLING, HR, SCOPE])
    );
}

/// A Node `y` named by `f`, the Node `x` that owns it, the Sentence of that
/// Edge, and a Summary and a Community of `x`, all written by hand. The Edge
/// is `f`'s, so no text cites another Episode.
struct Owned {
    w: World,
    f: EpisodeId,
    y: NodeId,
    version: VersionId,
    summary: SummaryId,
    group: CommunityId,
}

async fn owned(y_values: serde_json::Value) -> Owned {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let y = w.node("company", f, ValidTime::UNKNOWN, y_values).await;
    let x = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "plan": "pro" }))
        .await;
    let edge = w
        .edge(x, y, f, ValidTime::UNKNOWN, json!({ "share": 5 }))
        .await;
    let version = edge_versions(&w, edge).await[0];
    w.store_sentence(version, "x owns y").await;
    let summary = write_summary(&w, &summary(SCOPE, x, "x owns y", &[f])).await;
    let group = write_community(&w, &community(SCOPE, &[x], "x's group", &[f], &[])).await;
    Owned {
        w,
        f,
        y,
        version,
        summary,
        group,
    }
}

impl Owned {
    async fn standing(&self) -> [bool; 3] {
        [
            self.w.sentence_of(self.version).await.is_some(),
            self.w.exists("summary", self.summary.0).await,
            self.w.exists("community", self.group.0).await,
        ]
    }
}

#[tokio::test]
async fn a_name_another_episode_also_states_removes_nothing_from_other_nodes() {
    let o = owned(json!({ "name": "Acme" })).await;
    let w = &o.w;
    let e = w.episode(at(2024, 2, 1), None).await;
    w.write(o.y, e, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;

    let erasure = w.erase(e).await;

    assert_eq!(erasure.recomputed_nodes, vec![o.y]);
    assert_eq!(o.standing().await, [true; 3]);
    assert_eq!(maintain_requests(w).await, once_each(&[SCOPE]));
}

#[tokio::test]
async fn a_node_that_keeps_one_name_and_loses_another_is_reached() {
    let o = owned(json!({ "name": "Acme" })).await;
    let w = &o.w;
    // e renames y, and states for another Node the name f gave it first, so
    // that Node keeps the name y loses.
    let z = w
        .node("company", o.f, ValidTime::UNKNOWN, json!({ "name": NAME }))
        .await;
    let e = w.episode(at(2024, 2, 1), None).await;
    w.write(o.y, e, ValidTime::UNKNOWN, json!({ "name": NAME }))
        .await;
    w.write(z, e, ValidTime::UNKNOWN, json!({ "name": NAME }))
        .await;

    w.erase(e).await;

    assert_eq!(o.standing().await, [false; 3]);
}

#[tokio::test]
async fn the_names_are_compared_over_current_and_closed_versions() {
    // The erased Episode's name is held only by a Version a later rename
    // closed.
    let o = owned(json!({ "aliases": ["the supplier"] })).await;
    let w = &o.w;
    let e = w.episode(at(2024, 2, 1), None).await;
    w.write(o.y, e, ValidTime::UNKNOWN, json!({ "name": NAME }))
        .await;
    let later = w.episode(at(2024, 3, 1), None).await;
    w.write(o.y, later, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;

    w.erase(e).await;

    assert_eq!(
        o.standing().await,
        [false; 3],
        "only a closed Version held it"
    );

    // A name a closed Version still holds afterwards is held.
    let o = owned(json!({ "name": "Acme" })).await;
    let w = &o.w;
    let later = w.episode(at(2024, 3, 1), None).await;
    w.write(o.y, later, ValidTime::UNKNOWN, json!({ "name": "Apex" }))
        .await;
    let e = w.episode(at(2024, 4, 1), None).await;
    w.write(
        o.y,
        e,
        ValidTime::UNKNOWN,
        json!({ "aliases": ["Apex Ltd"] }),
    )
    .await;

    w.erase(e).await;

    assert_eq!(o.standing().await, [true; 3], "a closed Version holds Acme");
}

#[tokio::test]
async fn an_alias_is_not_a_name_that_another_nodes_text_holds() {
    let o = owned(json!({ "name": "Acme" })).await;
    let w = &o.w;
    let e = w.episode(at(2024, 2, 1), None).await;
    w.write(o.y, e, ValidTime::UNKNOWN, json!({ "aliases": [NAME] }))
        .await;

    w.erase(e).await;

    assert_eq!(o.standing().await, [true; 3]);
}

/// Registers the Edge Kind `supplies`, from an account to a company, whose
/// `goods` Search matches.
async fn register_supplies(w: &World) {
    w.caller()
        .register_kind(&NewKind {
            tenant: Some(w.tenant),
            name: "supplies".into(),
            of: KindOf::Edge {
                source: vec!["account".into()],
                target: vec!["company".into()],
            },
            parent: None,
            properties: json!({ "type": "object", "properties": { "goods": { "type": "string" } } }),
            search: vec!["goods".into()],
        })
        .await
        .unwrap();
}

/// A `supplies` Edge of `scope` from `source` to `target`, stated by `episode`.
async fn supplies(
    w: &World,
    scope: &str,
    (source, target): (NodeId, NodeId),
    episode: EpisodeId,
    goods: &str,
) -> (EdgeId, VersionId) {
    let edge = w
        .seeing(ALL_SCOPES)
        .create_edge(
            &NewEdge {
                tenant: Some(w.tenant),
                scope: Scope::new(scope),
                kind: "supplies".into(),
                source,
                target,
            },
            &Patch::new(
                episode,
                ValidTime::UNKNOWN,
                values(json!({ "goods": goods })),
            ),
        )
        .await
        .unwrap()
        .0;
    (edge, edge_versions(w, edge).await[0])
}

#[tokio::test]
async fn an_edge_version_that_loses_its_sentence_is_still_found_by_its_marked_properties() {
    let w = World::new().await;
    register_supplies(&w).await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    let h = w.episode_in(HR, at(2024, 1, 3), "hr's").await;
    let x = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "plan": "pro" }))
        .await;
    let y = w
        .node("company", e, ValidTime::UNKNOWN, json!({ "name": NAME }))
        .await;
    // An Edge of hr, which the worker that erases does not read.
    let (edge, version) = supplies(&w, HR, (x, y), h, "turbines").await;
    w.store_sentence_in(HR, version.0, &format!("x supplies {NAME}"))
        .await;
    let hit = SearchHit::Version {
        version,
        of: Versioned::Edge(edge),
    };
    assert!(found(&w, "turbines").await.contains(&hit));

    w.erase(e).await;

    assert_eq!(w.sentence_of(version).await, None);
    assert!(found(&w, "turbines").await.contains(&hit));
    assert_eq!(found(&w, NAME).await, vec![]);
    let admin = w.db.admin().await;
    assert_no_residue(
        &admin,
        &Residue {
            episodes: &[e.0],
            recomputed: &[version.0],
            markers: NAME_MARKERS,
            ..Residue::default()
        },
    )
    .await;
    support::erasure::assert_search_counts_match_the_token_rows(&admin).await;
}

/// What [`supplied`] wrote in one Tenant.
struct Supplied {
    /// The only Episode that states a name of `y`.
    e: EpisodeId,
    /// The Version of the Edge of hr from x to y, with a Sentence.
    worded: VersionId,
}

/// In the World's Tenant: an account x, and a company y that only `e` names.
/// An Edge of hr from x to y with a Sentence, another from x to y without
/// one, and one from x to Acme with one. Each Edge has `goods`.
async fn supplied(w: &World) -> Supplied {
    register_supplies(w).await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    let h = w.episode_in(HR, at(2024, 1, 3), "hr's").await;
    let x = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "plan": "pro" }))
        .await;
    let y = w
        .node("company", e, ValidTime::UNKNOWN, json!({ "name": NAME }))
        .await;
    let acme = w
        .node("company", f, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;
    let (_, worded) = supplies(w, HR, (x, y), h, "turbines").await;
    w.store_sentence_in(HR, worded.0, &format!("x supplies {NAME}"))
        .await;
    supplies(w, SCOPE, (x, y), f, "gaskets").await;
    let (_, other) = supplies(w, SCOPE, (x, acme), f, "valves").await;
    w.store_sentence(other, "x supplies Acme").await;
    Supplied { e, worded }
}

/// Every search text and token row, past RLS: its Tenant, its source, its
/// word, which a search text has none of, and the transaction that wrote it.
async fn search_rows(w: &World) -> BTreeSet<(Uuid, Uuid, String, String)> {
    w.db.admin()
        .await
        .query_typed(
            "select tenant_id, id, '', xmin::text from gnomon.search_text
             union all
             select tenant_id, text_id, token, xmin::text from gnomon.search_token",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
        .collect()
}

/// The eraser may insert search texts and token rows in every Scope of its
/// caller's Tenant (ADR-0009), so this holds an Erasure that removes a
/// Sentence to the rows of that Version: none for a Version it left alone,
/// and none for another Tenant, whose rows are written the same way.
#[tokio::test]
async fn erase_episode_writes_search_rows_only_for_the_versions_it_takes_a_sentence_from() {
    let mut w = World::new().await;
    let tenant = w.tenant;
    w.tenant = support::tenant();
    w.register_kinds().await;
    supplied(&w).await;
    w.tenant = tenant;
    let Supplied { e, worded } = supplied(&w).await;
    let before = search_rows(&w).await;

    w.erase(e).await;

    let written: BTreeSet<_> = search_rows(&w)
        .await
        .difference(&before)
        .map(|(tenant, source, word, _)| (*tenant, *source, word.clone()))
        .collect();
    assert_eq!(
        written,
        BTreeSet::from([
            (tenant.0, worded.0, String::new()),
            (tenant.0, worded.0, "turbines".to_owned()),
        ])
    );
}

#[tokio::test]
async fn a_node_left_bare_by_the_loss_of_its_name_goes_with_the_texts_that_held_it() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let e = w.episode(at(2024, 2, 1), None).await;
    let y = w
        .node("company", e, ValidTime::UNKNOWN, json!({ "name": NAME }))
        .await;
    let s = write_summary(&w, &summary(SCOPE, y, NAME, &[f])).await;
    let group = write_community(&w, &community(SCOPE, &[y], NAME, &[f], &[])).await;

    let erasure = w.erase(e).await;

    assert!(!w.exists("summary", s.0).await);
    assert!(!w.exists("community", group.0).await);
    assert!(!w.exists("node", y.0).await);
    assert_eq!(erasure.erased_nodes, vec![y]);
}

/// The rows of every table a Summary or a Community is written to, past RLS.
async fn derived_rows(w: &World) -> i64 {
    w.db.admin()
        .await
        .query_typed(
            "select (select count(*) from gnomon.summary)
                  + (select count(*) from gnomon.summary_citation)
                  + (select count(*) from gnomon.community)
                  + (select count(*) from gnomon.community_member)
                  + (select count(*) from gnomon.community_citation)",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0)
}

/// Erases a Node no other row names, which advances the count of its Scope
/// and takes nothing else with it.
async fn advance_count(w: &World, scope: &str) {
    let node = w.bare_node_in(scope, "account").await;
    w.worker_in(scope).erase_node(w.tenant, node).await.unwrap();
}

#[tokio::test]
async fn a_summary_written_from_a_count_an_erasure_moved_is_refused_and_writes_nothing() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let pro = json!({ "plan": "pro" });
    let a = w.node("account", f, ValidTime::UNKNOWN, pro).await;
    let new = summary(SCOPE, a, "On the pro plan.", &[f]);
    let (own, node) = w.summary_counts(&new).await;
    advance_count(&w, SCOPE).await;

    let caller = w.seeing(ALL_SCOPES);
    let refused = caller.write_summary(w.tenant, &new, own, node).await;

    assert_count_moved(refused, "both counts");
    assert_eq!(derived_rows(&w).await, 0);
    // Each count is checked by itself.
    let (moved, _) = w.summary_counts(&new).await;
    for (own, node, what) in [(own, moved, "own Scope's"), (moved, node, "Node's Scope's")] {
        let refused = caller.write_summary(w.tenant, &new, own, node).await;
        assert_count_moved(refused, what);
    }
    assert_eq!(derived_rows(&w).await, 0);

    // Read again, the write goes through.
    caller
        .write_summary(w.tenant, &new, moved, moved)
        .await
        .unwrap();
    assert_eq!(current_summaries(&w, a).await.len(), 1);
}

/// A first Summary, in one Scope, of a Node of another whose name an Erasure
/// takes. The Erasure finds no Edge and no Summary in the Summary's Scope, so
/// only the Node's Scope says that it ran (ADR-0054). The reverse, an Erasure
/// of the Summary's Scope alone, is refused too.
#[tokio::test]
async fn a_first_summary_of_another_scopes_node_is_refused_after_either_scope_was_erased_from() {
    let w = World::new().await;
    let cited = w.episode(at(2024, 1, 1), None).await;
    let named = w.episode_in(BILLING, at(2024, 1, 2), "Zed signs up").await;
    let planned = w.episode_in(BILLING, at(2024, 1, 3), "a plan").await;
    let zed = w
        .node_in(BILLING, "account", named, json!({ "name": "Zed" }))
        .await;
    w.worker_in(BILLING)
        .write_node(
            w.tenant,
            zed,
            &Patch::new(
                planned,
                ValidTime::UNKNOWN,
                values(json!({ "plan": "pro" })),
            ),
        )
        .await
        .unwrap();
    let new = summary(SCOPE, zed, "Zed is a customer.", &[cited]);
    let caller = w.seeing(ALL_SCOPES);
    let (own, node) = w.summary_counts(&new).await;

    w.worker_in(BILLING)
        .erase_episode(w.tenant, named)
        .await
        .unwrap();
    assert_eq!(
        w.summary_counts(&new).await,
        (own, node + 1),
        "billing alone"
    );
    let refused = caller.write_summary(w.tenant, &new, own, node).await;
    assert_count_moved(refused, "the Node's Scope");
    assert_eq!(derived_rows(&w).await, 0);

    let (own, node) = w.summary_counts(&new).await;
    advance_count(&w, SCOPE).await;
    assert_eq!(
        w.summary_counts(&new).await,
        (own + 1, node),
        "support alone"
    );
    let refused = caller.write_summary(w.tenant, &new, own, node).await;
    assert_count_moved(refused, "the Summary's Scope");
    assert_eq!(derived_rows(&w).await, 0);
}

#[tokio::test]
async fn a_community_written_from_a_count_an_erasure_moved_is_refused_and_writes_nothing() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let pro = json!({ "plan": "pro" });
    let a = w.node("account", f, ValidTime::UNKNOWN, pro).await;
    let new = community(SCOPE, &[a], "The pro plan.", &[f], &[]);
    let read = w.count_of(&new.scope).await;
    advance_count(&w, SCOPE).await;

    let caller = w.seeing(ALL_SCOPES);
    let refused = caller.write_community(w.tenant, &new, read).await;

    assert_count_moved(refused, "the Community");
    assert_eq!(derived_rows(&w).await, 0);
    let read = w.count_of(&new.scope).await;
    caller.write_community(w.tenant, &new, read).await.unwrap();
    assert_eq!(current_communities(&w, a).await.len(), 1);
}

#[tokio::test]
async fn a_summary_or_community_write_cannot_leave_an_erasure_count_out() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let pro = json!({ "plan": "pro" });
    let a = w.node("account", f, ValidTime::UNKNOWN, pro).await;
    let t = w.tenant.0;
    let summary = |own: &str, node: &str| {
        format!(
            "select gnomon.write_summary('{t}', '{SCOPE}', '{}', 'pro', now(), \
             array['{}']::uuid[], null, null, {own}, {node})",
            a.0, f.0
        )
    };
    let community = format!(
        "select gnomon.write_community('{t}', '{SCOPE}', '{{}}', null, array['{}']::uuid[], \
         'pro', now(), array['{}']::uuid[], null, null, null)",
        a.0, f.0
    );
    for sql in [summary("null", "0"), summary("0", "null"), community] {
        let mut client = w.db.login().await;
        let tx = w.raw(&mut client).await;

        let refused = tx.batch_execute(&sql).await.unwrap_err();

        assert_eq!(
            refused.code().map(|c| c.code()),
            Some("22023"),
            "{sql}: {refused}"
        );
        tx.rollback().await.unwrap();
    }
    assert_eq!(derived_rows(&w).await, 0);
}

/// A linked group of Communities is one transaction, so a refusal of a later
/// write leaves none of its earlier ones (ADR-0025, ADR-0054).
#[tokio::test]
async fn a_refusal_of_a_later_write_of_a_transaction_leaves_none_of_its_earlier_ones() {
    let w = World::new().await;
    let f = w.episode(at(2024, 1, 1), None).await;
    let a = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "plan": "pro" }))
        .await;
    let b = w
        .node("account", f, ValidTime::UNKNOWN, json!({ "plan": "basic" }))
        .await;
    let read = w.count_of(&Scope::new(SCOPE)).await;
    let caller = w.seeing(ALL_SCOPES);
    let mut tx = caller.transaction(w.tenant).await.unwrap();
    tx.write_community(&community(SCOPE, &[a], "a", &[f], &[]), read)
        .await
        .unwrap();

    let refused = tx
        .write_community(&community(SCOPE, &[b], "b", &[f], &[]), read + 1)
        .await;

    assert_count_moved(refused, "the second Community");
    drop(tx);
    assert_eq!(derived_rows(&w).await, 0);
}

/// What the tests of a write beside a running Erasure write from: Ada's name
/// is in one Episode alone, so Erase Episode of it takes the name, removes
/// what drew on it and locks Ada.
struct Named {
    w: World,
    named: EpisodeId,
    kept: EpisodeId,
    ada: NodeId,
    acme: NodeId,
}

async fn named() -> Named {
    let w = World::new().await;
    let kept = w.episode(at(2024, 1, 1), None).await;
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
        .node(
            "company",
            kept,
            ValidTime::UNKNOWN,
            json!({ "name": "Acme" }),
        )
        .await;
    Named {
        w,
        named,
        kept,
        ada,
        acme,
    }
}

/// Each Erasure that works on [`named`]'s Scope from inside it, with each
/// kind of text a write beside it stores.
fn erasures_and_kinds() -> impl Iterator<Item = (&'static str, &'static str)> {
    ["episode", "node", "edge"]
        .into_iter()
        .flat_map(|erased| ["summary", "community"].map(|kind| (erased, kind)))
}

/// An Edge from Ada to Acme that the Episode which stays states.
async fn owned_by_ada(n: &Named) -> EdgeId {
    n.w.edge(
        n.ada,
        n.acme,
        n.kept,
        ValidTime::UNKNOWN,
        json!({ "share": 5 }),
    )
    .await
}

/// Erases the Episode that names Ada, Ada or `edge`, in a transaction that is
/// not run again.
async fn erase(
    eraser: &gnomon::Caller<'_>,
    n: &Named,
    erased: &str,
    edge: EdgeId,
) -> Result<(), Error> {
    let mut tx = eraser.transaction(n.w.tenant).await?;
    match erased {
        "episode" => drop(tx.erase_episode(n.named).await?),
        "node" => drop(tx.erase_node(n.ada).await?),
        _ => drop(tx.erase_edge(edge).await?),
    }
    tx.commit().await
}

/// An Erasure that holds the counts and has not yet taken a Node's lock makes
/// a write wait at its count, before the write holds a Node's lock. A write
/// that checked the count after its Node locks would deadlock with it here.
#[tokio::test]
async fn a_write_waits_for_a_running_erasure_at_its_count_and_is_refused() {
    for (erased, kind) in erasures_and_kinds() {
        let n = named().await;
        let w = &n.w;
        let edge = owned_by_ada(&n).await;
        let kind = &format!("{erased}, {kind}");
        // The Erasure takes this lock after the counts.
        let holder = w
            .hold_lock(match erased {
                "episode" => n.named.0,
                "node" => n.ada.0,
                _ => edge.0,
            })
            .await;
        let eraser = w.caller();
        let mut erasing = Box::pin(erase(&eraser, &n, erased, edge));
        tokio::select! {
            done = &mut erasing => panic!("{kind}: the Erasure did not wait: {done:?}"),
            () = w.until_waiting(1) => {}
        }

        let writer = w.caller();
        let read = w.count_of(&Scope::new(SCOPE)).await;
        let mut writing = Box::pin(async {
            let mut tx = writer.transaction(w.tenant).await?;
            if kind.ends_with("summary") {
                let new = summary(SCOPE, n.ada, "Ada is a customer.", &[n.kept]);
                tx.write_summary(&new, read, read).await?;
            } else {
                let new = community(SCOPE, &[n.ada, n.acme], "Ada's.", &[n.kept], &[]);
                tx.write_community(&new, read).await?;
            }
            tx.commit().await
        });
        tokio::select! {
            done = &mut writing => panic!("{kind}: the write did not wait: {done:?}"),
            () = w.until_waiting(2) => {}
        }
        holder.batch_execute("commit").await.unwrap();
        let (erased, written) = tokio::join!(erasing, writing);

        erased.unwrap_or_else(|e| panic!("{kind}: the Erasure failed: {e:?}"));
        assert_count_moved(written, kind);
        assert_eq!(derived_rows(w).await, 0, "{kind}");
    }
}

/// The other order: a write that holds the count first is committed before
/// the Erasure reads what to remove, and so is removed with it.
#[tokio::test]
async fn an_erasure_waits_for_a_running_write_and_removes_what_it_stored() {
    for (erased, kind) in erasures_and_kinds() {
        let n = named().await;
        let w = &n.w;
        let edge = owned_by_ada(&n).await;
        let read = w.count_of(&Scope::new(SCOPE)).await;
        let writer = w.caller();
        let mut writing = writer.transaction(w.tenant).await.unwrap();
        if kind == "summary" {
            let new = summary(SCOPE, n.ada, "Ada is a customer.", &[n.kept]);
            writing.write_summary(&new, read, read).await.unwrap();
        } else {
            let new = community(SCOPE, &[n.ada, n.acme], "Ada's.", &[n.kept], &[]);
            writing.write_community(&new, read).await.unwrap();
        }

        let eraser = w.caller();
        let mut erasing = Box::pin(erase(&eraser, &n, erased, edge));
        tokio::select! {
            done = &mut erasing => {
                panic!("{erased}, {kind}: the Erasure did not wait: {done:?}")
            }
            () = w.until_waiting(1) => {}
        }
        writing.commit().await.unwrap();
        erasing.await.unwrap();

        assert_eq!(derived_rows(w).await, 0, "{erased}, {kind}");
        let advanced = w.count_of(&Scope::new(SCOPE)).await;
        assert_eq!(advanced, read + 1, "{erased}, {kind}");
    }
}

/// A linked group holds the count from its first write, so an Erasure of a
/// Node of a later one waits at the count, holding no lock the group wants.
#[tokio::test]
async fn a_group_of_communities_does_not_deadlock_with_an_erasure_of_a_later_member() {
    let n = named().await;
    let w = &n.w;
    let read = w.count_of(&Scope::new(SCOPE)).await;
    let writer = w.caller();
    let mut writing = writer.transaction(w.tenant).await.unwrap();
    let first = community(SCOPE, &[n.acme], "Acme.", &[n.kept], &[]);
    writing.write_community(&first, read).await.unwrap();

    let eraser = w.caller();
    let mut erasing = Box::pin(async {
        let mut tx = eraser.transaction(w.tenant).await?;
        tx.erase_episode(n.named).await?;
        tx.commit().await
    });
    tokio::select! {
        done = &mut erasing => panic!("the Erasure did not wait: {done:?}"),
        () = w.until_waiting(1) => {}
    }
    let group = async {
        let second = community(SCOPE, &[n.ada], "Ada.", &[n.kept], &[]);
        writing.write_community(&second, read).await?;
        writing.commit().await
    };
    let (erased, stored) = tokio::join!(erasing, group);

    stored.unwrap_or_else(|e| panic!("the group failed: {e:?}"));
    erased.unwrap_or_else(|e| panic!("the Erasure failed: {e:?}"));
    assert_eq!(current_communities(w, n.acme).await.len(), 1);
    assert_eq!(current_communities(w, n.ada).await.len(), 0);
}

/// The Node's count is checked only for a Node the caller sees, so a write of
/// any other is refused as invalid whatever count it names, and says nothing
/// of an Erasure.
#[tokio::test]
async fn a_summary_of_a_node_the_caller_cannot_see_is_refused_as_invalid_whatever_its_count() {
    let w = World::new().await;
    let ep = w.episode(at(2024, 1, 1), None).await;
    let theirs = w.episode_in(HR, at(2024, 1, 2), "hr").await;
    let unseen = w
        .node_in(HR, "account", theirs, json!({ "plan": "pro" }))
        .await;

    for (node, what) in [
        (unseen, "a Node of another Scope"),
        (NodeId(uuid::Uuid::nil()), "no Node"),
    ] {
        let refused = w
            .caller()
            .write_summary(w.tenant, &summary(SCOPE, node, "Unseen", &[ep]), 0, 7)
            .await;

        assert!(
            matches!(refused, Err(Error::InvalidWrite(_))),
            "{what}: {refused:?}"
        );
    }
}
