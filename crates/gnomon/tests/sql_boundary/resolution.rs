//! Resolution (ADR-0009, ADR-0010, `0004_search.sql`). The search index trigger
//! writes the name rows, and callers update only a name row's bits in their
//! own Scopes, which a trigger derives from the stored full vector whatever
//! the caller supplies.

use crate::helpers::{
    USER, WORKER, World, as_caller, assert_refused_write, claims, searchable_world, sql_vector,
    world,
};
use crate::support;
use crate::support::TestDb;
use gnomon::{EpisodeId, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// The name table of Resolution, and the full vectors its rows use.
const NAME_TABLES: &[&str] = &["node_name", "embedding"];

/// `searchable_world()` with the embedding of every Node's name stored, as
/// each Scope's worker, and a Node named "plain" in Tenant 1's `support`
/// whose name has none.
async fn named_world() -> World {
    let w = searchable_world().await;
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let mut rng = support::vectors::Rng::new(19);
    let admin = w.db.admin().await;
    for row in admin
        .query_typed(
            "select tenant_id, scope, text_hash from gnomon.node_name",
            &[],
        )
        .await
        .unwrap()
    {
        let (tenant, scope, hash): (Uuid, String, String) = (row.get(0), row.get(1), row.get(2));
        let scope = Scope::new(scope);
        store
            .as_worker(TenantId(tenant), scope.clone(), None)
            .store_embedding(TenantId(tenant), &scope, &hash, &rng.unit())
            .await
            .unwrap();
    }
    store
        .as_worker(TenantId(w.t1), Scope::new("support"), None)
        .create_node(
            &gnomon::NewNode {
                tenant: Some(TenantId(w.t1)),
                scope: Scope::new("support"),
                kind: gnomon::ROOT_NODE_KIND.into(),
            },
            &gnomon::Patch::new(
                EpisodeId(w.t1_support),
                gnomon::ValidTime::UNKNOWN,
                support::erasure::values(json!({ "name": "plain" })),
            ),
        )
        .await
        .unwrap();
    w
}

async fn name_rows(db: &TestDb) -> Vec<String> {
    let tables: Vec<String> = NAME_TABLES.iter().map(|t| t.to_string()).collect();
    support::erasure::rows_of(&db.admin().await, &tables).await
}

#[tokio::test]
async fn a_caller_reads_only_its_own_tenants_and_scopes_name_rows_and_resolves_only_them() {
    let w = named_world().await;
    let query = sql_vector();
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        let seen: Vec<(Uuid, String)> = tx
            .query_typed(
                "select distinct tenant_id, scope from gnomon.node_name",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        assert_eq!(seen, vec![(w.t1, "support".to_owned())], "{role}");
        // Both halves find only the caller's own Scope, and nothing when the
        // call names the other Tenant.
        for (tenant, expected) in [(w.t1, vec!["support".to_owned()]), (w.t2, vec![])] {
            let scopes: Vec<String> = tx
                .query_typed(
                    &format!(
                        "select distinct scope from gnomon.resolve($1, 'zebra billing support',
                                                                   {query}, null, 400)"
                    ),
                    &[(&tenant, Type::UUID)],
                )
                .await
                .unwrap()
                .iter()
                .map(|r| r.get(0))
                .collect();
            assert_eq!(scopes, expected, "{role} resolved in {tenant}");
        }
    }
}

#[tokio::test]
async fn a_caller_cannot_write_the_name_rows_directly_with_another_scopes_data_or_forge_them() {
    let w = named_world().await;
    let before = name_rows(&w.db).await;
    let admin = w.db.admin().await;
    let id_of = |scope: &'static str, tenant: Uuid| {
        let admin = &admin;
        async move {
            let r = admin
                .query_typed(
                    "select version_id, node_id, text_hash from gnomon.node_name
                     where tenant_id = $1 and scope = $2 and name like 'zebra%'",
                    &[(&tenant, Type::UUID), (&scope, Type::TEXT)],
                )
                .await
                .unwrap();
            (
                r[0].get::<_, Uuid>(0),
                r[0].get::<_, Uuid>(1),
                r[0].get::<_, String>(2),
            )
        }
    };
    let (t1, t2) = (w.t1, w.t2);
    let (own_version, own_node, _) = id_of("support", t1).await;
    let (_, billing_node, billing_hash) = id_of("billing", t1).await;
    let (_, _, other_tenant_hash) = id_of("support", t2).await;
    let v = sql_vector();
    let row = |scope: &str, tenant: Uuid| {
        format!(
            "insert into gnomon.node_name (tenant_id, scope, version_id, node_id, text_hash, name,
                                           alias, valid_from, valid_to, recorded_to)
             values ('{tenant}', '{scope}', '{own_version}', '{own_node}', repeat('ab', 32),
                     'forged', true, '-infinity', 'infinity', 'infinity')"
        )
    };
    let attempts = [
        // A forged Alias of the caller's own Version, in its own Scope,
        // another Scope and another Tenant: callers hold no INSERT.
        row("support", t1),
        row("billing", t1),
        row("support", t2),
        // Billing's name in the caller's own Scope.
        format!(
            "insert into gnomon.node_name (tenant_id, scope, version_id, node_id, text_hash, name,
                                           alias, valid_from, valid_to, recorded_to)
             values ('{t1}', 'support', '{own_version}', '{billing_node}', '{billing_hash}',
                     'zebra billing', false, '-infinity', 'infinity', 'infinity')"
        ),
        // What only the Store derives, and what only Erasure deletes.
        "update gnomon.node_name set name = 'forged'".to_owned(),
        "update gnomon.node_name set alias = not alias".to_owned(),
        format!("update gnomon.node_name set text_hash = '{billing_hash}'"),
        "update gnomon.node_name set scope = 'billing'".to_owned(),
        format!("update gnomon.node_name set tenant_id = '{t2}'"),
        format!("update gnomon.node_name set node_id = '{billing_node}'"),
        "update gnomon.node_name set recorded_to = 'infinity'".to_owned(),
        "update gnomon.node_name set valid_from = '2001-01-01'".to_owned(),
        "delete from gnomon.node_name".to_owned(),
        "truncate gnomon.node_name".to_owned(),
        // Bits for a name whose text has no stored full vector.
        "update gnomon.node_name set q = null where name = 'plain'".to_owned(),
        // The Store's function, for a name of another Scope or Tenant, and
        // for one the caller's own Scope does not have.
        format!("select gnomon.store_embedding('{t1}', 'billing', '{billing_hash}', {v})"),
        format!("select gnomon.store_embedding('{t2}', 'support', '{other_tenant_hash}', {v})"),
        format!("select gnomon.store_embedding('{t1}', 'support', '{billing_hash}', {v})"),
        // The functions that derive the name rows, called directly.
        format!("select gnomon.index_node_names('{t1}', array['{own_version}'::uuid])"),
        format!("select * from gnomon.node_names('{t1}', array['{own_version}'::uuid])"),
    ];
    for role in [USER, WORKER] {
        for sql in &attempts {
            // As the caller's own statement, and from a trigger of the
            // caller's own on a temporary table, which every role may create.
            let through_a_trigger = format!(
                "create temp table pulled (i int);
                 create function pg_temp.pull() returns trigger language plpgsql as $f$
                 begin
                   execute $q${sql}$q$;
                   return null;
                 end $f$;
                 create trigger pull after insert on pulled
                   for each statement execute function pg_temp.pull();
                 insert into pulled values (1);"
            );
            for attempt in [sql.clone(), through_a_trigger] {
                let mut client = w.db.login().await;
                let tx = as_caller(&mut client, role, &claims(t1, &["support"])).await;
                assert_refused_write(
                    tx.batch_execute(&attempt).await,
                    &format!("{role}: {attempt}"),
                );
            }
        }
    }
    assert_eq!(name_rows(&w.db).await, before);
}

#[tokio::test]
async fn callers_hold_only_select_on_the_name_table_and_the_writer_a_bits_update_and_the_definer_no_more_than_it_needs()
 {
    let w = world().await;
    let admin = w.db.admin().await;
    for role in [
        USER,
        WORKER,
        support::LOGIN_ROLE,
        "gnomon_writer",
        "gnomon_definer",
        "gnomon_eraser",
    ] {
        let privileges: Vec<String> = admin
            .query_typed(
                "select p from unnest(array['SELECT', 'INSERT', 'UPDATE', 'DELETE',
                                          'TRUNCATE', 'REFERENCES', 'TRIGGER', 'MAINTAIN']) p
                 where has_table_privilege($1, 'gnomon.node_name'::regclass, p)
                 union all
                 select 'UPDATE (' || a.attname || ')'
                 from pg_attribute a
                 where a.attrelid = 'gnomon.node_name'::regclass and a.attnum > 0
                   and not a.attisdropped
                   and has_column_privilege($1, a.attrelid, a.attnum, 'UPDATE')",
                &[(&role, Type::TEXT)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        let expected: Vec<&str> = match role {
            r if r == support::LOGIN_ROLE => vec![],
            "gnomon_definer" => vec!["SELECT", "INSERT", "DELETE"],
            "gnomon_eraser" => vec!["SELECT", "DELETE"],
            "gnomon_writer" => vec!["SELECT", "UPDATE (q)"],
            _ => vec!["SELECT"],
        };
        assert_eq!(privileges, expected, "{role} on gnomon.node_name");
    }
    // Callers reach Resolution through its functions, and no caller runs
    // the functions that derive the name rows or their bits.
    for (function, callers_may) in [
        (
            "gnomon.resolve(uuid, text, real[], timestamptz, integer)",
            true,
        ),
        (
            "gnomon.resolve_full_text(uuid, text, timestamptz, integer)",
            true,
        ),
        (
            "gnomon.resolve_vector(uuid, real[], timestamptz, integer)",
            true,
        ),
        ("gnomon.store_embedding(uuid, text, text, real[])", true),
        ("gnomon.node_names(uuid, uuid[])", false),
        ("gnomon.index_node_names(uuid, uuid[])", false),
        ("gnomon.derive_bits()", false),
    ] {
        for role in [USER, WORKER] {
            let may: bool = admin
                .query_typed(
                    "select has_function_privilege($1, $2, 'EXECUTE')",
                    &[(&role, Type::TEXT), (&function, Type::TEXT)],
                )
                .await
                .unwrap()[0]
                .get(0);
            assert_eq!(may, callers_may, "{role} may execute {function}");
        }
    }
    // The caller roles' only policy is a read of their Tenant and Scopes,
    // which the writer shares, and the writer updates only rows of a Scope
    // it may write. The eraser reads and deletes in every Scope of the
    // Tenant.
    let policies: Vec<(String, Vec<String>, String)> = admin
        .query_typed(
            "select policyname::text, array(select r::text from unnest(roles) r order by 1), cmd::text
             from pg_policies
             where schemaname = 'gnomon' and tablename = 'node_name' order by 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect();
    assert_eq!(
        policies,
        vec![
            (
                "node_name_definer".to_owned(),
                vec!["gnomon_definer".to_owned()],
                "ALL".to_owned()
            ),
            (
                "node_name_eraser".to_owned(),
                vec!["gnomon_eraser".to_owned()],
                "ALL".to_owned()
            ),
            (
                "node_name_tenant_scope".to_owned(),
                vec![
                    "authenticated".to_owned(),
                    "gnomon_worker".to_owned(),
                    "gnomon_writer".to_owned()
                ],
                "SELECT".to_owned()
            ),
            (
                "node_name_writer_update".to_owned(),
                vec!["gnomon_writer".to_owned()],
                "UPDATE".to_owned()
            ),
        ]
    );
}
