//! Summaries and Communities (ADR-0009, ADR-0014, ADR-0015, `0003_reads_and_writes.sql`).
//! Callers write them through invoker functions or directly, and every check
//! is the tables' own: RLS, column grants, foreign keys that carry the Scope,
//! and guard triggers. Only Erasure deletes committed rows, and its reach
//! into a Scope the caller cannot see covers only the Summaries of a Node it
//! listed.

use crate::helpers::{
    ERASE_NODE, Graph, USER, WORKER, as_caller, as_writer, assert_invalid_write, assert_refused,
    claims, graph, nodes, own_xid, restore_marks, visible_ids,
};
use crate::support;
use crate::support::TestDb;
use gnomon::{EpisodeId, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// The Graph fixture with a committed Summary of `n1` in support and one in
/// billing, a Summary of billing's Node in billing, and a Community of
/// support holding `n1`, each citing its own Scope's Episode.
struct Summarized {
    g: Graph,
    support_summary: Uuid,
    billing_summary: Uuid,
    billing_node_summary: Uuid,
    community: Uuid,
}

async fn summarized() -> Summarized {
    let g = graph().await;
    let store = Store::connect(&g.n.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let t1 = TenantId(g.n.w.t1);
    let both = store.as_user(
        serde_json::from_value(json!({
            "role": "authenticated",
            "app_metadata": { "tenant_id": g.n.w.t1.to_string(), "scopes": ["support", "billing"] }
        }))
        .unwrap(),
    );
    let at: jiff::Timestamp = "2024-06-01T00:00:00Z".parse().unwrap();
    let summary = |scope: &str, node: Uuid, episode: Uuid, content: &str| gnomon::NewSummary {
        scope: Scope::new(scope),
        node: gnomon::NodeId(node),
        content: content.into(),
        as_of_valid: at,
        citations: vec![gnomon::DerivedCitation::of(EpisodeId(episode))],
    };
    let mut ids = Vec::new();
    for s in [
        summary("support", g.n.n1, g.n.w.t1_support, "n1 in support"),
        summary("billing", g.n.n1, g.n.w.t1_billing, "n1 in billing"),
        summary(
            "billing",
            g.billing_node,
            g.n.w.t1_billing,
            "billing's Node",
        ),
    ] {
        ids.push(both.write_summary(t1, &s, 0, 0).await.unwrap().0);
    }
    let community = both
        .write_community(
            t1,
            &gnomon::NewCommunity {
                scope: Scope::new("support"),
                replaces: vec![],
                inherits: None,
                members: vec![gnomon::NodeId(g.n.n1)],
                content: "n1 alone".into(),
                as_of_valid: at,
                citations: vec![gnomon::DerivedCitation::of(EpisodeId(g.n.w.t1_support))],
            },
            0,
        )
        .await
        .unwrap()
        .0;
    Summarized {
        support_summary: ids[0],
        billing_summary: ids[1],
        billing_node_summary: ids[2],
        community,
        g,
    }
}

/// Every row of the five tables, counted past RLS.
async fn summary_and_community_rows(db: &TestDb) -> Vec<i64> {
    let admin = db.admin().await;
    let mut counts = Vec::new();
    for t in [
        "summary",
        "summary_citation",
        "community",
        "community_member",
        "community_citation",
    ] {
        counts.push(
            admin
                .query_typed(&format!("select count(*) from gnomon.{t}"), &[])
                .await
                .unwrap()[0]
                .get(0),
        );
    }
    counts
}

#[tokio::test]
async fn no_function_commits_a_summary_or_community_without_a_citation_or_a_community_without_a_node()
 {
    // #75: a commit check that a Summary or Community is cited skipped a row
    // the claims at commit no longer showed. Callers now write only through
    // the functions, which refuse what has no Citation or no Node as they
    // run, so no check at commit is left to skip.
    let n = nodes().await;
    let t1 = n.w.t1;
    let before = summary_and_community_rows(&n.w.db).await;
    let summary = "select gnomon.write_summary($1, 'support', $2, 'prose', '2024-06-01', $3,
                     null, null, 0, 0)";
    let community = "select gnomon.write_community($1, 'support', '{}', null, $2, 'prose',
                       '2024-06-01', $3, null, null, 0)";
    for role in [USER, WORKER] {
        for (sql, members, episodes, message) in [
            (
                summary,
                None,
                Some(vec![]),
                "a Summary or Community cites at least one Episode",
            ),
            (
                summary,
                None,
                None,
                "a Summary or Community cites at least one Episode",
            ),
            (
                community,
                Some(vec![n.n1]),
                Some(vec![]),
                "a Summary or Community cites at least one Episode",
            ),
            (
                community,
                Some(vec![]),
                Some(vec![n.w.t1_support]),
                "a Community holds at least one Node, and names each",
            ),
            (
                community,
                None,
                Some(vec![n.w.t1_support]),
                "a Community holds at least one Node, and names each",
            ),
        ] {
            let mut client = n.w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
            let r = if sql == summary {
                tx.query_typed(
                    sql,
                    &[
                        (&t1, Type::UUID),
                        (&n.n1, Type::UUID),
                        (&episodes, Type::UUID_ARRAY),
                    ],
                )
                .await
            } else {
                tx.query_typed(
                    sql,
                    &[
                        (&t1, Type::UUID),
                        (&members, Type::UUID_ARRAY),
                        (&episodes, Type::UUID_ARRAY),
                    ],
                )
                .await
            };
            assert_invalid_write(r, message);
        }
        // Written with its Citations and Nodes, then the claims change before
        // the commit: what commits is cited and holds its Node, and the
        // caller cannot delete either in between.
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        let s: Uuid = tx
            .query_typed(
                summary,
                &[
                    (&t1, Type::UUID),
                    (&n.n1, Type::UUID),
                    (&vec![n.w.t1_support], Type::UUID_ARRAY),
                ],
            )
            .await
            .unwrap()[0]
            .get(0);
        let k: Uuid = tx
            .query_typed(
                community,
                &[
                    (&t1, Type::UUID),
                    (&vec![n.n1], Type::UUID_ARRAY),
                    (&vec![n.w.t1_support], Type::UUID_ARRAY),
                ],
            )
            .await
            .unwrap()[0]
            .get(0);
        for sql in [
            "delete from gnomon.summary_citation",
            "delete from gnomon.community_citation",
            "delete from gnomon.community_member",
        ] {
            tx.batch_execute("savepoint attempt").await.unwrap();
            assert_refused(tx.batch_execute(sql).await, &format!("{role}: {sql}"));
            tx.batch_execute("rollback to savepoint attempt")
                .await
                .unwrap();
        }
        tx.query_typed(
            "select set_config('request.jwt.claims', $1, true)",
            &[(&claims(t1, &[]), Type::TEXT)],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let held =
            n.w.db
                .admin()
                .await
                .query_typed(
                    "select (select count(*) from gnomon.summary_citation where summary_id = $1),
                        (select count(*) from gnomon.community_citation where community_id = $2),
                        (select count(*) from gnomon.community_member where community_id = $2)",
                    &[(&s, Type::UUID), (&k, Type::UUID)],
                )
                .await
                .unwrap();
        let counts: (i64, i64, i64) = (held[0].get(0), held[0].get(1), held[0].get(2));
        assert_eq!(counts, (1, 1, 1), "{role}");
    }
    // Each caller committed one row of each table and nothing more.
    let after = summary_and_community_rows(&n.w.db).await;
    let added: Vec<i64> = after.iter().zip(&before).map(|(a, b)| a - b).collect();
    assert_eq!(added, [2, 2, 2, 2, 2]);
}

#[tokio::test]
async fn a_caller_sees_and_writes_no_summary_or_community_of_another_tenant_or_scope() {
    let d = summarized().await;
    let w = &d.g.n.w;
    // Each caller sees the Summaries of its own Scopes, and reads only those
    // of n1 through the read function, which takes the Tenant it is given
    // and still reads under the caller's claims.
    let mut billing = vec![d.billing_summary, d.billing_node_summary];
    billing.sort();
    for (tenant, scopes, expected, of_n1) in [
        (w.t1, vec!["support"], vec![d.support_summary], 1),
        (w.t1, vec!["billing"], billing, 1),
        (w.t2, vec!["support", "billing"], vec![], 0),
    ] {
        for role in [USER, WORKER] {
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(tenant, &scopes)).await;
            let seen = visible_ids(&tx, "select id from gnomon.summary order by id", &[]).await;
            assert_eq!(seen, expected, "{role} of {scopes:?}");
            for t in [
                "summary_citation",
                "community",
                "community_member",
                "community_citation",
            ] {
                let n: i64 = tx
                    .query_typed(
                        &format!(
                            "select count(*) from gnomon.{t} where tenant_id <> $1 \
                             or not (scope = any($2))"
                        ),
                        &[(&tenant, Type::UUID), (&scopes, Type::TEXT_ARRAY)],
                    )
                    .await
                    .unwrap()[0]
                    .get(0);
                assert_eq!(
                    n, 0,
                    "{role} of {scopes:?} sees gnomon.{t} rows outside them"
                );
            }
            let read: i64 = tx
                .query_typed(
                    "select count(*) from gnomon.read_summaries($1, $2, '2025-01-01', null)",
                    &[(&w.t1, Type::UUID), (&d.g.n.n1, Type::UUID)],
                )
                .await
                .unwrap()[0]
                .get(0);
            assert_eq!(read, of_n1, "{role} of {scopes:?} reads n1's Summaries");
        }
    }

    // The write functions refuse another Tenant and a Scope the caller
    // cannot see.
    for (tenant, scope, what) in [
        (w.t2, "support", "another Tenant"),
        (w.t1, "billing", "a Scope it cannot see"),
    ] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(w.t1, &["support"])).await;
        let r = tx
            .query_typed(
                "select gnomon.write_summary($1, $2, $3, 'forged', '2024-06-01', array[$4], null, null, 0, 0)",
                &[
                    (&tenant, Type::UUID),
                    (&scope, Type::TEXT),
                    (&d.g.n.n1, Type::UUID),
                    (&w.t1_support, Type::UUID),
                ],
            )
            .await;
        match r {
            Err(e) => assert!(
                e.code() == Some(&SqlState::INSUFFICIENT_PRIVILEGE)
                    || e.code().map(|c| c.code()) == Some(gnomon::INVALID_WRITE),
                "{what}: {e:?}"
            ),
            Ok(v) => panic!("a Summary was written in {what}: {v:?}"),
        }
    }
}

#[tokio::test]
async fn as_the_writer_role_a_summary_row_is_of_a_visible_node_and_its_citations_are_written_with_it()
 {
    // The guard triggers refuse what no write function inserts: each row in
    // a transaction of its own, rolled back.
    let d = summarized().await;
    let w = &d.g.n.w;
    let t1 = w.t1;
    let summary = "insert into gnomon.summary (tenant_id, scope, node_id, content, as_of_valid)
                   values ($1, $2, $3, 'forged', '2024-06-01') returning id";
    let community = "insert into gnomon.community (tenant_id, scope, content, as_of_valid)
                     values ($1, $2, 'forged', '2024-06-01') returning id";
    let cite = |table: &str, column: &str| {
        format!(
            "insert into gnomon.{table}
               (tenant_id, scope, {column}, episode_id, episode_reference_time, episode_recorded_at)
             select $1, $2, $3, e.id, e.reference_time, e.recorded_at
             from gnomon.episode e where e.tenant_id = $1 and e.id = $4"
        )
    };
    let mut client = w.db.admin().await;

    // A Summary of a Node the caller cannot see.
    let tx = as_writer(&mut client, &claims(t1, &["support"])).await;
    assert_invalid_write(
        tx.query_typed(
            summary,
            &[
                (&t1, Type::UUID),
                (&"support", Type::TEXT),
                (&d.g.billing_node, Type::UUID),
            ],
        )
        .await,
        &format!("Node {} is not visible to the caller", d.g.billing_node),
    );
    tx.rollback().await.unwrap();

    // A second current Summary of a Node in one Scope.
    let tx = as_writer(&mut client, &claims(t1, &["support"])).await;
    assert_invalid_write(
        tx.query_typed(
            summary,
            &[
                (&t1, Type::UUID),
                (&"support", Type::TEXT),
                (&d.g.n.n1, Type::UUID),
            ],
        )
        .await,
        &format!(
            "Node {} has a Summary in Scope support whose Recorded time a new one would overlap; \
             close it first",
            d.g.n.n1
        ),
    );
    tx.rollback().await.unwrap();

    // A Citation added to a Summary an earlier transaction wrote.
    let tx = as_writer(&mut client, &claims(t1, &["support"])).await;
    assert_invalid_write(
        tx.query_typed(
            &cite("summary_citation", "summary_id"),
            &[
                (&t1, Type::UUID),
                (&"support", Type::TEXT),
                (&d.support_summary, Type::UUID),
                (&w.t1_support, Type::UUID),
            ],
        )
        .await,
        &format!(
            "a Summary's Citations and Nodes are written with it, and {} was written earlier",
            d.support_summary
        ),
    );
    tx.rollback().await.unwrap();

    // A Citation of another Scope than its Summary's or Community's, though
    // this transaction wrote it: the guard finds no row of the Citation's
    // Scope written here.
    for (parent, table, column) in [
        (summary, "summary_citation", "summary_id"),
        (community, "community_citation", "community_id"),
    ] {
        let tx = as_writer(&mut client, &claims(t1, &["support", "billing"])).await;
        let mut params: Vec<(&(dyn tokio_postgres::types::ToSql + Sync), Type)> =
            vec![(&t1, Type::UUID), (&"support", Type::TEXT)];
        if parent == summary {
            params.push((&d.g.billing_node, Type::UUID));
        }
        let id: Uuid = tx.query_typed(parent, &params).await.unwrap()[0].get(0);
        let refused = tx
            .query_typed(
                &cite(table, column),
                &[
                    (&t1, Type::UUID),
                    (&"billing", Type::TEXT),
                    (&id, Type::UUID),
                    (&w.t1_billing, Type::UUID),
                ],
            )
            .await;
        match refused {
            Err(e) => assert_eq!(
                e.code().map(|c| c.code()),
                Some(gnomon::INVALID_WRITE),
                "{table}: {e:?}"
            ),
            Ok(v) => panic!("{table}: a Citation of another Scope was written: {v:?}"),
        }
        tx.rollback().await.unwrap();
    }

    // The write function refuses Citation arrays of unequal length, though
    // the places are left out.
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
    assert_invalid_write(
        tx.query_typed(
            "select gnomon.write_summary($1, 'support', $2, 'forged', '2024-06-01',
                                         array[$3], array['plan', 'name'], null, 0, 0)",
            &[
                (&t1, Type::UUID),
                (&d.g.n.n1, Type::UUID),
                (&w.t1_support, Type::UUID),
            ],
        )
        .await,
        "each Citation names its Episode, and its property and place or none",
    );
    tx.rollback().await.unwrap();

    // A null among the Communities a write replaces is passed over.
    let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
    tx.query_typed(
        "select gnomon.write_community($1, 'support', array[null]::uuid[], null, array[$2],
                                       'forged', '2024-06-01', array[$3], null, null, 0)",
        &[
            (&t1, Type::UUID),
            (&d.g.n.n1, Type::UUID),
            (&w.t1_support, Type::UUID),
        ],
    )
    .await
    .unwrap();
    tx.rollback().await.unwrap();
}

/// Sets the mark of a Summary or Community, and of the rows written with
/// it, to `me`, as a restore leaves them when the new cluster's counter
/// reaches an old transaction's id again. `children` are the child tables
/// and the column of each that names the parent.
async fn restore_marks_of(
    db: &TestDb,
    me: &str,
    parent: &str,
    id: Uuid,
    children: &[(&str, &str)],
) {
    let mut sql =
        format!("update gnomon.{parent} set written_in = '{me}'::xid8 where id = '{id}';");
    for (table, column) in children {
        sql.push_str(&format!(
            "update gnomon.{table} set written_in = '{me}'::xid8 where {column} = '{id}';"
        ));
    }
    restore_marks(db, &sql).await;
}

const SUMMARY_CHILDREN: &[(&str, &str)] = &[("summary_citation", "summary_id")];
const COMMUNITY_CHILDREN: &[(&str, &str)] = &[
    ("community_citation", "community_id"),
    ("community_member", "community_id"),
];

/// Whether a Summary or Community is closed, past RLS. `None` when it is
/// gone.
async fn is_closed(db: &TestDb, table: &str, id: Uuid) -> Option<bool> {
    db.admin()
        .await
        .query_typed(
            &format!("select recorded_to <> 'infinity' from gnomon.{table} where id = $1"),
            &[(&id, Type::UUID)],
        )
        .await
        .unwrap()
        .first()
        .map(|r| r.get(0))
}

/// The row counts of the five tables, `after` less `before`.
fn grew(before: &[i64], after: &[i64]) -> Vec<i64> {
    before.iter().zip(after).map(|(b, a)| a - b).collect()
}

#[tokio::test]
async fn a_restored_mark_that_matches_the_writers_transaction_lets_it_delete_no_summary_or_community_row()
 {
    // After pg_dump and restore, a new cluster counts transaction ids from
    // the start again, so a later transaction can have the id an old row
    // carries. The writer's delete policies pair the mark with the start
    // time, which a Citation or a member takes from its Summary or Community
    // (#488).
    let d = summarized().await;
    let w = &d.g.n.w;
    let c = claims(w.t1, &["support"]);
    let before = summary_and_community_rows(&w.db).await;
    let mut client = w.db.admin().await;
    let tx = as_writer(&mut client, &c).await;
    let me = own_xid(&tx).await;
    restore_marks_of(&w.db, &me, "summary", d.support_summary, SUMMARY_CHILDREN).await;
    restore_marks_of(&w.db, &me, "community", d.community, COMMUNITY_CHILDREN).await;
    // Each child, with this transaction's own mark and a parent from an
    // earlier time. The parents follow once their children are gone.
    for (table, column, id) in [
        ("summary_citation", "summary_id", d.support_summary),
        ("community_citation", "community_id", d.community),
        ("community_member", "community_id", d.community),
    ] {
        let deleted = tx
            .execute_typed(
                &format!("delete from gnomon.{table} where {column} = $1"),
                &[(&id, Type::UUID)],
            )
            .await
            .unwrap();
        assert_eq!(deleted, 0, "a restored row of {table} with this mark");
    }
    assert_eq!(summary_and_community_rows(&w.db).await, before);
    // A Summary or a Community with children: a delete that the policy let
    // through would fail on the foreign key, and a test that needs the
    // policy alone to stop it must not pass for that reason.
    restore_marks(
        &w.db,
        &format!(
            "delete from gnomon.summary_citation where summary_id = '{s}';
             delete from gnomon.community_citation where community_id = '{c}';
             delete from gnomon.community_member where community_id = '{c}'",
            s = d.support_summary,
            c = d.community
        ),
    )
    .await;
    for (table, id) in [("summary", d.support_summary), ("community", d.community)] {
        let deleted = tx
            .execute_typed(
                &format!("delete from gnomon.{table} where id = $1"),
                &[(&id, Type::UUID)],
            )
            .await
            .unwrap();
        assert_eq!(deleted, 0, "a restored {table} with this mark");
    }
    drop(tx);
    assert_eq!(
        is_closed(&w.db, "summary", d.support_summary).await,
        Some(false)
    );
    assert_eq!(
        is_closed(&w.db, "community", d.community).await,
        Some(false)
    );
}

#[tokio::test]
async fn a_restored_mark_that_matches_the_writers_transaction_closes_and_keeps_the_old_summary_and_community()
 {
    let d = summarized().await;
    let w = &d.g.n.w;
    let c = claims(w.t1, &["support"]);
    let before = summary_and_community_rows(&w.db).await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &c).await;
    let me = own_xid(&tx).await;
    restore_marks_of(&w.db, &me, "summary", d.support_summary, SUMMARY_CHILDREN).await;
    restore_marks_of(&w.db, &me, "community", d.community, COMMUNITY_CHILDREN).await;
    let new_summary: Uuid = tx
        .query_typed(
            "select gnomon.write_summary($1, 'support', $2, 'again', '2024-06-01',
                                         array[$3], null, null, 0, 0)",
            &[
                (&w.t1, Type::UUID),
                (&d.g.n.n1, Type::UUID),
                (&w.t1_support, Type::UUID),
            ],
        )
        .await
        .unwrap()[0]
        .get(0);
    let new_community: Uuid = tx
        .query_typed(
            "select gnomon.write_community($1, 'support', array[$2]::uuid[], $2, array[$3]::uuid[],
                                           'again', '2024-06-01', array[$4], null, null, 0)",
            &[
                (&w.t1, Type::UUID),
                (&d.community, Type::UUID),
                (&d.g.n.n1, Type::UUID),
                (&w.t1_support, Type::UUID),
            ],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.commit().await.unwrap();
    assert_eq!(
        is_closed(&w.db, "summary", d.support_summary).await,
        Some(true)
    );
    assert_eq!(is_closed(&w.db, "community", d.community).await, Some(true));
    assert_eq!(is_closed(&w.db, "summary", new_summary).await, Some(false));
    assert_eq!(
        is_closed(&w.db, "community", new_community).await,
        Some(false)
    );
    assert_eq!(
        grew(&before, &summary_and_community_rows(&w.db).await),
        vec![1, 1, 1, 1, 1],
        "the old rows stay, with their Citations and members, and the new ones are added"
    );
}

#[tokio::test]
async fn a_restored_mark_that_matches_the_writers_transaction_keeps_a_community_it_ends() {
    let d = summarized().await;
    let w = &d.g.n.w;
    let before = summary_and_community_rows(&w.db).await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(w.t1, &["support"])).await;
    let me = own_xid(&tx).await;
    restore_marks_of(&w.db, &me, "community", d.community, COMMUNITY_CHILDREN).await;
    tx.query_typed(
        "select gnomon.end_community($1, 'support', $2)",
        &[(&w.t1, Type::UUID), (&d.community, Type::UUID)],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(is_closed(&w.db, "community", d.community).await, Some(true));
    assert_eq!(
        summary_and_community_rows(&w.db).await,
        before,
        "the Community stays, with its members and Citations"
    );
}

#[tokio::test]
async fn a_restored_mark_that_matches_the_writers_transaction_lets_no_citation_or_member_join_the_old_row()
 {
    // A Citation or a member is added only to a Summary or Community this
    // transaction wrote, and a restored one with this transaction's mark
    // was written at an earlier time.
    let d = summarized().await;
    let w = &d.g.n.w;
    let cite = |table: &str, column: &str| {
        format!(
            "insert into gnomon.{table}
               (tenant_id, scope, {column}, episode_id, property, episode_reference_time,
                episode_recorded_at)
             select $1, 'support', $2, e.id, 'plan', e.reference_time, e.recorded_at
             from gnomon.episode e where e.tenant_id = $1 and e.id = $3"
        )
    };
    let member = "insert into gnomon.community_member (tenant_id, scope, community_id, node_id)
                  values ($1, 'support', $2, $3)";
    for (sql, parent, what, id, other) in [
        (
            cite("summary_citation", "summary_id"),
            "summary",
            "Summary",
            d.support_summary,
            w.t1_support,
        ),
        (
            cite("community_citation", "community_id"),
            "community",
            "Community",
            d.community,
            w.t1_support,
        ),
        (
            member.to_string(),
            "community",
            "Community",
            d.community,
            d.g.n.n1,
        ),
    ] {
        // Each statement fails, so each goes in a transaction of its own.
        let mut client = w.db.admin().await;
        let tx = as_writer(&mut client, &claims(w.t1, &["support"])).await;
        let me = own_xid(&tx).await;
        restore_marks_of(&w.db, &me, parent, id, &[]).await;
        let result = tx
            .query_typed(
                &sql,
                &[(&w.t1, Type::UUID), (&id, Type::UUID), (&other, Type::UUID)],
            )
            .await;
        assert_invalid_write(
            result,
            &format!(
                "a {what}'s Citations and Nodes are written with it, and {id} was written earlier"
            ),
        );
        tx.rollback().await.unwrap();
    }
}

#[tokio::test]
async fn a_transaction_still_deletes_the_summaries_and_communities_it_wrote_itself() {
    // The variant without a restored mark. One transaction writes a
    // Summary and then another. It writes a Community that replaces the
    // committed one and a second that replaces the first, and then ends the
    // second. Each row it wrote is deleted with its Citations and members,
    // and each earlier row is closed and kept.
    let d = summarized().await;
    let w = &d.g.n.w;
    let before = summary_and_community_rows(&w.db).await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(w.t1, &["support"])).await;
    for content in ["a first draft", "a second draft"] {
        tx.query_typed(
            "select gnomon.write_summary($1, 'support', $2, $3, '2024-06-01', array[$4],
                                         null, null, 0, 0)",
            &[
                (&w.t1, Type::UUID),
                (&d.g.n.n1, Type::UUID),
                (&content, Type::TEXT),
                (&w.t1_support, Type::UUID),
            ],
        )
        .await
        .unwrap();
    }
    let mut replaces = d.community;
    for content in ["a first draft", "a second draft"] {
        replaces = tx
            .query_typed(
                "select gnomon.write_community($1, 'support', array[$2]::uuid[], null,
                                               array[$3]::uuid[], $4, '2024-06-01', array[$5],
                                               null, null, 0)",
                &[
                    (&w.t1, Type::UUID),
                    (&replaces, Type::UUID),
                    (&d.g.n.n1, Type::UUID),
                    (&content, Type::TEXT),
                    (&w.t1_support, Type::UUID),
                ],
            )
            .await
            .unwrap()[0]
            .get(0);
    }
    tx.query_typed(
        "select gnomon.end_community($1, 'support', $2)",
        &[(&w.t1, Type::UUID), (&replaces, Type::UUID)],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        is_closed(&w.db, "summary", d.support_summary).await,
        Some(true)
    );
    assert_eq!(is_closed(&w.db, "community", d.community).await, Some(true));
    assert_eq!(is_closed(&w.db, "community", replaces).await, None);
    assert_eq!(
        grew(&before, &summary_and_community_rows(&w.db).await),
        vec![1, 1, 0, 0, 0],
        "one Summary and its Citation, and no Community or Citation or member"
    );
}

#[tokio::test]
async fn an_erasure_leaves_no_setting_that_names_a_scope_the_caller_cannot_see() {
    // The Erasure removes n1's Summary in billing, which a worker of support
    // cannot see, and asks for a run of maintain there. `set constraints`
    // makes it ask before the commit, so the caller reads the settings after.
    let d = summarized().await;
    let w = &d.g.n.w;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(w.t1, &["support"])).await;
    tx.query_typed(
        "select from gnomon.erase_node($1, $2)",
        &[(&w.t1, Type::UUID), (&d.g.n.n1, Type::UUID)],
    )
    .await
    .unwrap();
    tx.batch_execute("set constraints all immediate")
        .await
        .unwrap();
    let asked: String = tx
        .query_typed("select current_setting('gnomon.maintain_requested')", &[])
        .await
        .unwrap()[0]
        .get(0);
    assert!(!asked.is_empty(), "the Erasure asked for no run");
    assert!(!asked.contains("billing"), "the setting reads {asked}");
    tx.commit().await.unwrap();
    let requested: i64 =
        w.db.admin()
            .await
            .query_typed(
                "select count(*) from gnomon.maintain_request where scope = 'billing'",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
    assert_eq!(requested, 1, "billing was asked for no run");
}

#[tokio::test]
async fn no_caller_runs_the_summary_deletes_and_an_erasure_removes_the_summaries_that_drew_on_its_node_in_every_scope()
 {
    let d = summarized().await;
    let w = &d.g.n.w;
    let t1 = w.t1;
    // A Node of billing that no Edge joins to n1, with a Summary of its own.
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let billing = store.as_worker(TenantId(t1), Scope::new("billing"), None);
    let (apart, _) = billing
        .create_node(
            &gnomon::NewNode {
                tenant: Some(TenantId(t1)),
                scope: Scope::new("billing"),
                kind: gnomon::ROOT_NODE_KIND.into(),
            },
            &gnomon::Patch::new(
                EpisodeId(w.t1_billing),
                gnomon::ValidTime::UNKNOWN,
                serde_json::from_value(json!({ "name": "apart" })).unwrap(),
            ),
        )
        .await
        .unwrap();
    let apart_summary = billing
        .write_summary(
            TenantId(t1),
            &gnomon::NewSummary {
                scope: Scope::new("billing"),
                node: apart,
                content: "billing's other Node".into(),
                as_of_valid: "2024-06-01T00:00:00Z".parse().unwrap(),
                citations: vec![gnomon::DerivedCitation::of(EpisodeId(w.t1_billing))],
            },
            0,
            0,
        )
        .await
        .unwrap()
        .0;
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support", "billing"])).await;
        let r = tx
            .query_typed(
                "select gnomon.erase_summaries_and_communities($1, array[$2], '{}')",
                &[(&t1, Type::UUID), (&d.billing_summary, Type::UUID)],
            )
            .await;
        assert_refused(r, &format!("{role} the Summary deletes"));
    }

    // The worker of support erases n1. In the same transaction it still sees
    // no Summary of billing, though its Erasure removed one.
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
    tx.query_typed(ERASE_NODE, &[(&t1, Type::UUID), (&d.g.n.n1, Type::UUID)])
        .await
        .unwrap();
    let seen: i64 = tx
        .query_typed(
            "select count(*) from gnomon.summary where scope = 'billing'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(
        seen, 0,
        "the worker sees billing's Summaries after an Erasure"
    );
    tx.commit().await.unwrap();

    // n1's Summaries in both Scopes and its Community are gone, and so is the
    // Summary of billing's Node, whose Edge to n1 went too. The Summary of a
    // Node no erased Edge joins stands.
    let admin = w.db.admin().await;
    for (table, id, stands) in [
        ("summary", d.support_summary, false),
        ("summary", d.billing_summary, false),
        ("community", d.community, false),
        ("summary", d.billing_node_summary, false),
        ("summary", apart_summary, true),
    ] {
        let n = admin
            .query_typed(
                &format!("select from gnomon.{table} where id = $1"),
                &[(&id, Type::UUID)],
            )
            .await
            .unwrap()
            .len();
        assert_eq!(n == 1, stands, "{table} {id}");
    }
    let cited: i64 = admin
        .query_typed(
            "select count(*) from gnomon.summary_citation where summary_id = $1",
            &[(&apart_summary, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(
        cited, 1,
        "the Summary that drew on nothing erased lost its Citation"
    );
}
