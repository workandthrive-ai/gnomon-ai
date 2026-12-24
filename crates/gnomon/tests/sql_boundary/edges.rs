//! Edges (ADR-0005, ADR-0008, ADR-0009). An Edge's endpoints are Nodes of its
//! own Tenant that the caller can see, of Kinds its Edge Kind allows. Edge
//! Versions are Versions: the guard triggers, the grants and RLS that keep a
//! Node's history keep an Edge's, and no caller gets a new right to change
//! them. A caller stores a Sentence of an Edge Version it sees (migration
//! 0021), which `sentences_and_gaps` covers.

use crate::helpers::{
    CREATE_EDGE, USER, WORKER, as_caller, assert_invalid_write, assert_refused, claims, edges,
};
use crate::support;
use gnomon::{EpisodeId, Scope, Store, TenantId};
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

#[tokio::test]
async fn a_direct_traversal_needs_a_direction_and_follows_every_edge_for_an_empty_kind_list() {
    let e = edges().await;
    let (t1, n1) = (e.n.w.t1, e.n.n1);
    let traverse = "select edge_id from gnomon.traverse($1, $2, now(), null, $3, $4)";
    for direction in [Some("sideways"), None] {
        let mut client = e.n.w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(t1, &["support"])).await;
        let err = tx
            .query_typed(
                traverse,
                &[
                    (&t1, Type::UUID),
                    (&n1, Type::UUID),
                    (&direction, Type::TEXT),
                    (&None::<Vec<String>>, Type::TEXT_ARRAY),
                ],
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.code(),
            Some(&SqlState::INVALID_PARAMETER_VALUE),
            "{direction:?}: {err:?}"
        );
    }
    let mut client = e.n.w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(t1, &["support"])).await;
    for kinds in [None, Some(Vec::<String>::new())] {
        let followed: Vec<Uuid> = tx
            .query_typed(
                traverse,
                &[
                    (&t1, Type::UUID),
                    (&n1, Type::UUID),
                    (&"out", Type::TEXT),
                    (&kinds, Type::TEXT_ARRAY),
                ],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(followed, vec![e.e1], "kinds {kinds:?}");
    }
}

const INSERT_EDGE: &str = "insert into gnomon.edge (tenant_id, scope, kind, source_id, target_id)
     values ($1, 'support', $2, $3, $4)";

#[tokio::test]
async fn a_caller_cannot_join_a_node_in_another_tenant_or_a_scope_it_cannot_see_with_an_edge() {
    let e = edges().await;
    let (t1, n1, n2) = (e.n.w.t1, e.n.n1, e.n.n2);
    for role in [USER, WORKER] {
        for sql in [CREATE_EDGE] {
            for (source, target, side, other) in [
                (n1, n2, "target", n2),
                (n2, n1, "source", n2),
                (n1, e.billing_node, "target", e.billing_node),
                (e.billing_node, n1, "source", e.billing_node),
            ] {
                let mut client = e.n.w.db.login().await;
                let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
                let r = tx
                    .execute_typed(
                        sql,
                        &[
                            (&t1, Type::UUID),
                            (&"edge", Type::TEXT),
                            (&source, Type::UUID),
                            (&target, Type::UUID),
                        ],
                    )
                    .await;
                assert_invalid_write(
                    r,
                    &format!("the {side} Node {other} is not visible to the caller"),
                );
            }
        }
        // An Edge filed under the other Tenant, to that Tenant's Node, finds
        // no Node the caller can see, before RLS refuses the row itself.
        let mut client = e.n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        let r = tx
            .execute_typed(
                CREATE_EDGE,
                &[
                    (&e.n.w.t2, Type::UUID),
                    (&"edge", Type::TEXT),
                    (&n2, Type::UUID),
                    (&n2, Type::UUID),
                ],
            )
            .await;
        assert_invalid_write(
            r,
            &format!("the source Node {n2} is not visible to the caller"),
        );
    }

    // Under the trigger, the foreign keys refuse a cross-Tenant endpoint
    // whatever RLS allows: here the owner, who bypasses RLS, inserts one with
    // the trigger turned off for its own transaction.
    let mut operator = e.n.w.db.operator().await;
    let tx = operator.transaction().await.unwrap();
    tx.batch_execute("alter table gnomon.edge disable trigger edge_check_insert")
        .await
        .unwrap();
    let err = tx
        .execute_typed(
            INSERT_EDGE,
            &[
                (&t1, Type::UUID),
                (&"edge", Type::TEXT),
                (&n1, Type::UUID),
                (&n2, Type::UUID),
            ],
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.code(),
        Some(&SqlState::FOREIGN_KEY_VIOLATION),
        "{err:?}"
    );
    drop(tx);

    let rows: i64 =
        e.n.w
            .db
            .admin()
            .await
            .query_typed("select count(*) from gnomon.edge", &[])
            .await
            .unwrap()[0]
            .get(0);
    assert_eq!(rows, 2, "only the fixture's Edges exist");
}

#[tokio::test]
async fn a_caller_cannot_read_or_traverse_another_tenants_or_scopes_edges() {
    let e = edges().await;
    let (t1, t2) = (e.n.w.t1, e.n.w.t2);
    // A caller who sees both of Tenant one's Scopes joins its support Node to
    // its billing Node with an Edge in support.
    let store = Store::connect(&e.n.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let (crossing, _) = store
        .as_user(support::user(TenantId(t1), &["support", "billing"]))
        .create_edge(
            &gnomon::NewEdge {
                tenant: Some(TenantId(t1)),
                scope: Scope::new("support"),
                kind: gnomon::ROOT_EDGE_KIND.into(),
                source: gnomon::NodeId(e.n.n1),
                target: gnomon::NodeId(e.billing_node),
            },
            &gnomon::Patch::new(
                EpisodeId(e.n.w.t1_support),
                gnomon::ValidTime::UNKNOWN,
                Default::default(),
            ),
        )
        .await
        .unwrap();
    for role in [USER, WORKER] {
        let mut client = e.n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        for table in ["edge", "sentence"] {
            let other: i64 = tx
                .query_typed(
                    &format!("select count(*) from gnomon.{table} where tenant_id <> $1"),
                    &[(&t1, Type::UUID)],
                )
                .await
                .unwrap()[0]
                .get(0);
            assert_eq!(other, 0, "{role} saw another Tenant's {table} rows");
        }
        for (sql, id) in [
            ("select id from gnomon.read_edge($1, $2, now(), null)", e.e2),
            (
                "select id from gnomon.traverse($1, $2, now(), null, 'both', null)",
                e.n.n2,
            ),
            (
                "select id from gnomon.read_nodes($1, array[$2::uuid], now(), null)",
                e.n.n2,
            ),
        ] {
            for tenant in [t1, t2] {
                let rows = tx
                    .query_typed(sql, &[(&tenant, Type::UUID), (&id, Type::UUID)])
                    .await
                    .unwrap();
                assert!(rows.is_empty(), "{role} read Tenant two through {sql}");
            }
        }
        // A caller of support alone reads no Edge that names the billing
        // Node, by ID or by traversal.
        let rows = tx
            .query_typed(
                "select id from gnomon.read_edge($1, $2, now(), null)",
                &[(&t1, Type::UUID), (&crossing.0, Type::UUID)],
            )
            .await
            .unwrap();
        assert!(
            rows.is_empty(),
            "{role} read an Edge to a Node outside its Scopes"
        );
        let rows = tx
            .query_typed(
                "select neighbour_id from gnomon.traverse($1, $2, now(), null, 'both', null)",
                &[(&t1, Type::UUID), (&e.n.n1, Type::UUID)],
            )
            .await
            .unwrap();
        let neighbours: Vec<Uuid> = rows.iter().map(|r| r.get(0)).collect();
        assert_eq!(
            neighbours,
            vec![e.n.n1],
            "{role} traversed out of its Scopes"
        );
        // Tenant one's own Node in billing is out of this caller's Scopes.
        let rows = tx
            .query_typed(
                "select id from gnomon.read_nodes($1, array[$2::uuid, $3::uuid], now(), null)",
                &[
                    (&t1, Type::UUID),
                    (&e.billing_node, Type::UUID),
                    (&e.n.n1, Type::UUID),
                ],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{role} read a Node outside its Scopes");
    }
}

#[tokio::test]
async fn a_caller_cannot_write_another_tenants_edge_or_change_an_edge() {
    let e = edges().await;
    let t1 = e.n.w.t1;
    for role in [USER, WORKER] {
        // Sentences are covered with Sentences, in `sentences_and_gaps`.
        let attempts: [(&str, Vec<Uuid>, &str); 7] = [
            (
                "select gnomon.write_edge($1, $2, $3, null, null, null, null, null, null)",
                vec![e.n.w.t2, e.e2, e.n.w.t2_support],
                "writing another Tenant's Edge",
            ),
            (
                "update gnomon.edge set target_id = $2 where id = $3 and $1::uuid is not null",
                vec![t1, e.n.n1, e.e1],
                "moving an Edge's endpoint",
            ),
            (
                "delete from gnomon.edge where id = $2 and $1::uuid is not null and $3::uuid is not null",
                vec![t1, e.e1, e.e1],
                "deleting an Edge",
            ),
            (
                "insert into gnomon.edge (tenant_id, scope, kind, source_id, target_id, created_at)
                 values ($1, 'support', 'edge', $2, $3, '2000-01-01')",
                vec![t1, e.n.n1, e.n.n1],
                "choosing an Edge's creation time",
            ),
            (
                "delete from gnomon.version where id = $2 and $1::uuid is not null and $3::uuid is not null",
                vec![t1, e.e1_open, e.e1_open],
                "deleting a committed Edge Version",
            ),
            (
                "update gnomon.version set props = '{\"forged\": true}' where id = $2
                 and $1::uuid is not null and $3::uuid is not null",
                vec![t1, e.e1_open, e.e1_open],
                "rewriting an Edge Version's values",
            ),
            (
                "update gnomon.version set recorded_to = '2000-01-01' where id = $2
                 and $1::uuid is not null and $3::uuid is not null",
                vec![t1, e.e1_open, e.e1_open],
                "rewriting an Edge Version's Recorded time",
            ),
        ];
        for (sql, params, what) in attempts {
            let mut client = e.n.w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
            let r = tx
                .execute_typed(
                    sql,
                    &[
                        (&params[0], Type::UUID),
                        (&params[1], Type::UUID),
                        (&params[2], Type::UUID),
                    ],
                )
                .await;
            assert_refused(r, &format!("{role} {what}"));
        }
    }
    let rows =
        e.n.w
            .db
            .admin()
            .await
            .query_typed(
                "select (select count(*) from gnomon.version where edge_id = any($1)),
                    (select count(*) from gnomon.sentence),
                    (select count(*) from gnomon.edge)",
                &[(&vec![e.e1, e.e2], Type::UUID_ARRAY)],
            )
            .await
            .unwrap();
    assert_eq!(
        (
            rows[0].get::<_, i64>(0),
            rows[0].get::<_, i64>(1),
            rows[0].get::<_, i64>(2)
        ),
        (2, 0, 2),
        "the Edges and their Versions are untouched"
    );
}
