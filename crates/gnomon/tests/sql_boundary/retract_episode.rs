//! Retract Episode (ADR-0003, ADR-0007, ADR-0009). It runs as the invoker, so
//! a caller gets no UPDATE or DELETE right from it, deletes no committed
//! history, and cannot retract an Episode outside its Tenant and Scopes. The
//! marker that stops an Episode's Contributions counting is written only by
//! it.

use crate::helpers::{
    USER, WORKER, as_caller, assert_invalid_write, assert_refused, claims, nodes,
};
use tokio_postgres::types::Type;
use uuid::Uuid;

const RETRACT_EPISODE: &str = "select versions from gnomon.retract_episode($1, $2)";

#[tokio::test]
async fn retract_episode_deletes_no_committed_row_and_closes_the_version_in_recorded_time_only() {
    let n = nodes().await;
    let t1 = n.w.t1;
    let admin = n.w.db.admin().await;
    let counts = || async {
        admin
            .query_typed(
                "select (select count(*) from gnomon.version),
                        (select count(*) from gnomon.citation),
                        (select count(*) from gnomon.contribution),
                        (select count(*) from gnomon.episode)",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .flat_map(|r| (0..4).map(|i| r.get::<_, i64>(i)).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    };
    let before = counts().await;
    for role in [USER, WORKER] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        let rows = tx
            .query_typed(
                RETRACT_EPISODE,
                &[(&t1, Type::UUID), (&n.w.t1_support, Type::UUID)],
            )
            .await
            .unwrap();
        let retracted: Vec<Uuid> = rows[0].get(0);
        // The first role retracts the open Version, the second finds none.
        assert_eq!(retracted.len(), usize::from(role == USER), "{role}");
        tx.commit().await.unwrap();
    }
    let after = counts().await;
    assert_eq!(after[0], before[0], "no Version row deleted or added");
    assert_eq!(after[1], before[1], "no Citation deleted");
    assert_eq!(
        after[2], before[2],
        "no Contribution deleted or added (#258)"
    );
    assert_eq!(after[3], before[3], "the Episode stays");
    let open = admin
        .query_typed(
            "select recorded_to <> 'infinity' from gnomon.version where id = $1",
            &[(&n.open, Type::UUID)],
        )
        .await
        .unwrap();
    assert!(open[0].get::<_, bool>(0), "closed in Recorded time");
    // Tenant two is untouched.
    let other = admin
        .query_typed(
            "select count(*) from gnomon.version where tenant_id = $1 and recorded_to = 'infinity'",
            &[(&n.w.t2, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(other[0].get::<_, i64>(0), 1);
}

#[tokio::test]
async fn a_caller_cannot_retract_an_episode_of_another_tenant_or_a_scope_it_cannot_see() {
    let n = nodes().await;
    let (t1, t2) = (n.w.t1, n.w.t2);
    for role in [USER, WORKER] {
        // Tenant two's Episode, named under Tenant one's claims.
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        assert_refused(
            tx.query_typed(
                RETRACT_EPISODE,
                &[(&t2, Type::UUID), (&n.w.t2_support, Type::UUID)],
            )
            .await,
            &format!("{role}: another Tenant's Episode by its Tenant"),
        );
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        assert_invalid_write(
            tx.query_typed(
                RETRACT_EPISODE,
                &[(&t1, Type::UUID), (&n.w.t2_support, Type::UUID)],
            )
            .await,
            &format!("Episode {} is not visible to the caller", n.w.t2_support),
        );
        // Tenant one's Episode in a Scope the claims do not name.
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        assert_invalid_write(
            tx.query_typed(
                RETRACT_EPISODE,
                &[(&t1, Type::UUID), (&n.w.t1_billing, Type::UUID)],
            )
            .await,
            &format!("Episode {} is not visible to the caller", n.w.t1_billing),
        );
    }
    let rows =
        n.w.db
            .admin()
            .await
            .query_typed("select count(*) from gnomon.episode_retraction", &[])
            .await
            .unwrap();
    assert_eq!(rows[0].get::<_, i64>(0), 0);
}
