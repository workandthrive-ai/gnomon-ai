//! Kind registration, a definer function (ADR-0009). The migrations grant it
//! to no one, so the deployment decides who may register Kinds.

use crate::helpers::{
    ERASE_EPISODE, USER, WORKER, as_caller, assert_refused, claims, kind_rows, world, write_node,
};
use serde_json::json;
use tokio_postgres::Transaction;
use tokio_postgres::types::Type;
use uuid::Uuid;

const REGISTER_PERSON: &str = "select gnomon.register_kind($1, 'person', 'node', null, '{\"properties\": {\"role\": {\"type\": \"string\"}}}', '{}', null, null)";

#[tokio::test]
async fn a_caller_role_without_the_grant_cannot_register_a_kind() {
    let w = world().await;
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        let call = tx
            .query_typed(REGISTER_PERSON, &[(&w.t1, Type::UUID)])
            .await;
        assert_refused(
            call,
            &format!("{role} registering a Kind without the grant"),
        );
    }
    let client = w.db.login().await;
    assert_refused(
        client
            .query_typed(REGISTER_PERSON, &[(&w.t1, Type::UUID)])
            .await,
        "the login role registering a Kind",
    );
    assert_eq!(
        kind_rows(&w.db, w.t1).await,
        0,
        "a refused call wrote a Kind"
    );
}

#[tokio::test]
async fn a_caller_with_the_grant_cannot_register_a_kind_in_another_tenant_or_with_no_tenant() {
    let w = world().await;
    w.db.grant_kind_registration(USER).await;
    let no_tenant = json!({ "app_metadata": { "scopes": ["support"] } }).to_string();
    let attempts = [
        (claims(w.t1, &["support"]), Some(w.t2), "another Tenant"),
        (claims(w.t1, &["support"]), None, "a null Tenant"),
        (no_tenant, Some(w.t2), "claims with no Tenant"),
        (String::new(), Some(w.t2), "no claims"),
    ];
    for (c, tenant, what) in attempts {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, USER, &c).await;
        let call = tx
            .query_typed(REGISTER_PERSON, &[(&tenant, Type::UUID)])
            .await;
        assert_refused(call, &format!("registering a Kind into {what}"));
    }
    assert_eq!(kind_rows(&w.db, w.t2).await, 0);

    // A child of a Kind the other Tenant has is refused the same way, by the
    // Tenant check before the parent is looked up, never as a parent the
    // caller cannot see.
    {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(w.t2, &["support"])).await;
        tx.query_typed(REGISTER_PERSON, &[(&w.t2, Type::UUID)])
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(w.t1, &["support"])).await;
    assert_refused(
        tx.query_typed(
            "select gnomon.register_kind($1, 'employee', 'node', 'person', '{}', '{}', null, null)",
            &[(&w.t2, Type::UUID)],
        )
        .await,
        "registering a child of another Tenant's Kind into that Tenant",
    );
    drop(tx);
    assert_eq!(
        kind_rows(&w.db, w.t2).await,
        2,
        "only its own Kind and rule"
    );

    // The grant does let the caller register in its own Tenant.
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(w.t1, &["support"])).await;
    tx.query_typed(REGISTER_PERSON, &[(&w.t1, Type::UUID)])
        .await
        .expect("registering in its own Tenant");
    tx.commit().await.unwrap();
    assert_eq!(kind_rows(&w.db, w.t1).await, 2, "one Kind and its one rule");
}

#[tokio::test]
async fn a_caller_cannot_read_another_tenants_kinds() {
    let w = world().await;
    w.db.grant_kind_registration(USER).await;
    {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(w.t2, &["support"])).await;
        tx.query_typed(REGISTER_PERSON, &[(&w.t2, Type::UUID)])
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        for sql in [
            "select count(*) from gnomon.kind",
            "select count(*) from gnomon.kind_rule",
        ] {
            let n: i64 = tx.query_typed(sql, &[]).await.unwrap()[0].get(0);
            assert_eq!(n, 0, "{role}: {sql}");
        }
        let read = tx
            .query_typed(
                "select name from gnomon.read_kind($1, 'person')",
                &[(&w.t2, Type::UUID)],
            )
            .await
            .unwrap();
        assert!(
            read.is_empty(),
            "{role} read Tenant two's Kind through read_kind"
        );
        // Not even the root and reserved Kinds every Ontology has.
        for kind in ["node", "edge", "same_as", "different_from"] {
            let read = tx
                .query_typed(
                    "select name from gnomon.read_kind($1, $2)",
                    &[(&w.t2, Type::UUID), (&kind, Type::TEXT)],
                )
                .await
                .unwrap();
            assert!(
                read.is_empty(),
                "{role} read Tenant two's {kind} through read_kind"
            );
        }
    }
}

#[tokio::test]
async fn a_caller_cannot_redirect_kind_registration_through_its_search_path() {
    let w = world().await;
    w.db.grant_kind_registration(USER).await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(w.t1, &["support"])).await;
    // Shadow the Kind tables and the root Kinds in the caller's temporary
    // schema, and put that schema first.
    tx.batch_execute(
        "create temporary table kind (like gnomon.kind);
         create temporary table kind_rule (tenant_id uuid, kind text, property text, rule text);
         create function pg_temp.root_kinds() returns table (name text, kind_of text, search text[],
           source_kinds text[], target_kinds text[])
           language sql as $$ values ('person', 'node', '{}'::text[], null::text[], null::text[]) $$;
         set local search_path = pg_temp, public;",
    )
    .await
    .unwrap();
    tx.query_typed(REGISTER_PERSON, &[(&w.t1, Type::UUID)])
        .await
        .expect("registration ignores the caller's search path");
    let shadow: i64 = tx
        .query_typed("select count(*) from pg_temp.kind", &[])
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(shadow, 0, "registration wrote the caller's shadow table");
    let real = tx
        .query_typed(
            "select name from gnomon.read_kind($1, 'person')",
            &[(&w.t1, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(
        real.len(),
        1,
        "registration wrote somewhere other than gnomon.kind"
    );
}

/// The roles the type-shadowing test's domain check ran as, in order.
async fn recorded_roles(tx: &Transaction<'_>) -> String {
    let r: Option<String> = tx
        .query_typed(
            "select pg_catalog.current_setting('gnomon_test.roles', true)",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    r.unwrap_or_default()
}

/// Built-in types a function body names without a schema. The temporary
/// schema holds a domain of each name in the type-shadowing test.
const SHADOWED_TYPES: &[&str] = &[
    "text",
    "jsonb",
    "uuid",
    "timestamptz",
    "int4",
    "int8",
    "bool",
    "float8",
    "varbit",
    "tsvector",
    "xid8",
    "name",
    "regclass",
    "oid",
];

#[tokio::test]
async fn temporary_types_named_like_built_in_types_run_nothing_of_the_callers_as_a_definer_role() {
    // With `search_path = ''`, Postgres still searches the temporary schema
    // first for tables and types. A caller creates a domain named like each
    // built-in type, whose check records the role it runs as, then calls
    // every group of definer functions: Kind registration, the merge-rule
    // setter, a write that fires the search index trigger, an Erasure, which
    // runs as `gnomon_eraser` (#83), and the write functions, which run as
    // `gnomon_writer` (#81). A function that resolved one of those names to
    // the caller's domain would run the caller's check as one of those roles.
    let w = world().await;
    w.db.grant_kind_registration(USER).await;
    w.db.grant_erasure(USER).await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(w.t1, &["support", "billing"])).await;
    let mut setup = String::from(
        "create function pg_temp.record_role() returns pg_catalog.bool
           language plpgsql set search_path = pg_catalog
           as $$ begin
             perform set_config('gnomon_test.roles',
               coalesce(current_setting('gnomon_test.roles', true), '') || ' ' || current_user,
               false);
             return true;
           end $$;",
    );
    for t in SHADOWED_TYPES {
        setup.push_str(&format!(
            "create domain pg_temp.{t} as pg_catalog.{t} check (pg_temp.record_role());"
        ));
    }
    tx.batch_execute(&setup).await.unwrap();
    // The caller's own statements resolve the names to its domains, so the
    // check runs, as the caller.
    tx.batch_execute("select 'armed'::text").await.unwrap();
    assert!(
        recorded_roles(&tx).await.contains(USER),
        "the domains did not shadow the built-in types: {:?}",
        recorded_roles(&tx).await
    );

    tx.query_typed(REGISTER_PERSON, &[(&w.t1, Type::UUID)])
        .await
        .expect("Kind registration");
    tx.query_typed(
        "select gnomon.set_merge_rule($1, 'person', 'ranked')",
        &[(&w.t1, Type::UUID)],
    )
    .await
    .expect("the merge-rule setter");
    let node: Uuid = tx
        .query_typed(
            "select gnomon.create_node($1, 'support', 'person')",
            &[(&w.t1, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    write_node(
        &tx,
        w.t1,
        node,
        Some(w.t1_support),
        json!({ "name": "Ada Lovelace", "role": "engineer" }),
    )
    .await
    .expect("a write that fires the search index trigger");
    let indexed: i64 = tx
        .query_typed(
            "select count(*) from gnomon.search_token where tenant_id = $1",
            &[(&w.t1, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert!(indexed > 0, "the write wrote no token rows");
    tx.query_typed(
        "select gnomon.record_episode($1, 'support', 'another Episode', now(), 1)",
        &[(&w.t1, Type::UUID)],
    )
    .await
    .expect("recording an Episode");
    tx.query_typed(
        "select gnomon.write_summary($1, 'support', $2, 'Ada, an engineer.', now(), $3,
           null, null, 0, 0)",
        &[
            (&w.t1, Type::UUID),
            (&node, Type::UUID),
            (&vec![w.t1_support], Type::UUID_ARRAY),
        ],
    )
    .await
    .expect("a Summary");
    tx.query_typed(
        ERASE_EPISODE,
        &[(&w.t1, Type::UUID), (&w.t1_billing, Type::UUID)],
    )
    .await
    .expect("an Erasure");

    let ran_as = recorded_roles(&tx).await;
    for definer in ["gnomon_definer", "gnomon_writer", "gnomon_eraser"] {
        let times = ran_as.split_whitespace().filter(|r| *r == definer).count();
        assert_eq!(
            times, 0,
            "the caller's domain check ran {times} times as {definer}"
        );
    }
}

#[tokio::test]
async fn a_caller_calling_register_kind_directly_cannot_give_a_node_kind_endpoints() {
    let w = world().await;
    w.db.grant_kind_registration(USER).await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(w.t1, &["support"])).await;
    let err = tx
        .query_typed(
            "select gnomon.register_kind($1, 'person', 'node', null, '{}', '{}', array['node'], null)",
            &[(&w.t1, Type::UUID)],
        )
        .await
        .expect_err("a Node Kind with endpoints was registered");
    assert_eq!(err.code().map(|c| c.code()), Some(gnomon::INVALID_KIND));
    assert!(
        err.as_db_error()
            .unwrap()
            .message()
            .contains("only an Edge Kind names the Node Kinds"),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_caller_calling_register_kind_directly_cannot_name_a_kind_of_neither_node_nor_edge() {
    // The Store's `KindOf` names only these two, so only a direct call can
    // name another.
    let w = world().await;
    w.db.grant_kind_registration(USER).await;
    let mut client = w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(w.t1, &["support"])).await;
    let err = tx
        .query_typed(
            "select gnomon.register_kind($1, 'person', 'vertex', null, '{}', '{}', null, null)",
            &[(&w.t1, Type::UUID)],
        )
        .await
        .expect_err("a Kind of vertex was registered");
    assert_eq!(err.code().map(|c| c.code()), Some(gnomon::INVALID_KIND));
    assert_eq!(
        err.as_db_error().unwrap().message(),
        "a Kind is of node or of edge, not 'vertex'"
    );
}
