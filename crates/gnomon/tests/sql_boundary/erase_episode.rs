//! Erase Episode (ADR-0003, ADR-0009). The one definer function that deletes
//! and rewrites committed history: granted to no caller role by the
//! migrations, refused across Tenants and Scopes, and the guard triggers stand
//! aside for it alone, because only the NOLOGIN definer role passes them.

use crate::helpers::{
    ERASE_EPISODE, Nodes, USER, WORKER, as_caller, assert_refused, claims, nodes, row_count,
    version_rows, world, write_node,
};
use crate::support;
use gnomon::{NewEpisode, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

#[tokio::test]
async fn the_migrations_grant_erasure_to_no_role_but_its_owner() {
    let w = world().await;
    let client = w.db.admin().await;
    for erasure in support::ERASURES {
        let rows = client
            .query_typed(
                &format!(
                    "select coalesce(nullif(a.grantee, 0)::regrole::text, 'public'),
                            p.proowner::regrole::text, p.prosecdef
                     from pg_proc p left join lateral aclexplode(p.proacl) a on true
                     where p.oid = '{erasure}'::regprocedure"
                ),
                &[],
            )
            .await
            .unwrap();
        let owner: String = rows[0].get(1);
        assert_eq!(owner, "gnomon_eraser", "{erasure}");
        assert!(
            rows[0].get::<_, bool>(2),
            "{erasure} is not SECURITY DEFINER"
        );
        let grantees: Vec<String> = rows
            .iter()
            .filter_map(|r| r.get::<_, Option<String>>(0))
            .filter(|g| g != "gnomon_eraser")
            .collect();
        assert!(grantees.is_empty(), "{erasure} is granted to {grantees:?}");
    }
}

#[tokio::test]
async fn a_caller_role_without_the_grant_cannot_erase() {
    let n = nodes().await;
    let before = row_count(&n.w.db).await;
    for role in [USER, WORKER] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(n.w.t1, &["support"])).await;
        let r = tx
            .query_typed(
                ERASE_EPISODE,
                &[(&n.w.t1, Type::UUID), (&n.w.t1_support, Type::UUID)],
            )
            .await;
        assert_refused(r, &format!("{role} erasing without the grant"));
    }
    assert_eq!(row_count(&n.w.db).await, before, "nothing was erased");
}

#[tokio::test]
async fn a_caller_with_the_grant_cannot_erase_in_another_tenant_or_a_scope_it_cannot_see() {
    let n = nodes().await;
    n.w.db.grant_erasure(WORKER).await;
    let before = row_count(&n.w.db).await;
    let cases = [
        // The call names another Tenant.
        (
            n.w.t2,
            n.w.t2_support,
            &["support"][..],
            "another Tenant",
            true,
        ),
        // The call names the caller's Tenant and another Tenant's Episode.
        (
            n.w.t1,
            n.w.t2_support,
            &["support"][..],
            "another Tenant's Episode",
            false,
        ),
        // The Episode is the caller's Tenant's, in a Scope it cannot see.
        (
            n.w.t1,
            n.w.t1_billing,
            &["support"][..],
            "a Scope the caller cannot see",
            false,
        ),
        // The call names the nil Tenant.
        (
            Uuid::nil(),
            n.w.t1_support,
            &["support"][..],
            "the nil Tenant",
            true,
        ),
    ];
    for (tenant, episode, scopes, what, privilege) in cases {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(n.w.t1, scopes)).await;
        let r = tx
            .query_typed(
                ERASE_EPISODE,
                &[(&tenant, Type::UUID), (&episode, Type::UUID)],
            )
            .await;
        if privilege {
            assert_refused(r, what);
        } else {
            match r {
                Err(e) => assert_eq!(e.code().map(|c| c.code()), Some("9GW01"), "{what}: {e:?}"),
                Ok(v) => panic!("erasing {what} was allowed: {v:?}"),
            }
        }
    }
    // Claims that bind another Tenant cannot erase in the caller's Tenant either.
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(n.w.t2, &["support"])).await;
    let r = tx
        .query_typed(
            ERASE_EPISODE,
            &[(&n.w.t1, Type::UUID), (&n.w.t1_support, Type::UUID)],
        )
        .await;
    assert_refused(r, "claims of another Tenant");
    assert_eq!(row_count(&n.w.db).await, before, "nothing was erased");
}

/// The Nodes fixture with a second Episode of Tenant one that names Node
/// `n1` too, so that erasing the first rewrites `n1`'s history rather than
/// deleting it.
async fn erasable(n: &Nodes) -> Uuid {
    let store = Store::connect(&n.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let caller = store.as_worker(TenantId(n.w.t1), Scope::new("support"), None);
    let f = caller
        .record_episode(&NewEpisode {
            tenant: Some(TenantId(n.w.t1)),
            scope: Scope::new("support"),
            content: "another source".into(),
            reference_time: "2024-02-01T00:00:00Z".parse().unwrap(),
            authority: None,
        })
        .await
        .unwrap();
    caller
        .write_node(
            TenantId(n.w.t1),
            gnomon::NodeId(n.n1),
            &gnomon::Patch::new(
                f,
                gnomon::ValidTime::UNKNOWN,
                match json!({ "aliases": ["kept"] }) {
                    serde_json::Value::Object(m) => m,
                    _ => unreachable!(),
                },
            ),
        )
        .await
        .unwrap();
    n.w.db.grant_erasure(WORKER).await;
    f.0
}

#[tokio::test]
async fn a_caller_cannot_forge_the_erasure_bypass_or_delete_what_an_erasure_rewrote() {
    let n = nodes().await;
    erasable(&n).await;
    let t1 = n.w.t1;

    // The bypass is the eraser role itself, which no caller can become, nor
    // the other definer roles. No setting a caller can change turns it on,
    // and no caller may even ask whether it is on.
    for role in [USER, WORKER] {
        for definer in ["gnomon_eraser", "gnomon_definer", "gnomon_writer"] {
            let mut client = n.w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
            let r = tx.batch_execute(&format!("set local role {definer}")).await;
            assert_refused(r.map(|_| ()), &format!("{role} becoming {definer}"));
        }
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        tx.batch_execute("select set_config('gnomon.running_as_eraser', 'on', true)")
            .await
            .unwrap();
        let r = tx
            .query_typed("select gnomon.running_as_eraser()", &[])
            .await;
        assert_refused(r, &format!("{role} asking whether the bypass is on"));
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
        tx.batch_execute("select set_config('gnomon.running_as_eraser', 'on', true)")
            .await
            .unwrap();
        let r = tx
            .execute_typed(
                "delete from gnomon.version where id = $1",
                &[(&n.closed, Type::UUID)],
            )
            .await;
        assert_refused(r, &format!("{role} deleting a committed Version"));
    }

    // Erasure's parts are not callable on their own.
    for (sql, what) in [
        (
            "select gnomon.replay_versions($1, 'support', $2, false, '-infinity')",
            "the replay",
        ),
        (
            "select gnomon.erase_episode_rows($1, $2)",
            "the Episode's deletes",
        ),
        (
            "select gnomon.erase_version_text($1, array[$2])",
            "the text deletes",
        ),
    ] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
        let r = tx
            .query_typed(sql, &[(&t1, Type::UUID), (&n.n1, Type::UUID)])
            .await;
        assert_refused(r, &format!("calling {what}"));
    }
    // No caller may run the shared merge, with a replay, another Recorded time
    // or none.
    for (at, replay, what) in [
        ("now()", true, "a replay"),
        (
            "now() - interval '1 day'",
            false,
            "an earlier Recorded time",
        ),
    ] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
        let r = tx
            .query_typed(
                &format!(
                    "select gnomon.merge_versions($1, 'support', $2, false, '-infinity', \
                     'infinity', {at}, $3)"
                ),
                &[
                    (&t1, Type::UUID),
                    (&n.n1, Type::UUID),
                    (&replay, Type::BOOL),
                ],
            )
            .await;
        assert_refused(r, &format!("merging {what}"));
    }

    // Nor to reach another Tenant's Node.
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
    let r = tx
        .query_typed(
            "select gnomon.merge_versions($1, 'support', $2, false, '-infinity', 'infinity', \
             transaction_timestamp(), false)",
            &[(&n.w.t2, Type::UUID), (&n.n2, Type::UUID)],
        )
        .await;
    assert_refused(r, "merging another Tenant's Node directly");

    // After an Erasure in the same transaction, what it rewrote is still
    // committed history to the caller: the replay marks it written by no
    // transaction.
    let before = version_rows(&n.w.db, n.n1).await;
    for (sql, what) in [
        (
            "delete from gnomon.version where id = $1",
            "delete a rewritten Version",
        ),
        (
            "delete from gnomon.citation where version_id = $1",
            "delete a rewritten Version's Citations",
        ),
        (
            "update gnomon.version set recorded_to = transaction_timestamp() - interval '1 day'
             where id = $1",
            "rewrite a rewritten Version's Recorded time",
        ),
    ] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
        tx.query_typed(
            ERASE_EPISODE,
            &[(&t1, Type::UUID), (&n.w.t1_support, Type::UUID)],
        )
        .await
        .unwrap();
        let rewritten = tx
            .query_typed(
                "select id from gnomon.version where node_id = $1 and written_in = '0' limit 1",
                &[(&n.n1, Type::UUID)],
            )
            .await
            .unwrap();
        assert_eq!(
            rewritten.len(),
            1,
            "the Erasure replayed the other Episode's write"
        );
        let id: Uuid = rewritten[0].get(0);
        let r = tx.execute_typed(sql, &[(&id, Type::UUID)]).await;
        assert_refused(r, what);
    }
    assert_eq!(
        version_rows(&n.w.db, n.n1).await,
        before,
        "nothing was committed"
    );

    // A caller has no DELETE on what only Erasure deletes.
    for table in [
        "episode",
        "contribution",
        "statement",
        "bound_statement",
        "node",
        "edge",
    ] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
        let r = tx
            .execute_typed(&format!("delete from gnomon.{table}"), &[])
            .await;
        assert_refused(r, &format!("deleting from gnomon.{table}"));
    }
}

#[tokio::test]
async fn an_erasure_refuses_a_transaction_that_already_wrote_what_the_episode_touched() {
    let n = nodes().await;
    let f = erasable(&n).await;
    let t1 = n.w.t1;
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, WORKER, &claims(t1, &["support"])).await;
    write_node(
        &tx,
        t1,
        n.n1,
        Some(f),
        json!({ "name": "same transaction" }),
    )
    .await
    .unwrap();
    let r = tx
        .query_typed(
            ERASE_EPISODE,
            &[(&t1, Type::UUID), (&n.w.t1_support, Type::UUID)],
        )
        .await;
    match r {
        Err(e) => assert_eq!(e.code().map(|c| c.code()), Some("9GW01"), "{e:?}"),
        Ok(v) => panic!("an Erasure after a write in its own transaction was allowed: {v:?}"),
    }
}

/// The refusal of an update of an Episode, whoever makes it.
fn assert_immutable_episode(result: Result<u64, tokio_postgres::Error>, what: &str) {
    match result {
        Err(e) => {
            assert_eq!(
                e.code(),
                Some(&SqlState::INSUFFICIENT_PRIVILEGE),
                "{what}: {e:?}"
            );
            assert_eq!(
                e.as_db_error().map(|d| d.message()),
                Some("an Episode is immutable: it never changes"),
                "{what}: {e:?}"
            );
        }
        Ok(rows) => panic!("{what} updated {rows} rows"),
    }
}

#[tokio::test]
async fn no_role_updates_an_episode_not_even_the_eraser_that_may_lock_it() {
    // An Episode never changes (ADR-0003). The eraser holds UPDATE of its
    // content only so that an Erasure can lock the row, and the migrating
    // role owns the table, so neither grants nor policies stop them
    // (ADR-0009).
    let w = world().await;
    let rewrite = "update gnomon.episode set content = 'rewritten' where id = $1";

    let mut client = w.db.admin().await;
    let tx = as_caller(&mut client, "gnomon_eraser", &claims(w.t1, &["support"])).await;
    // The eraser's policy allows the row: the role locks it.
    let locked = tx
        .query_typed(
            "select id from gnomon.episode where id = $1 for update",
            &[(&w.t1_support, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(locked.len(), 1);
    assert_immutable_episode(
        tx.execute_typed(rewrite, &[(&w.t1_support, Type::UUID)])
            .await,
        "the eraser",
    );

    // The refusal aborts the eraser's transaction, which releases its lock
    // on the row, so the migrating role's update does not wait for it.
    let owner = w.db.operator().await;
    assert_immutable_episode(
        owner
            .execute_typed(rewrite, &[(&w.t1_support, Type::UUID)])
            .await,
        "the migrating role",
    );
    // Every column, the ones no role holds UPDATE of included.
    assert_immutable_episode(
        owner
            .execute_typed(
                "update gnomon.episode set authority = 99 where id = $1",
                &[(&w.t1_support, Type::UUID)],
            )
            .await,
        "the migrating role, of the authority",
    );
}
