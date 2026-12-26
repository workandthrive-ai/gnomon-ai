//! Sentences and the gap listing (ADR-0009, ADR-0013, `0004_search.sql`).

use crate::helpers::{
    Edges, USER, WORKER, as_caller, assert_refused, assert_refused_write, claims, edges, sha256,
    world,
};
use crate::support;
use crate::support::TestDb;
use gnomon::{EpisodeId, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// The Edges of `edges()`, each Edge Version's ID, and an Edge of Tenant
/// one's `billing` Scope from its Node to itself. Tenant two's Edge and the
/// billing Edge each have a Sentence, stored by their own Scope's worker.
struct Sentenced {
    e: Edges,
    e2_open: Uuid,
    billing_open: Uuid,
}

/// Its count is 0, the erasure count of a Scope no Erasure has reached, and
/// no test that runs this erases anything.
const STORE_SENTENCE: &str = "select gnomon.store_sentence($1, $2, $3, 0)";

async fn sentenced() -> Sentenced {
    let e = edges().await;
    let store = Store::connect(&e.n.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let (_, written) = store
        .as_worker(TenantId(e.n.w.t1), Scope::new("billing"), None)
        .create_edge(
            &gnomon::NewEdge {
                tenant: Some(TenantId(e.n.w.t1)),
                scope: Scope::new("billing"),
                kind: gnomon::ROOT_EDGE_KIND.into(),
                source: gnomon::NodeId(e.billing_node),
                target: gnomon::NodeId(e.billing_node),
            },
            &gnomon::Patch::new(
                EpisodeId(e.n.w.t1_billing),
                gnomon::ValidTime::UNKNOWN,
                Default::default(),
            ),
        )
        .await
        .unwrap();
    let billing_open = written.opened[0];
    let e2_open =
        e.n.w
            .db
            .admin()
            .await
            .query_typed(
                "select id from gnomon.version where edge_id = $1",
                &[(&e.e2, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
    for (t, scope, version) in [
        (e.n.w.t2, "support", e2_open),
        (e.n.w.t1, "billing", billing_open.0),
    ] {
        let caller = store.as_worker(TenantId(t), Scope::new(scope), None);
        let read = caller
            .erasure_count(TenantId(t), &Scope::new(scope))
            .await
            .unwrap();
        caller
            .store_sentence(
                TenantId(t),
                gnomon::VersionId(version),
                "Its own Sentence.",
                read,
            )
            .await
            .unwrap();
    }
    Sentenced {
        e,
        e2_open,
        billing_open: billing_open.0,
    }
}

/// Every Version and Sentence row, as text, read past RLS.
async fn versions_and_sentences(db: &TestDb) -> Vec<String> {
    db.admin()
        .await
        .query_typed(
            "select format('%s %s %s %s', id, recorded_from, recorded_to, props)
             from gnomon.version
             union all
             select format('%s %s %s %s', tenant_id, scope, version_id, sentence)
             from gnomon.sentence
             order by 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

/// Fails unless `result` is a refusal: those of [`assert_refused_write`], or
/// a check constraint or a bad parameter.
fn assert_refused_sentence(
    result: Result<impl std::fmt::Debug, tokio_postgres::Error>,
    what: &str,
) {
    match result {
        Err(e)
            if [SqlState::CHECK_VIOLATION, SqlState::INVALID_PARAMETER_VALUE]
                .iter()
                .any(|c| e.code() == Some(c)) => {}
        other => assert_refused_write(other, what),
    }
}

#[tokio::test]
async fn a_caller_stores_a_sentence_only_of_an_edge_version_it_sees() {
    let s = sentenced().await;
    let w = &s.e.n.w;
    let (t1, t2) = (w.t1, w.t2);
    let before = versions_and_sentences(&w.db).await;
    for role in [USER, WORKER] {
        let calls: [(Uuid, Uuid, &str, &str); 6] = [
            (
                t2,
                s.e2_open,
                "A forged Sentence.",
                "another Tenant's Edge Version",
            ),
            (
                t1,
                s.e2_open,
                "A forged Sentence.",
                "another Tenant's Edge Version as its own",
            ),
            (
                t1,
                s.billing_open,
                "A forged Sentence.",
                "an Edge Version of a Scope it cannot see",
            ),
            (t1, s.e.n.open, "A forged Sentence.", "a Node Version"),
            (t1, Uuid::new_v4(), "A forged Sentence.", "no Version"),
            (t1, s.e.e1_open, " \t", "a Sentence with no word"),
        ];
        for (tenant, version, sentence, what) in calls {
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
            let r = tx
                .execute_typed(
                    STORE_SENTENCE,
                    &[
                        (&tenant, Type::UUID),
                        (&version, Type::UUID),
                        (&sentence, Type::TEXT),
                    ],
                )
                .await;
            assert_refused_sentence(r, &format!("{role} storing through the function {what}"));
        }
        // Another Tenant is refused as such, before any Version is read.
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        let r = tx
            .execute_typed(
                STORE_SENTENCE,
                &[
                    (&t2, Type::UUID),
                    (&s.e2_open, Type::UUID),
                    (&"A forged Sentence.", Type::TEXT),
                ],
            )
            .await;
        assert_eq!(
            r.as_ref().err().and_then(|e| e.code()),
            Some(&SqlState::INSUFFICIENT_PRIVILEGE),
            "{role} naming another Tenant: {r:?}"
        );
        // Another Tenant's and another Scope's Sentences are not there to
        // read.
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        let seen: i64 = tx
            .query_typed("select count(*) from gnomon.sentence", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(seen, 0, "{role} saw another Scope's or Tenant's Sentences");
        tx.rollback().await.unwrap();
    }
    assert_eq!(
        versions_and_sentences(&w.db).await,
        before,
        "no Version, Recorded time or Sentence changed"
    );
}

#[tokio::test]
async fn storing_a_sentence_writes_no_version_and_changes_no_recorded_time() {
    let s = sentenced().await;
    let w = &s.e.n.w;
    let versions = || async {
        w.db.admin()
            .await
            .query_typed(
                "select format('%s %s %s %s %s', id, recorded_from, recorded_to, props, written_in)
                 from gnomon.version order by 1",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get::<_, String>(0))
            .collect::<Vec<_>>()
    };
    let before = versions().await;
    for (role, sentence) in [(USER, "First."), (WORKER, "Second."), (USER, "Second.")] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        tx.execute_typed(
            STORE_SENTENCE,
            &[
                (&w.t1, Type::UUID),
                (&s.e.e1_open, Type::UUID),
                (&sentence, Type::TEXT),
            ],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    assert_eq!(versions().await, before);
}

/// The search texts of a Tenant's Scope that have the hash of a full vector
/// and bits, and its full vectors, read past RLS.
async fn scope_embedding_rows(
    db: &TestDb,
    tenant: Uuid,
    scope: &str,
) -> (Vec<String>, Vec<String>) {
    let admin = db.admin().await;
    let read = |sql: &'static str| {
        let admin = &admin;
        let scope = scope.to_owned();
        async move {
            admin
                .query_typed(sql, &[(&tenant, Type::UUID), (&scope, Type::TEXT)])
                .await
                .unwrap()
                .iter()
                .map(|r| r.get::<_, String>(0))
                .collect::<Vec<_>>()
        }
    };
    (
        read(
            "select id || ' ' || text_hash from gnomon.search_text
             where tenant_id = $1 and scope = $2 and q is not null order by 1",
        )
        .await,
        read(
            "select text_hash from gnomon.embedding where tenant_id = $1 and scope = $2
             order by 1",
        )
        .await,
    )
}

#[tokio::test]
async fn a_replaced_sentence_leaves_no_embedding_of_its_old_text_and_touches_no_other_scope() {
    let s = sentenced().await;
    let w = &s.e.n.w;
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let mut rng = support::vectors::Rng::new(260);
    let vector = rng.unit();
    let text = "Its own Sentence.";
    let hash = sha256(&w.db, text).await;
    // The same text, embedded with the same vector, in Tenant one's support
    // and billing and in Tenant two's support.
    for (t, scope, version) in [
        (w.t1, "support", s.e.e1_open),
        (w.t1, "billing", s.billing_open),
        (w.t2, "support", s.e2_open),
    ] {
        let caller = store.as_worker(TenantId(t), Scope::new(scope), None);
        let read = caller
            .erasure_count(TenantId(t), &Scope::new(scope))
            .await
            .unwrap();
        caller
            .store_sentence(TenantId(t), gnomon::VersionId(version), text, read)
            .await
            .unwrap();
        caller
            .store_embedding(TenantId(t), &Scope::new(scope), &hash, &vector)
            .await
            .unwrap();
    }
    let billing = scope_embedding_rows(&w.db, w.t1, "billing").await;
    let other_tenant = scope_embedding_rows(&w.db, w.t2, "support").await;
    assert_eq!(billing.1, vec![hash.clone()]);

    for role in [USER, WORKER] {
        // A caller deletes no embedding row itself, its own Scope's included.
        for table in ["embedding", "search_text"] {
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
            let r = tx
                .execute_typed(&format!("delete from gnomon.{table}"), &[])
                .await;
            assert_refused(r, &format!("{role} deleting from gnomon.{table}"));
        }
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        let r = tx
            .execute_typed("truncate gnomon.search_text cascade", &[])
            .await;
        assert_refused(r, &format!("{role} truncating gnomon.search_text"));

        // Replacing its Sentence removes the old text's embedding, in the
        // same transaction, and only its own.
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        tx.execute_typed(
            STORE_SENTENCE,
            &[
                (&w.t1, Type::UUID),
                (&s.e.e1_open, Type::UUID),
                (&"A new Sentence.", Type::TEXT),
            ],
        )
        .await
        .unwrap();
        let left: i64 = tx
            .query_typed(
                "select (select count(*) from gnomon.search_text
                         where version_id = $1 and (q is not null or text_hash = $2))
                      + (select count(*) from gnomon.embedding where text_hash = $2)",
                &[(&s.e.e1_open, Type::UUID), (&hash, Type::TEXT)],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(left, 0, "{role} still sees the old text's embedding");
        let hits = tx
            .query_typed(
                "select id from gnomon.search_vector($1, $2, now(), null, 10)",
                &[(&w.t1, Type::UUID), (&vector, Type::FLOAT4_ARRAY)],
            )
            .await
            .unwrap();
        assert!(hits.is_empty(), "{role} found the old text by vector");
        tx.rollback().await.unwrap();
    }

    // Committed by the Store, as the Pipeline would.
    let support_worker = store.as_worker(TenantId(w.t1), Scope::new("support"), None);
    let read = support_worker
        .erasure_count(TenantId(w.t1), &Scope::new("support"))
        .await
        .unwrap();
    support_worker
        .store_sentence(
            TenantId(w.t1),
            gnomon::VersionId(s.e.e1_open),
            "A new Sentence.",
            read,
        )
        .await
        .unwrap();
    assert_eq!(
        scope_embedding_rows(&w.db, w.t1, "support").await,
        (vec![], vec![])
    );
    assert_eq!(scope_embedding_rows(&w.db, w.t1, "billing").await, billing);
    assert_eq!(
        scope_embedding_rows(&w.db, w.t2, "support").await,
        other_tenant
    );
    // No row of any table names the old text in that Scope.
    let admin = w.db.admin().await;
    let residue: Vec<String> = support::erasure::every_row(&admin)
        .await
        .into_iter()
        .filter(|r| r.contains(&hash) && r.contains(&s.e.e1_open.to_string()))
        .collect();
    assert_eq!(residue, Vec::<String>::new());
    support::erasure::assert_no_unused_full_vector(&admin).await;
}

const LIST_GAPS: &str = "select kind, id, text_hash, embed_text
     from gnomon.list_gaps($1, $2, null, null, null, 1000)";

/// Every ID of a row of a Tenant's Scope that a gap can name: its Versions,
/// Nodes, Summaries and Communities, read past RLS.
async fn ids_in(db: &TestDb, tenant: Uuid, scope: &str) -> std::collections::HashSet<Uuid> {
    db.admin()
        .await
        .query_typed(
            "select id from gnomon.version where tenant_id = $1 and scope = $2
             union all select id from gnomon.node where tenant_id = $1 and scope = $2
             union all select id from gnomon.summary where tenant_id = $1 and scope = $2
             union all select id from gnomon.community where tenant_id = $1 and scope = $2",
            &[(&tenant, Type::UUID), (&scope, Type::TEXT)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

#[tokio::test]
async fn the_gap_listing_names_only_the_callers_tenant_and_scope() {
    let s = sentenced().await;
    let w = &s.e.n.w;
    let (t1, t2) = (w.t1, w.t2);
    // Each other Scope has gaps of its own: an Edge Version of billing has
    // no Sentence and the other's Sentence no embedding, and Tenant two's
    // Node has no Summary.
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let (_, unsentenced) = store
        .as_worker(TenantId(t1), Scope::new("billing"), None)
        .create_edge(
            &gnomon::NewEdge {
                tenant: Some(TenantId(t1)),
                scope: Scope::new("billing"),
                kind: gnomon::ROOT_EDGE_KIND.into(),
                source: gnomon::NodeId(s.e.billing_node),
                target: gnomon::NodeId(s.e.billing_node),
            },
            &gnomon::Patch::new(
                EpisodeId(w.t1_billing),
                gnomon::ValidTime::UNKNOWN,
                Default::default(),
            ),
        )
        .await
        .unwrap();
    let billing_gaps: Vec<String> = store
        .as_worker(TenantId(t1), Scope::new("billing"), None)
        .list_gaps(TenantId(t1), &Scope::new("billing"), None, 1000)
        .await
        .unwrap()
        .gaps
        .iter()
        .map(|g| format!("{g:?}"))
        .collect();
    let unsentenced = unsentenced.opened[0].0.to_string();
    assert!(
        billing_gaps
            .iter()
            .any(|g| g.starts_with("Sentence ") && g.contains(&unsentenced)),
        "{billing_gaps:?}"
    );
    assert!(!ids_in(&w.db, t2, "support").await.is_empty());
    let support_ids = ids_in(&w.db, t1, "support").await;
    // The hashes of the texts to embed and of the names of support alone.
    let support_hashes: std::collections::HashSet<String> =
        w.db.admin()
            .await
            .query_typed(
                "select text_hash from gnomon.search_text
                 where tenant_id = $1 and scope = 'support' and text_hash is not null
                 union select text_hash from gnomon.node_name
                 where tenant_id = $1 and scope = 'support'",
                &[(&t1, Type::UUID)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();

    for role in [USER, WORKER] {
        let mut listings = Vec::new();
        for scopes in [&["support"][..], &["support", "billing"][..]] {
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(t1, scopes)).await;
            let rows = tx
                .query_typed(LIST_GAPS, &[(&t1, Type::UUID), (&"support", Type::TEXT)])
                .await
                .unwrap();
            type Listed = (String, Option<Uuid>, Option<String>, Option<String>);
            let listed: Vec<Listed> = rows
                .iter()
                .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
                .collect();
            assert!(!listed.is_empty(), "{role} {scopes:?} listed nothing");
            assert!(listed.iter().any(|g| g.0 == "embedding"), "{listed:?}");
            for (kind, id, hash, text) in &listed {
                // A missing embedding names its text alone, with the hash of
                // that text, and every other gap its ID alone.
                let known = match (kind.as_str(), id, hash, text) {
                    ("embedding", None, Some(hash), Some(text)) => {
                        assert_eq!(hash, &sha256(&w.db, text).await);
                        support_hashes.contains(hash)
                    }
                    (_, Some(id), None, None) if kind != "embedding" => support_ids.contains(id),
                    _ => false,
                };
                assert!(
                    known,
                    "{role} {scopes:?} listed a {kind} gap {id:?} {text:?} outside Tenant one's \
                     support"
                );
            }
            listings.push(listed);
        }
        assert_eq!(
            listings[0], listings[1],
            "{role}: a second Scope changed the listing"
        );

        // A Scope it cannot see, another Tenant, claims of no Tenant, and a
        // page token of no kind are refused.
        for (tenant, scope, claims, what) in [
            (
                t1,
                "billing",
                claims(t1, &["support"]),
                "a Scope it cannot see",
            ),
            (t2, "support", claims(t1, &["support"]), "another Tenant"),
            (
                t2,
                "support",
                claims(t2, &[]),
                "another Tenant's claims with no Scope",
            ),
            (
                t1,
                "support",
                json!({ "role": "authenticated" }).to_string(),
                "claims of no Tenant",
            ),
        ] {
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, role, &claims).await;
            let r = tx
                .query_typed(LIST_GAPS, &[(&tenant, Type::UUID), (&scope, Type::TEXT)])
                .await;
            assert_refused_write(r, &format!("{role} listing the gaps of {what}"));
            // And so is the listing of one Episode's gaps.
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, role, &claims).await;
            let r = tx
                .query_typed(
                    "select kind from gnomon.list_episode_gaps($1, $2, $3, 100)",
                    &[
                        (&tenant, Type::UUID),
                        (&scope, Type::TEXT),
                        (&w.t1_support, Type::UUID),
                    ],
                )
                .await;
            assert_refused_write(r, &format!("{role} listing an Episode's gaps of {what}"));
            // And the reading of the failure records.
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, role, &claims).await;
            let r = tx
                .query_typed(
                    "select kind from gnomon.read_gap_failures($1, $2)",
                    &[(&tenant, Type::UUID), (&scope, Type::TEXT)],
                )
                .await;
            assert_refused_write(r, &format!("{role} reading the failure records of {what}"));
        }
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        let r = tx
            .query_typed(
                "select id from gnomon.list_gaps($1, 'support', 'version', $2, null, 10)",
                &[(&t1, Type::UUID), (&s.e.e1_open, Type::UUID)],
            )
            .await;
        assert_eq!(
            r.unwrap_err().code(),
            Some(&SqlState::INVALID_PARAMETER_VALUE),
            "{role}: a page token of no kind"
        );
        // A token of a missing embedding names its text's hash and no ID, and
        // one of another kind its ID and no hash. Every token has a kind.
        let id = Some(s.e.e1_open);
        for (kind, id, hash) in [
            (Some("embedding"), None, None),
            (Some("embedding"), id, None),
            (Some("embedding"), id, Some("ab")),
            (Some("sentence"), id, Some("ab")),
            (Some("sentence"), None, Some("ab")),
            (Some("sentence"), None, None),
            (None, id, None),
            (None, None, Some("ab")),
        ] {
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
            let r = tx
                .query_typed(
                    "select id from gnomon.list_gaps($1, 'support', $2, $3, $4, 10)",
                    &[
                        (&t1, Type::UUID),
                        (&kind, Type::TEXT),
                        (&id, Type::UUID),
                        (&hash, Type::TEXT),
                    ],
                )
                .await;
            assert_eq!(
                r.unwrap_err().code(),
                Some(&SqlState::INVALID_PARAMETER_VALUE),
                "{role}: a {kind:?} token with ID {id:?} and hash {hash:?}"
            );
        }
    }
}

/// A direct call to record or reset a failure names gaps as the Store does:
/// a known kind, and the hash of an embedding's text or the ID of any other
/// gap, never both. Anything else is a bad parameter.
#[tokio::test]
async fn a_direct_call_to_record_or_reset_a_failure_names_gaps_as_the_store_does() {
    let s = sentenced().await;
    let w = &s.e.n.w;
    let t1 = w.t1;
    let id = Some(s.e.e1_open);
    let hash = Some("ab");
    let records: [(Option<&str>, Option<Uuid>, Option<&str>); 4] = [
        (None, id, None),
        (Some("bogus"), id, None),
        (Some("sentence"), id, hash),
        (Some("embedding"), id, hash),
    ];
    let resets: [(Option<&str>, Option<Uuid>, Option<&str>); 5] = [
        (None, id, None),
        (None, None, hash),
        (Some("bogus"), None, None),
        (Some("embedding"), id, None),
        (Some("sentence"), None, hash),
    ];
    let calls = records
        .iter()
        .map(|k| {
            (
                "record",
                "select gnomon.record_gap_failure($1, 'support', $2, $3, $4, 'model.refused')",
                k,
            )
        })
        .chain(resets.iter().map(|k| {
            (
                "reset",
                "select gnomon.reset_gap_failures($1, 'support', $2, $3, $4)",
                k,
            )
        }));
    for (what, sql, (kind, id, hash)) in calls {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
        let r = tx
            .query_typed(
                sql,
                &[
                    (&t1, Type::UUID),
                    (kind, Type::TEXT),
                    (id, Type::UUID),
                    (hash, Type::TEXT),
                ],
            )
            .await;
        assert_eq!(
            r.as_ref().err().and_then(|e| e.code()),
            Some(&SqlState::INVALID_PARAMETER_VALUE),
            "{what} {kind:?} {id:?} {hash:?}: {r:?}"
        );
    }
}

#[tokio::test]
async fn the_writer_inserts_a_sentence_and_changes_only_its_text_and_store_sentence_is_its_definer()
{
    let w = world().await;
    let admin = w.db.admin().await;
    for role in ["gnomon_writer"] {
        let table: Vec<String> = admin
            .query_typed(
                "select p from unnest(array['SELECT', 'INSERT', 'UPDATE', 'DELETE',
                                          'TRUNCATE', 'REFERENCES', 'TRIGGER', 'MAINTAIN']) p
                 where has_table_privilege($1, 'gnomon.sentence', p)",
                &[(&role, Type::TEXT)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(table, ["SELECT"], "{role} on gnomon.sentence");
        let columns: Vec<String> = admin
            .query_typed(
                "select c || ' ' || p
                 from unnest(array['tenant_id', 'scope', 'version_id', 'sentence']) c,
                      unnest(array['INSERT', 'UPDATE']) p
                 where has_column_privilege($1, 'gnomon.sentence', c, p)
                 order by 1",
                &[(&role, Type::TEXT)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(
            columns,
            [
                "scope INSERT",
                "sentence INSERT",
                "sentence UPDATE",
                "tenant_id INSERT",
                "version_id INSERT"
            ],
            "{role}'s column privileges on gnomon.sentence"
        );
        for table in ["embedding", "search_text"] {
            let deletes: bool = admin
                .query_typed(
                    "select has_table_privilege($1, ('gnomon.' || $2)::regclass, 'DELETE')
                         or has_table_privilege($1, ('gnomon.' || $2)::regclass, 'TRUNCATE')",
                    &[(&role, Type::TEXT), (&table, Type::TEXT)],
                )
                .await
                .unwrap()[0]
                .get(0);
            assert!(!deletes, "{role} may delete from gnomon.{table}");
        }
    }
    let functions = admin
        .query_typed(
            "select p.oid::regprocedure::text, p.prosecdef, p.proconfig,
                    array(select coalesce(nullif(a.grantee, 0)::regrole::text, 'public')
                          from aclexplode(p.proacl) a where a.grantee <> p.proowner
                          order by 1)
             from pg_proc p
             where p.oid in ('gnomon.store_sentence(uuid, uuid, text, bigint)'::regprocedure,
                             'gnomon.list_gaps(uuid, text, text, uuid, text, integer)'::regprocedure)
             order by 1",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(functions.len(), 2);
    for f in functions {
        let (name, definer, config, grantees): (String, bool, Vec<String>, Vec<String>) =
            (f.get(0), f.get(1), f.get(2), f.get(3));
        // Storing a Sentence is a write, so it runs as `gnomon_writer`; the
        // gap listing is a read, and runs as the caller.
        assert_eq!(
            definer,
            name.starts_with("gnomon.store_sentence("),
            "{name}"
        );
        assert_eq!(config, ["search_path=pg_catalog, pg_temp"], "{name}");
        assert_eq!(grantees, ["authenticated", "gnomon_worker"], "{name}");
    }
}
