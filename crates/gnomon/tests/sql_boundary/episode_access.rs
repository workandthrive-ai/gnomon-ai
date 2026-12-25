//! Episodes under claims: a caller reads and records only in its own Tenant and
//! Scopes, and a Scope not known to be among its Scopes is refused.

use crate::helpers::{USER, WORKER, as_caller, assert_refused, claims, visible_ids, world};
use serde_json::json;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

#[tokio::test]
async fn a_caller_selecting_the_table_directly_sees_only_its_own_tenant_and_scopes() {
    let w = world().await;
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        let ids = visible_ids(&tx, "select id from gnomon.episode", &[]).await;
        assert_eq!(ids, vec![w.t1_support], "{role} saw {ids:?}");

        let by_id = visible_ids(
            &tx,
            "select id from gnomon.episode where id = any($1)",
            &[(&vec![w.t1_billing, w.t2_support], Type::UUID_ARRAY)],
        )
        .await;
        assert!(
            by_id.is_empty(),
            "{role} read another Tenant's or Scope's Episode: {by_id:?}"
        );
    }
}

#[tokio::test]
async fn a_caller_cannot_read_another_tenant_or_scope_through_read_episode() {
    let w = world().await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(w.t1, &["support"])).await;
    let sql = "select id from gnomon.read_episode($1, $2)";
    for (tenant, id) in [
        (w.t2, w.t2_support),
        (w.t1, w.t2_support),
        (w.t1, w.t1_billing),
    ] {
        let ids = visible_ids(&tx, sql, &[(&tenant, Type::UUID), (&id, Type::UUID)]).await;
        assert!(
            ids.is_empty(),
            "read_episode({tenant}, {id}) returned {ids:?}"
        );
    }
    let own = visible_ids(
        &tx,
        sql,
        &[(&w.t1, Type::UUID), (&w.t1_support, Type::UUID)],
    )
    .await;
    assert_eq!(own, vec![w.t1_support]);
}

#[tokio::test]
async fn a_caller_cannot_record_an_episode_into_another_tenant_or_scope_through_record_episode() {
    let w = world().await;
    let attempts = [
        (w.t2, "support", "another Tenant"),
        (w.t1, "billing", "another Scope"),
    ];
    for (tenant, scope, what) in attempts {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(w.t1, &["support"])).await;
        let call = tx
            .query_typed(
                "select gnomon.record_episode($1, $2, 'forged', now(), null)",
                &[(&tenant, Type::UUID), (&scope, Type::TEXT)],
            )
            .await;
        assert_refused(call, &format!("record_episode into {what}"));
    }
}

// A Scope that is not known to be among the caller's.

/// A deployment's `gnomon.allowed_scopes()` that answers NULL.
const NO_SCOPE_LIST: &str = "
create or replace function gnomon.allowed_scopes() returns text[]
  language sql stable parallel safe security invoker set search_path = pg_catalog, pg_temp
  as $$ select null::text[] $$";

/// Deployments' `gnomon.writable_scopes()` that name no Scope as writable:
/// one answers NULL, the other a list holding a NULL.
const NO_WRITABLE_SCOPE: [&str; 2] = [
    "create or replace function gnomon.writable_scopes() returns text[]
       language sql stable parallel safe security invoker set search_path = pg_catalog, pg_temp
       as $$ select null::text[] $$",
    "create or replace function gnomon.writable_scopes() returns text[]
       language sql stable parallel safe security invoker set search_path = pg_catalog, pg_temp
       as $$ select array['support', null] $$",
];

/// A Scope the caller reads and that is not known to be writable is read-only.
#[tokio::test]
async fn a_scope_not_known_to_be_writable_is_refused_as_read_only() {
    let w = world().await;
    w.db.grant_erasure(USER).await;
    let mut client = w.db.login().await;
    let both = claims(w.t1, &["support", "billing"]);
    for replacement in NO_WRITABLE_SCOPE {
        w.db.operator()
            .await
            .batch_execute(replacement)
            .await
            .unwrap();
        for sql in [
            "select * from gnomon.erase_scope($1, 'billing')".to_owned(),
            format!("select * from gnomon.erase_episode($1, '{}')", w.t1_billing),
            "select * from gnomon.check_write_scope($1, 'billing')".to_owned(),
        ] {
            let tx = as_caller(&mut client, USER, &both).await;
            let err = tx
                .query_typed(&sql, &[(&w.t1, Type::UUID)])
                .await
                .expect_err(&format!("{replacement}: {sql} is refused"));
            assert_eq!(
                err.code(),
                Some(&SqlState::INSUFFICIENT_PRIVILEGE),
                "{replacement}: {sql}: {err:?}"
            );
            assert_eq!(
                err.as_db_error().unwrap().message(),
                "Scope billing is read-only for the caller",
                "{replacement}: {sql}"
            );
        }
    }
}

/// `= any` is neither true nor false for a key that matches none of a list
/// holding a `null`, and for any key when there is no list. Both are a no
/// (ADR-0024): every call that names a Scope, or an item in one, refuses it
/// as it refuses an absent one.
#[tokio::test]
async fn a_scope_not_known_to_be_among_the_callers_is_refused_as_an_absent_one_is() {
    let w = world().await;
    w.db.grant_erasure(USER).await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(w.t1, &["billing"])).await;
    let id = |sql: &'static str| {
        let tx = &tx;
        let t = w.t1;
        async move { tx.query_typed(sql, &[(&t, Type::UUID)]).await.unwrap()[0].get::<_, Uuid>(0) }
    };
    let node = id("select gnomon.create_node($1, 'billing', 'node')").await;
    let edge = id("select gnomon.create_edge($1, 'billing', 'edge', n, n)
                   from gnomon.create_node($1, 'billing', 'node') n")
    .await;
    tx.commit().await.unwrap();

    let hidden_scope = "Scope billing is not visible to the caller".to_owned();
    let calls = [
        (
            "select * from gnomon.erase_scope($1, 'billing')".to_owned(),
            hidden_scope.clone(),
        ),
        (
            format!("select * from gnomon.erase_episode($1, '{}')", w.t1_billing),
            format!("Episode {} is not visible to the caller", w.t1_billing),
        ),
        (
            format!("select * from gnomon.erase_node($1, '{node}')"),
            format!("Node {node} is not visible to the caller"),
        ),
        (
            format!("select * from gnomon.erase_edge($1, '{edge}')"),
            format!("Edge {edge} is not visible to the caller"),
        ),
        (
            "select * from gnomon.check_write_scope($1, 'billing')".to_owned(),
            hidden_scope.clone(),
        ),
        (
            "select * from gnomon.list_gaps($1, 'billing', null, null, null, 10)".to_owned(),
            hidden_scope.clone(),
        ),
        (
            format!(
                "select * from gnomon.list_episode_gaps($1, 'billing', '{}', 10)",
                w.t1_billing
            ),
            hidden_scope.clone(),
        ),
        (
            "select * from gnomon.read_gap_failures($1, 'billing')".to_owned(),
            hidden_scope,
        ),
    ];

    let claims_with_a_null = json!({ "role": "authenticated", "app_metadata": { "tenant_id": w.t1.to_string(), "scopes": ["support", null] } })
        .to_string();
    for (what, replacement) in [
        ("a null in the list", None),
        ("no list", Some(NO_SCOPE_LIST)),
    ] {
        if let Some(sql) = replacement {
            w.db.operator().await.batch_execute(sql).await.unwrap();
        }
        for (sql, refusal) in &calls {
            let tx = as_caller(&mut client, USER, &claims_with_a_null).await;
            let err = tx
                .query_typed(sql, &[(&w.t1, Type::UUID)])
                .await
                .expect_err(&format!("{what}: {sql} is refused"));
            assert_eq!(
                err.code().map(|c| c.code()),
                Some("9GW01"),
                "{what}: {sql}: {err:?}"
            );
            assert_eq!(
                err.as_db_error().unwrap().message(),
                refusal,
                "{what}: {sql}"
            );
        }
    }
}

/// A caller role may run the write check directly (#49): it passes for a
/// Scope the caller may write in its own Tenant, and refuses another Tenant
/// and a Scope the caller cannot see. It is a stable invoker function, so
/// it writes nothing.
#[tokio::test]
async fn a_caller_may_run_the_write_check_and_it_refuses_another_tenant_or_scope() {
    let w = world().await;
    let check = "select gnomon.check_write_scope($1, $2)";
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        tx.query_typed(check, &[(&w.t1, Type::UUID), (&"support", Type::TEXT)])
            .await
            .unwrap_or_else(|e| panic!("{role}: its own Scope: {e:?}"));
        drop(tx);
        let attempts = [
            (w.t2, "support", Some(SqlState::INSUFFICIENT_PRIVILEGE)),
            (w.t1, "billing", None),
        ];
        for (tenant, scope, code) in attempts {
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
            let err = tx
                .query_typed(check, &[(&tenant, Type::UUID), (&scope, Type::TEXT)])
                .await
                .expect_err("the check refuses");
            match code {
                Some(code) => assert_eq!(err.code(), Some(&code), "{role} {scope}"),
                None => assert_eq!(err.code().map(|c| c.code()), Some("9GW01"), "{role}"),
            }
        }
    }
}

#[tokio::test]
async fn a_caller_with_no_claims_or_malformed_claims_sees_nothing() {
    let w = world().await;
    let no_tenant = json!({ "app_metadata": { "scopes": ["support"] } }).to_string();
    let scopes_not_a_list =
        json!({ "app_metadata": { "tenant_id": w.t1.to_string(), "scopes": "support" } })
            .to_string();
    for c in ["", "{}", no_tenant.as_str(), scopes_not_a_list.as_str()] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, USER, c).await;
        let ids = visible_ids(&tx, "select id from gnomon.episode", &[]).await;
        assert!(ids.is_empty(), "claims {c:?} saw {ids:?}");
    }
}

#[tokio::test]
async fn the_login_role_itself_cannot_read_or_write_episodes() {
    let w = world().await;
    let client = w.db.login().await;
    assert_refused(
        client
            .query_typed("select id from gnomon.episode", &[])
            .await,
        "the login role reading",
    );
    assert_refused(
        client
            .query_typed(
                "select gnomon.record_episode($1, 'support', 'x', now(), null)",
                &[(&w.t1, Type::UUID)],
            )
            .await,
        "the login role calling record_episode",
    );
}

#[tokio::test]
async fn a_caller_cannot_redirect_the_store_functions_through_its_search_path() {
    let w = world().await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(w.t1, &["support"])).await;
    // Shadow the table and the helper functions in the caller's own temporary
    // schema, and put that schema first.
    tx.batch_execute(
        "create temporary table episode (tenant_id uuid, scope text, id uuid, content text,
           reference_time timestamptz, authority integer, recorded_at timestamptz);
         set local search_path = pg_temp, public;",
    )
    .await
    .unwrap();
    tx.query_typed(
        "insert into pg_temp.episode values ($1, 'support', $2, 'shadow', now(), null, now())",
        &[(&w.t1, Type::UUID), (&w.t1_billing, Type::UUID)],
    )
    .await
    .unwrap();

    let read = tx
        .query_typed(
            "select content from gnomon.read_episode($1, $2)",
            &[(&w.t1, Type::UUID), (&w.t1_billing, Type::UUID)],
        )
        .await
        .unwrap();
    assert!(
        read.is_empty(),
        "read_episode read the caller's shadow table"
    );

    let id: Uuid = tx
        .query_typed(
            "select gnomon.record_episode($1, 'support', 'real', now(), null)",
            &[(&w.t1, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    let real = visible_ids(
        &tx,
        "select id from gnomon.episode where id = $1",
        &[(&id, Type::UUID)],
    )
    .await;
    assert_eq!(
        real,
        vec![id],
        "record_episode wrote somewhere other than gnomon.episode"
    );
}
