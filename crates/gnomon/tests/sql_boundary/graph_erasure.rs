//! Erase a Node, an Edge or a Scope (ADR-0003, ADR-0005, ADR-0009). Erasure
//! as the eraser: granted to no caller role, refused across Tenants and for
//! what the caller cannot see, and its reach into other Scopes, which erases
//! the Edges joining an erased Node, is open to no caller.

use crate::helpers::{
    ERASE_NODE, USER, WORKER, as_caller, assert_refused, claims, graph, nodes, row_count,
    version_rows,
};
use tokio_postgres::types::Type;
use uuid::Uuid;

const ERASE_EDGE: &str = "select erased_edges from gnomon.erase_edge($1, $2)";
const ERASE_SCOPE: &str = "select erased_nodes from gnomon.erase_scope($1, $2)";

#[tokio::test]
async fn a_caller_role_without_the_grant_cannot_erase_a_node_an_edge_or_a_scope() {
    let n = nodes().await;
    let before = row_count(&n.w.db).await;
    let t1 = n.w.t1;
    let edge: Uuid = {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
        let id = tx
            .query_typed(
                "select gnomon.create_edge($1, 'support', 'edge', $2, $2)",
                &[(&t1, Type::UUID), (&n.n1, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.commit().await.unwrap();
        id
    };
    let before = before + 1;
    for role in [USER, WORKER] {
        for (sql, id, what) in [
            (ERASE_NODE, Some(n.n1), "a Node"),
            (ERASE_EDGE, Some(edge), "an Edge"),
            (ERASE_SCOPE, None, "a Scope"),
        ] {
            let mut client = n.w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
            let r = match id {
                Some(id) => {
                    tx.query_typed(sql, &[(&t1, Type::UUID), (&id, Type::UUID)])
                        .await
                }
                None => {
                    tx.query_typed(sql, &[(&t1, Type::UUID), (&"support", Type::TEXT)])
                        .await
                }
            };
            assert_refused(r, &format!("{role} erasing {what} without the grant"));
        }
    }
    assert_eq!(row_count(&n.w.db).await, before, "nothing was erased");
}

#[tokio::test]
async fn a_caller_with_the_grant_cannot_erase_another_tenants_node_edge_or_scope_or_one_it_cannot_see()
 {
    let g = graph().await;
    let (t1, t2) = (g.n.w.t1, g.n.w.t2);
    let before = row_count(&g.n.w.db).await;
    // (claims' Tenant, the call's Tenant, the call, the target, what, refused
    // for privilege rather than as not visible)
    enum Target {
        Id(Uuid),
        Scope(&'static str),
    }
    let cases = [
        (
            t1,
            t2,
            ERASE_NODE,
            Target::Id(g.n.n2),
            "another Tenant's Node",
            true,
        ),
        (
            t1,
            t1,
            ERASE_NODE,
            Target::Id(g.n.n2),
            "another Tenant's Node by ID",
            false,
        ),
        (
            t1,
            t1,
            ERASE_NODE,
            Target::Id(g.billing_node),
            "a Node of a Scope it cannot see",
            false,
        ),
        (
            t1,
            Uuid::nil(),
            ERASE_NODE,
            Target::Id(g.n.n1),
            "a Node of the nil Tenant",
            true,
        ),
        (
            t2,
            t1,
            ERASE_NODE,
            Target::Id(g.n.n1),
            "a Node under another Tenant's claims",
            true,
        ),
        (
            t1,
            t2,
            ERASE_EDGE,
            Target::Id(g.t2_edge),
            "another Tenant's Edge",
            true,
        ),
        (
            t1,
            t1,
            ERASE_EDGE,
            Target::Id(g.t2_edge),
            "another Tenant's Edge by ID",
            false,
        ),
        (
            t1,
            t1,
            ERASE_EDGE,
            Target::Id(g.billing_edge),
            "an Edge of a Scope it cannot see",
            false,
        ),
        (
            t1,
            t1,
            ERASE_EDGE,
            Target::Id(g.crossing_edge),
            "an Edge of a Scope it cannot see that joins its Node",
            false,
        ),
        (
            t1,
            t2,
            ERASE_SCOPE,
            Target::Scope("support"),
            "another Tenant's Scope",
            true,
        ),
        (
            t1,
            t1,
            ERASE_SCOPE,
            Target::Scope("billing"),
            "a Scope it cannot see",
            false,
        ),
        (
            t2,
            t1,
            ERASE_SCOPE,
            Target::Scope("support"),
            "a Scope under another Tenant's claims",
            true,
        ),
    ];
    for (claimed, tenant, sql, target, what, privilege) in cases {
        let mut client = g.n.w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(claimed, &["support"])).await;
        let r = match target {
            Target::Id(id) => {
                tx.query_typed(sql, &[(&tenant, Type::UUID), (&id, Type::UUID)])
                    .await
            }
            Target::Scope(s) => {
                tx.query_typed(sql, &[(&tenant, Type::UUID), (&s, Type::TEXT)])
                    .await
            }
        };
        if privilege {
            assert_refused(r, what);
        } else {
            match r {
                Err(e) => assert_eq!(e.code().map(|c| c.code()), Some("9GW01"), "{what}: {e:?}"),
                Ok(v) => panic!("erasing {what} was allowed: {v:?}"),
            }
        }
    }
    assert_eq!(row_count(&g.n.w.db).await, before, "nothing was erased");
}

#[tokio::test]
async fn no_caller_calls_erasures_parts_and_an_erasure_widens_nothing_after_it() {
    let g = graph().await;
    let t1 = g.n.w.t1;
    for role in [USER, WORKER] {
        for (sql, what) in [
            (
                "select gnomon.erase_versioned_rows($1, array[$2])",
                "the row deletes",
            ),
            (
                "select gnomon.erase_empty_nodes($1, array[$2])",
                "the deletes of the Nodes left with nothing",
            ),
            (
                "select gnomon.erase_graph($1, null, array[$2], '{}')",
                "the shared Erasure",
            ),
        ] {
            let mut client = g.n.w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(t1, &["support", "billing"])).await;
            let r = tx
                .query_typed(sql, &[(&t1, Type::UUID), (&g.n.n1, Type::UUID)])
                .await;
            assert_refused(r, &format!("{role} {what}"));
        }
    }

    // The worker of support erases n1, which an Edge of billing joins, and
    // that Edge goes. In the same transaction the worker still sees nothing
    // of billing and still cannot erase billing's other Edge.
    let mut client = g.n.w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
    let edges: Vec<Uuid> = tx
        .query_typed(
            "select erased_edges from gnomon.erase_node($1, $2)",
            &[(&t1, Type::UUID), (&g.n.n1, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    // The Edge went, and the result does not name it: it is billing's.
    assert!(
        edges.is_empty(),
        "the result names billing's Edge {edges:?}"
    );
    for table in ["edge", "contribution", "version", "citation", "node"] {
        let n: i64 = tx
            .query_typed(
                &format!("select count(*) from gnomon.{table} where scope = 'billing'"),
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(
            n, 0,
            "the worker sees billing's {table} rows after an Erasure"
        );
    }
    let mut tx = tx;
    let attempt = tx.savepoint("attempt").await.unwrap();
    let r = attempt
        .query_typed(
            ERASE_EDGE,
            &[(&t1, Type::UUID), (&g.billing_edge, Type::UUID)],
        )
        .await;
    match r {
        Err(e) => assert_eq!(e.code().map(|c| c.code()), Some("9GW01"), "{e:?}"),
        Ok(v) => panic!("an Erasure widened what the caller may erase: {v:?}"),
    }
    attempt.rollback().await.unwrap();
    // Once the Erasure commits, billing's Edge that joined n1 is gone.
    tx.commit().await.unwrap();
    let crossing: i64 =
        g.n.w
            .db
            .admin()
            .await
            .query_typed(
                "select count(*) from gnomon.edge where id = $1",
                &[(&g.crossing_edge, Type::UUID)],
            )
            .await
            .unwrap()[0]
            .get(0);
    assert_eq!(crossing, 0, "the Edge of billing that joined n1 stands");
    assert!(
        version_rows(&g.n.w.db, g.billing_node).await.0 > 0,
        "billing's Node keeps its Versions"
    );
}
