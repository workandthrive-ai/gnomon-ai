//! Stage records (ADR-0011): no caller reads, writes or claims another
//! Tenant's or Scope's.

use crate::helpers::{
    USER, WORKER, World, as_caller, assert_invalid_write, assert_refused, claims, visible_ids,
    world,
};
use crate::support;
use crate::support::TestDb;
use gnomon::{EpisodeId, Scope, Store, TenantId};
use tokio_postgres::Client;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// The stage tables (ADR-0011), which `0001_schema.sql` creates.
const STAGE_TABLES: &[&str] = &["stage_record", "stage_usage"];

/// `world()` with stage records for its Episodes: each Episode's graph stage
/// failed once and is due again in an hour, with usage counts, and its
/// sentences stage is pending, so it is due now. Written through the Store
/// by the worker of each Episode's own Tenant and Scope.
async fn staged_world() -> World {
    let w = world().await;
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let admin = w.db.admin().await;
    let episodes = admin
        .query_typed("select tenant_id, scope, id from gnomon.episode", &[])
        .await
        .unwrap();
    for row in &episodes {
        let (tenant, scope, episode): (Uuid, String, Uuid) = (row.get(0), row.get(1), row.get(2));
        let (tenant, episode) = (TenantId(tenant), EpisodeId(episode));
        let caller = store.as_worker(tenant, Scope::new(scope), None);
        caller
            .write_stages(tenant, &[gnomon::StageWrite::pending(episode, "graph")])
            .await
            .unwrap();
        let claim = caller
            .claim_stage(tenant, Some(episode), std::time::Duration::from_secs(3600))
            .await
            .unwrap()
            .unwrap();
        caller
            .write_stages(
                tenant,
                &[
                    gnomon::StageWrite::finish(
                        &claim,
                        gnomon::StageOutcome::Retry {
                            error: gnomon::StageError {
                                code: "rate_limited".into(),
                                status: Some(429),
                            },
                            after: std::time::Duration::from_secs(3600),
                        },
                        vec![gnomon::StageUsage {
                            model: "claude-sonnet-5-5".into(),
                            calls: 1,
                            input_tokens: 100,
                            output_tokens: 10,
                            cost_usd: None,
                        }],
                    ),
                    gnomon::StageWrite::pending(episode, "sentences"),
                ],
            )
            .await
            .unwrap();
    }
    w
}

/// Every row of the stage tables, read past RLS.
async fn stage_rows(db: &TestDb) -> Vec<String> {
    let admin = db.admin().await;
    let tables: Vec<String> = STAGE_TABLES.iter().map(|t| t.to_string()).collect();
    support::erasure::rows_of(&admin, &tables).await
}

#[tokio::test]
async fn a_caller_cannot_read_another_tenants_or_scopes_stage_records() {
    let w = staged_world().await;
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        for table in STAGE_TABLES {
            let ids = visible_ids(
                &tx,
                &format!("select distinct episode_id from gnomon.{table}"),
                &[],
            )
            .await;
            assert_eq!(ids, vec![w.t1_support], "{role} read {table}: {ids:?}");
        }
        for (tenant, episode) in [(w.t1, w.t1_billing), (w.t2, w.t2_support)] {
            for function in ["read_stage_records", "read_stage_usage"] {
                let rows = tx
                    .query_typed(
                        &format!("select * from gnomon.{function}($1, $2)"),
                        &[(&tenant, Type::UUID), (&episode, Type::UUID)],
                    )
                    .await
                    .unwrap();
                assert!(rows.is_empty(), "{role} read {episode} through {function}");
            }
        }
    }
}

#[tokio::test]
async fn a_caller_cannot_write_another_tenants_or_scopes_stage_records() {
    let w = staged_world().await;
    let before = stage_rows(&w.db).await;
    let mut client = w.db.login().await;
    let caller = claims(w.t1, &["support"]);

    // The stage functions, for another Tenant's or Scope's Episode.
    for (tenant, episode) in [(w.t1, w.t1_billing), (w.t2, w.t2_support)] {
        for (sql, code) in [
            ("select gnomon.stage_pending($1, $2, 'forged')", "9GW01"),
            (
                "select gnomon.add_stage_usage($1, $2, 'graph', 'forged', 1, 1, 1, null)",
                "9GW01",
            ),
            (
                "select gnomon.finish_stage($1, $2, 'graph', gen_random_uuid(), 'succeeded', null, null, null)",
                "9GS01",
            ),
        ] {
            let tx = as_caller(&mut client, WORKER, &caller).await;
            let refused = tx
                .query_typed(sql, &[(&tenant, Type::UUID), (&episode, Type::UUID)])
                .await;
            match refused {
                Err(e) => assert_eq!(e.code().map(SqlState::code), Some(code), "{sql}: {e:?}"),
                Ok(_) => panic!("{sql} for {episode} was allowed"),
            }
        }
    }

    assert_eq!(stage_rows(&w.db).await, before);
}

#[tokio::test]
async fn a_caller_cannot_claim_another_tenants_or_scopes_stage_records() {
    let w = staged_world().await;
    let mut client = w.db.login().await;
    for (role, tenant, episode) in [
        (USER, w.t1, None),
        (WORKER, w.t1, Some(w.t1_billing)),
        (WORKER, w.t2, None),
        (WORKER, w.t2, Some(w.t2_support)),
    ] {
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        let claimed = visible_ids(
            &tx,
            "select episode_id from gnomon.claim_stage($1, $2, interval '1 hour')",
            &[(&tenant, Type::UUID), (&episode, Type::UUID)],
        )
        .await;
        if tenant == w.t1 && episode.is_none() {
            assert_eq!(claimed, vec![w.t1_support], "{role} claimed {claimed:?}");
        } else {
            assert!(claimed.is_empty(), "{role} claimed {claimed:?} in {tenant}");
        }
        tx.rollback().await.unwrap();
    }
    // Claims that bind no Tenant or Scope claim nothing.
    for no_claims in [
        "{}",
        r#"{"app_metadata": {"tenant_id": null, "scopes": []}}"#,
    ] {
        let tx = as_caller(&mut client, WORKER, no_claims).await;
        let claimed = visible_ids(
            &tx,
            "select episode_id from gnomon.claim_stage($1, null, interval '1 hour')",
            &[(&w.t1, Type::UUID)],
        )
        .await;
        assert!(claimed.is_empty(), "claims {no_claims} claimed {claimed:?}");
    }
    // The other Tenant's and Scope's pending records are still pending.
    let admin = w.db.admin().await;
    let pending: i64 = admin
        .query_typed(
            "select count(*) from gnomon.stage_record where stage = 'sentences' and status = 'pending'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(pending, 4);
}

#[tokio::test]
async fn a_claim_gives_a_lease_of_zero_or_longer() {
    let w = staged_world().await;
    let mut client = w.db.login().await;
    for lease in ["null", "interval '-1 second'"] {
        let tx = as_caller(&mut client, WORKER, &claims(w.t1, &["support"])).await;
        let refused = tx
            .query_typed(
                &format!("select episode_id from gnomon.claim_stage($1, null, {lease})"),
                &[(&w.t1, Type::UUID)],
            )
            .await;
        assert_invalid_write(refused, "a lease is zero or longer");
        tx.rollback().await.unwrap();
    }
}

#[tokio::test]
async fn a_claim_takes_a_retry_span_of_zero_or_longer() {
    let w = staged_world().await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(w.t1, &["support"])).await;
    let refused = tx
        .query_typed(
            "select episode_id from gnomon.claim_stage($1, null, interval '1 hour', 1, \
             interval '-1 second')",
            &[(&w.t1, Type::UUID)],
        )
        .await;
    assert_invalid_write(refused, "a retry span is zero or longer");
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn a_finish_gives_one_of_the_three_outcomes_and_an_error_only_for_a_failure() {
    let w = staged_world().await;
    let mut client = w.db.login().await;
    let outcome = "a claimed stage finishes as succeeded, retry or failed";
    let error = "a stage that fails records an error code, and one that succeeds records no error";
    let retry = "a retry, and only a retry, is due after an interval of zero or longer";
    for (status, code, after, message) in [
        ("null", "null", "null", outcome),
        ("'pending'", "null", "null", outcome),
        ("'succeeded'", "'model_error'", "null", error),
        ("'retry'", "'rate_limited'", "null", retry),
        ("'retry'", "'rate_limited'", "interval '-1 second'", retry),
        ("'succeeded'", "null", "interval '1 hour'", retry),
    ] {
        let tx = as_caller(&mut client, WORKER, &claims(w.t1, &["support"])).await;
        let refused = tx
            .query_typed(
                &format!(
                    "select gnomon.finish_stage($1, $2, 'graph', gen_random_uuid(), {status}, {code}, null, {after})"
                ),
                &[(&w.t1, Type::UUID), (&w.t1_support, Type::UUID)],
            )
            .await;
        assert_invalid_write(refused, message);
        tx.rollback().await.unwrap();
    }
}

#[tokio::test]
async fn a_maintain_call_names_the_callers_own_tenant_and_intervals_it_can_keep() {
    let w = staged_world().await;
    let mut client = w.db.login().await;
    let failed =
        "a run that failed records an error code and a retry delay, and one that succeeded neither";
    for (sql, tenant, refusal) in [
        (
            "select gnomon.schedule_maintain($1, interval '1 hour')",
            w.t2,
            Some((
                SqlState::INSUFFICIENT_PRIVILEGE,
                "a schedule may be set only in the caller's own Tenant",
            )),
        ),
        (
            "select * from gnomon.claim_maintain($1, interval '1 hour')",
            w.t2,
            Some((
                SqlState::INSUFFICIENT_PRIVILEGE,
                "a claim may claim only in the caller's own Tenant",
            )),
        ),
        (
            "select gnomon.schedule_maintain($1, null)",
            w.t1,
            Some((
                SqlState::from_code(gnomon::INVALID_WRITE),
                "a schedule is longer than zero",
            )),
        ),
        (
            "select gnomon.schedule_maintain($1, interval '0')",
            w.t1,
            Some((
                SqlState::from_code(gnomon::INVALID_WRITE),
                "a schedule is longer than zero",
            )),
        ),
        (
            "select * from gnomon.claim_maintain($1, null)",
            w.t1,
            Some((
                SqlState::from_code(gnomon::INVALID_WRITE),
                "a lease is zero or longer",
            )),
        ),
        (
            "select * from gnomon.claim_maintain($1, interval '0')",
            w.t1,
            None,
        ),
        (
            "select gnomon.finish_maintain($1, 'support', gen_random_uuid(), null, interval '1 hour', null)",
            w.t1,
            Some((SqlState::from_code(gnomon::INVALID_WRITE), failed)),
        ),
        (
            "select gnomon.finish_maintain($1, 'support', gen_random_uuid(), null, null, interval '0')",
            w.t1,
            Some((SqlState::from_code(gnomon::INVALID_WRITE), failed)),
        ),
    ] {
        let tx = as_caller(&mut client, WORKER, &claims(w.t1, &["support"])).await;
        let result = tx.query_typed(sql, &[(&tenant, Type::UUID)]).await;
        match (result, refusal) {
            (Ok(_), None) => {}
            (Err(e), Some((code, message))) => {
                assert_eq!(e.code(), Some(&code), "{sql}: {e:?}");
                assert_eq!(e.as_db_error().unwrap().message(), message, "{sql}");
            }
            (other, refusal) => panic!("{sql}: expected {refusal:?}, got {other:?}"),
        }
        tx.rollback().await.unwrap();
    }
}

#[tokio::test]
async fn a_count_of_due_work_naming_another_tenant_counts_nothing() {
    let w = staged_world().await;
    let mut client = w.db.login().await;
    let both = claims(w.t1, &["support", "billing"]);
    let tx = as_caller(&mut client, WORKER, &both).await;
    tx.query_typed(
        "select gnomon.schedule_maintain($1, interval '1 hour')",
        &[(&w.t1, Type::UUID)],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let tx = as_caller(&mut client, WORKER, &both).await;
    let mut counts = Vec::new();
    for tenant in [w.t1, w.t2] {
        let row = tx
            .query_typed(
                "select stages, maintains from gnomon.count_due($1)",
                &[(&tenant, Type::UUID)],
            )
            .await
            .unwrap();
        counts.push((row[0].get::<_, i64>(0), row[0].get::<_, i64>(1)));
    }
    tx.rollback().await.unwrap();
    assert!(counts[0].0 > 0 && counts[0].1 > 0, "{counts:?}");
    assert_eq!(counts[1], (0, 0), "{counts:?}");
}

#[tokio::test]
async fn a_maintain_finish_ends_only_the_claim_it_names() {
    let w = staged_world().await;
    let mut client = w.db.login().await;
    let both = claims(w.t1, &["support", "billing"]);
    let tx = as_caller(&mut client, WORKER, &both).await;
    tx.query_typed(
        "select gnomon.schedule_maintain($1, interval '1 hour')",
        &[(&w.t1, Type::UUID)],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let claim =
        "select scope, attempts, claim_id from gnomon.claim_maintain($1, interval '1 hour')";
    let claim_lapsing =
        "select scope, attempts, claim_id from gnomon.claim_maintain($1, interval '0')";
    let succeed = "select gnomon.finish_maintain($1, $2, $3, null, null, interval '1 hour')";
    let fail = "select gnomon.finish_maintain($1, $2, $3, 'store_error', interval '0', null)";
    let lost = |result: Result<_, tokio_postgres::Error>| {
        let e = result.expect_err("the claim is no longer held");
        assert_eq!(
            e.code().map(|c| c.code()),
            Some(gnomon::STAGE_CLAIM_LOST),
            "{e:?}"
        );
    };
    let c = &mut client;
    let t = w.t1;

    // Both Scopes are due at the same instant, so the claims go in Scope order.
    let billing_1 = claimed(c, &both, t, claim).await;
    assert_eq!((billing_1.0.as_str(), billing_1.1), ("billing", 1));
    // A held claim is not counted as due.
    let tx = as_caller(c, WORKER, &both).await;
    let due: i64 = tx
        .query_typed(
            "select maintains from gnomon.count_due($1)",
            &[(&t, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(due, 1);
    tx.rollback().await.unwrap();
    let support_1 = claimed(c, &both, t, claim).await;
    assert_eq!((support_1.0.as_str(), support_1.1), ("support", 1));
    // A claim's id finishes only the Scope it claimed.
    lost(maintain_call(c, &both, t, succeed, Some(("billing", support_1.2))).await);
    // A finish of one Scope leaves the other's claim held.
    maintain_call(c, &both, t, fail, Some(("billing", billing_1.2)))
        .await
        .unwrap();
    maintain_call(c, &both, t, succeed, Some(("support", support_1.2)))
        .await
        .unwrap();
    // A failed run is no longer claimed, though its attempt count stays.
    lost(maintain_call(c, &both, t, fail, Some(("billing", billing_1.2))).await);
    // A claim whose lease ran out is taken again, and its finish is refused.
    let billing_2 = claimed(c, &both, t, claim_lapsing).await;
    assert_eq!((billing_2.0.as_str(), billing_2.1), ("billing", 2));
    let billing_3 = claimed(c, &both, t, claim).await;
    assert_eq!((billing_3.0.as_str(), billing_3.1), ("billing", 3));
    lost(maintain_call(c, &both, t, succeed, Some(("billing", billing_2.2))).await);
    maintain_call(c, &both, t, succeed, Some(("billing", billing_3.2)))
        .await
        .unwrap();
}

/// The (Scope, attempt, claim id) of a claim that takes a run.
async fn claimed(
    client: &mut Client,
    claims: &str,
    tenant: Uuid,
    sql: &str,
) -> (String, i32, Uuid) {
    maintain_call(client, claims, tenant, sql, None)
        .await
        .unwrap()
        .expect("a Scope is due")
}

/// Runs a `maintain` call as the worker in a transaction of its own, which
/// commits when the call succeeds: a claim with the Tenant alone, a finish
/// with a Scope and a claim id too. It returns what a claim gives.
async fn maintain_call(
    client: &mut Client,
    claims: &str,
    tenant: Uuid,
    sql: &str,
    run: Option<(&str, Uuid)>,
) -> Result<Option<(String, i32, Uuid)>, tokio_postgres::Error> {
    let tx = as_caller(client, WORKER, claims).await;
    let result = match run {
        None => tx.query_typed(sql, &[(&tenant, Type::UUID)]).await,
        Some((scope, id)) => {
            tx.query_typed(
                sql,
                &[
                    (&tenant, Type::UUID),
                    (&scope, Type::TEXT),
                    (&id, Type::UUID),
                ],
            )
            .await
        }
    };
    match result {
        Ok(rows) => {
            tx.commit().await.unwrap();
            Ok(rows
                .first()
                .filter(|r| r.columns().len() == 3)
                .map(|r| (r.get(0), r.get(1), r.get(2))))
        }
        Err(e) => {
            tx.rollback().await.unwrap();
            Err(e)
        }
    }
}

#[tokio::test]
async fn a_caller_cannot_delete_a_stage_record_or_change_what_it_names() {
    let w = staged_world().await;
    let before = stage_rows(&w.db).await;
    let mut client = w.db.login().await;
    for sql in [
        "delete from gnomon.stage_record where episode_id = $1",
        "delete from gnomon.stage_usage where episode_id = $1",
        "update gnomon.stage_record set scope = 'billing' where episode_id = $1",
        "update gnomon.stage_record set episode_id = gnomon.uuid_v7() where episode_id = $1",
        "update gnomon.stage_record set tenant_id = gnomon.uuid_v7() where episode_id = $1",
        "update gnomon.stage_record set stage = 'renamed' where episode_id = $1",
        "update gnomon.stage_record set created_at = now() where episode_id = $1",
        "update gnomon.stage_usage set model = 'renamed' where episode_id = $1",
        "update gnomon.stage_usage set scope = 'billing' where episode_id = $1",
    ] {
        for role in [USER, WORKER] {
            let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
            assert_refused(
                tx.execute_typed(sql, &[(&w.t1_support, Type::UUID)]).await,
                &format!("{role}: {sql}"),
            );
        }
    }
    assert_eq!(stage_rows(&w.db).await, before);
}
