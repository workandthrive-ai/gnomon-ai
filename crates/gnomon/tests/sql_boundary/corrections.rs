//! Correction, End of validity and Retraction (ADR-0007, ADR-0009). A
//! statement is held like a Contribution: callers read it and write it only
//! through the Store, and nothing changes or deletes it but Erasure. The merge
//! reads a statement only through the Contributions that carry its ID.

use crate::helpers::{
    USER, WORKER, as_caller, assert_invalid_write, assert_refused, claims, nodes,
};
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;

const END_VALIDITY: &str =
    "select status from gnomon.end_validity($1, $2, false, $3, $4::text::timestamptz, 'instant')";
const RETRACT_VERSION: &str = "select status from gnomon.retract_version($1, $2, false, $3, $4)";

#[tokio::test]
async fn a_caller_ending_validity_gives_a_finite_instant_and_a_precision_of_the_four() {
    // The Rust core cannot pass these: an SQL caller can.
    let n = nodes().await;
    let t1 = n.w.t1;
    for (when, precision) in [
        (Some("infinity"), Some("day")),
        (Some("-infinity"), Some("day")),
        (None, Some("day")),
        (Some("2024-03-01"), None),
        (Some("2024-03-01"), Some("week")),
    ] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(t1, &["support"])).await;
        assert_invalid_write(
            tx.query_typed(
                "select status from gnomon.end_validity($1, $2, false, $3, $4::text::timestamptz, $5)",
                &[
                    (&t1, Type::UUID),
                    (&n.n1, Type::UUID),
                    (&n.w.t1_support, Type::UUID),
                    (&when, Type::TEXT),
                    (&precision, Type::TEXT),
                ],
            )
            .await,
            "an End of validity gives an instant and a precision of year, month, day or instant",
        );
    }
}

#[tokio::test]
async fn a_caller_cannot_end_or_retract_in_another_tenant_or_scope_or_a_version_that_is_not_current()
 {
    let n = nodes().await;
    let (t1, t2) = (n.w.t1, n.w.t2);
    for role in [USER, WORKER] {
        // Another Tenant's claims, naming tenant one.
        for (sql, version) in [(END_VALIDITY, None), (RETRACT_VERSION, Some(n.open))] {
            let mut client = n.w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(t2, &["support"])).await;
            let r = match version {
                None => {
                    tx.query_typed(
                        sql,
                        &[
                            (&t1, Type::UUID),
                            (&n.n1, Type::UUID),
                            (&n.w.t1_support, Type::UUID),
                            (&"2024-03-01", Type::TEXT),
                        ],
                    )
                    .await
                }
                Some(v) => {
                    tx.query_typed(
                        sql,
                        &[
                            (&t1, Type::UUID),
                            (&n.n1, Type::UUID),
                            (&n.w.t1_support, Type::UUID),
                            (&v, Type::UUID),
                        ],
                    )
                    .await
                }
            };
            assert_refused(r, &format!("{role}: state about another Tenant's Node"));
        }
        // The right Tenant, but a Scope the claims do not grant.
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["billing"])).await;
        let err = tx
            .query_typed(
                RETRACT_VERSION,
                &[
                    (&t1, Type::UUID),
                    (&n.n1, Type::UUID),
                    (&n.w.t1_billing, Type::UUID),
                    (&n.open, Type::UUID),
                ],
            )
            .await
            .unwrap_err();
        assert_eq!(
            err.code().map(|c| c.code()),
            Some("9GW01"),
            "{role}: {err:?}"
        );

        // A closed Version is history, and another Node's Version is not
        // this Node's.
        for version in [n.closed, n.n2_open] {
            let mut client = n.w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
            let err = tx
                .query_typed(
                    RETRACT_VERSION,
                    &[
                        (&t1, Type::UUID),
                        (&n.n1, Type::UUID),
                        (&n.w.t1_support, Type::UUID),
                        (&version, Type::UUID),
                    ],
                )
                .await
                .unwrap_err();
            assert_eq!(
                err.code().map(|c| c.code()),
                Some("9GW01"),
                "{role}: {err:?}"
            );
        }
    }
    let rows =
        n.w.db
            .admin()
            .await
            .query_typed("select count(*) from gnomon.statement", &[])
            .await
            .unwrap();
    assert_eq!(
        rows[0].get::<_, i64>(0),
        0,
        "no refused call left a statement"
    );
}

#[tokio::test]
async fn a_correction_closes_the_earlier_version_and_no_caller_can_reopen_or_rewrite_it() {
    let n = nodes().await;
    let t1 = n.w.t1;
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
    tx.query_typed(
        "select status from gnomon.correct_node($1, $2, $3, null, null, null, null,
           '{\"name\": \"corrected\"}', null)",
        &[
            (&t1, Type::UUID),
            (&n.n1, Type::UUID),
            (&n.w.t1_support, Type::UUID),
        ],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // The earlier Version is closed, and its Recorded time is not rewritten.
    let rows =
        n.w.db
            .admin()
            .await
            .query_typed(
                "select recorded_to < 'infinity', recorded_from < recorded_to
             from gnomon.version where id = $1",
                &[(&n.open, Type::UUID)],
            )
            .await
            .unwrap();
    assert!(rows[0].get::<_, bool>(0));
    for sql in [
        "update gnomon.version set recorded_to = 'infinity' where id = $1",
        "update gnomon.version set recorded_to = recorded_from + interval '1 microsecond'
           where id = $1",
        "delete from gnomon.version where id = $1",
    ] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
        let r = tx.execute_typed(sql, &[(&n.open, Type::UUID)]).await;
        let e = r.expect_err(sql);
        assert_eq!(
            e.code(),
            Some(&SqlState::INSUFFICIENT_PRIVILEGE),
            "{sql}: {e:?}"
        );
    }
    let rows =
        n.w.db
            .admin()
            .await
            .query_typed(
                "select recorded_to < 'infinity' from gnomon.version where id = $1",
                &[(&n.open, Type::UUID)],
            )
            .await
            .unwrap();
    assert!(
        rows[0].get::<_, bool>(0),
        "the earlier Version is still closed"
    );
}
