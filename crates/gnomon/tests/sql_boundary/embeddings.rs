//! Embeddings and the full vectors (ADR-0010): what each role may read and
//! write, and vector Search with pgvector in a schema of its own.

use crate::helpers::{
    SEARCH_TEXT_TABLES, USER, WORKER, World, as_caller, as_writer, assert_refused,
    assert_refused_write, claims, embed_gaps, searchable_world, sha256, sql_vector, world,
};
use crate::support;
use crate::support::TestDb;
use gnomon::{EpisodeId, NewEpisode, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::Client;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// The full vectors of vector Search, and the search texts, which hold their
/// bits (ADR-0010).
const EMBEDDING_TABLES: &[&str] = &["embedding", "search_text"];

/// `searchable_world()` with an embedding stored for every text, as each
/// Scope's worker, and a Node named "twin" in Tenant 1's `support` and
/// `billing` Scopes. Only billing's twin is embedded.
struct EmbeddedWorld {
    w: World,
    /// The hash of "twin", and of the names of Tenant 1's Nodes in `support`
    /// and `billing`, "zebra support" and "zebra billing".
    twin_hash: String,
    support_hash: String,
    billing_hash: String,
}

async fn embedded_world() -> EmbeddedWorld {
    let w = searchable_world().await;
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let worker = |tenant: Uuid, scope: &str| {
        store.as_worker(TenantId(tenant), Scope::new(scope.to_owned()), None)
    };
    for (tenant, scope) in [(w.t1, "support"), (w.t1, "billing"), (w.t2, "support")] {
        embed_gaps(&worker(tenant, scope), Some(TenantId(tenant)), scope, 18).await;
    }
    for (scope, episode) in [("support", w.t1_support), ("billing", w.t1_billing)] {
        worker(w.t1, scope)
            .create_node(
                &gnomon::NewNode {
                    tenant: Some(TenantId(w.t1)),
                    scope: Scope::new(scope),
                    kind: gnomon::ROOT_NODE_KIND.into(),
                },
                &gnomon::Patch::new(
                    EpisodeId(episode),
                    gnomon::ValidTime::UNKNOWN,
                    support::erasure::values(json!({ "name": "twin" })),
                ),
            )
            .await
            .unwrap();
    }
    embed_gaps(
        &worker(w.t1, "billing"),
        Some(TenantId(w.t1)),
        "billing",
        19,
    )
    .await;
    EmbeddedWorld {
        twin_hash: sha256(&w.db, "twin").await,
        support_hash: sha256(&w.db, "zebra support").await,
        billing_hash: sha256(&w.db, "zebra billing").await,
        w,
    }
}

async fn embedding_rows(db: &TestDb) -> Vec<String> {
    let tables: Vec<String> = EMBEDDING_TABLES.iter().map(|t| t.to_string()).collect();
    support::erasure::rows_of(&db.admin().await, &tables).await
}

#[tokio::test]
async fn a_caller_reads_only_its_own_tenants_and_scopes_embeddings() {
    let ew = embedded_world().await;
    let w = &ew.w;
    let query = sql_vector();
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        for table in EMBEDDING_TABLES {
            let seen: Vec<(Uuid, String)> = tx
                .query_typed(
                    &format!("select distinct tenant_id, scope from gnomon.{table}"),
                    &[],
                )
                .await
                .unwrap()
                .iter()
                .map(|r| (r.get(0), r.get(1)))
                .collect();
            assert_eq!(
                seen,
                vec![(w.t1, "support".to_owned())],
                "{role} read gnomon.{table}"
            );
        }
        // Search finds only the caller's own Scope, and nothing when it
        // names the other Tenant.
        let at: jiff::Timestamp = "2024-06-01T00:00:00Z".parse().unwrap();
        for (tenant, expected) in [(w.t1, vec!["support".to_owned()]), (w.t2, vec![])] {
            let scopes: Vec<String> = tx
                .query_typed(
                    &format!(
                        "select distinct scope from gnomon.search_vector($1, {query}, $2, null, 400)"
                    ),
                    &[(&tenant, Type::UUID), (&at, Type::TIMESTAMPTZ)],
                )
                .await
                .unwrap()
                .iter()
                .map(|r| r.get(0))
                .collect();
            assert_eq!(scopes, expected, "{role} searched {tenant}");
        }
    }
}

#[tokio::test]
async fn a_caller_cannot_write_an_embedding_of_another_tenant_or_scope_or_attach_another_scopes_text()
 {
    let ew = embedded_world().await;
    let w = &ew.w;
    let before = embedding_rows(&w.db).await;
    let (t1, t2) = (w.t1, w.t2);
    let (twin, own, billing) = (&ew.twin_hash, &ew.support_hash, &ew.billing_hash);
    let v = sql_vector();
    // A text of another Scope, which the caller's own Scope has too or not,
    // another Tenant, no Tenant and no Scope, and a text only another Scope
    // has, through the Store's function. Callers write nothing directly
    // (#81).
    let attempts = [
        format!("select gnomon.store_embedding('{t1}', 'billing', '{twin}', {v})"),
        format!("select gnomon.store_embedding('{t1}', 'billing', '{billing}', {v})"),
        format!("select gnomon.store_embedding('{t2}', 'support', '{own}', {v})"),
        format!("select gnomon.store_embedding(null, 'support', '{own}', {v})"),
        format!("select gnomon.store_embedding('{t1}', null, '{own}', {v})"),
        format!("select gnomon.store_embedding('{t1}', 'support', null, {v})"),
        format!("select gnomon.store_embedding('{t1}', 'support', '{billing}', {v})"),
    ];
    for role in [USER, WORKER] {
        for sql in &attempts {
            let mut client = w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
            assert_refused_write(tx.batch_execute(sql).await, &format!("{role}: {sql}"));
        }
    }
    assert_eq!(embedding_rows(&w.db).await, before);
}

#[tokio::test]
async fn the_writer_updates_only_the_bits_which_come_from_the_stored_vector_of_the_rows_own_scope()
{
    // As the writer role itself, past `gnomon.store_embedding`: the caller
    // sees both Scopes, and "twin" has a vector in billing alone.
    let ew = embedded_world().await;
    let w = &ew.w;
    let mut client = w.db.admin().await;
    let (twin, own) = (&ew.twin_hash, &ew.support_hash);
    let dim = support::vectors::DIM;
    let refused = async |client: &mut Client, sql: &str| {
        let tx = as_writer(client, &claims(w.t1, &["support", "billing"])).await;
        assert_refused_write(tx.batch_execute(sql).await, sql);
    };
    // The vector of the row's own Scope is missing. A call of the Store meets
    // that only when another transaction has just deleted the vector, so the
    // refusal is a serialization failure, which the Store runs again.
    let unchanged = embedding_rows(&w.db).await;
    let tx = as_writer(&mut client, &claims(w.t1, &["support", "billing"])).await;
    let e = tx
        .batch_execute(&format!(
            "update gnomon.search_text set q = repeat('1', {dim})::bit({dim})
             where scope = 'support' and text_hash = '{twin}'"
        ))
        .await
        .expect_err("a vector of another Scope was attached");
    assert_eq!(
        e.code(),
        Some(&SqlState::T_R_SERIALIZATION_FAILURE),
        "{e:?}"
    );
    drop(tx);
    assert_eq!(embedding_rows(&w.db).await, unchanged);
    for column in [
        "text_hash = repeat('ab', 32)",
        "recorded_to = 'infinity'",
        "valid_from = '-infinity'",
        "words = 1",
        "scope = 'billing'",
    ] {
        refused(
            &mut client,
            &format!("update gnomon.search_text set {column}"),
        )
        .await;
    }
    refused(&mut client, "delete from gnomon.search_text").await;
    refused(&mut client, "delete from gnomon.embedding").await;
    refused(&mut client, "update gnomon.embedding set scope = 'support'").await;

    // Whatever bits it supplies, the row keeps those of its stored vector.
    let before = embedding_rows(&w.db).await;
    let tx = as_writer(&mut client, &claims(w.t1, &["support", "billing"])).await;
    let updated = tx
        .execute_typed(
            &format!(
                "update gnomon.search_text set q = repeat('1', {dim})::bit({dim})
                 where scope = 'support' and text_hash = $1"
            ),
            &[(own, Type::TEXT)],
        )
        .await
        .unwrap();
    assert_eq!(updated, 1);
    tx.commit().await.unwrap();
    assert_eq!(embedding_rows(&w.db).await, before);
}

#[tokio::test]
async fn a_transaction_that_changes_its_claims_commits_no_vector_its_commit_cannot_check() {
    // At commit the search index trigger deletes a vector that nothing uses
    // any more, when the transaction stored it or replaced a text of its own
    // that used it. It reads under the claims then, so claims that no longer
    // show the Scope must fail the commit and not skip the check.
    let ew = embedded_world().await;
    let w = &ew.w;
    let before = embedding_rows(&w.db).await;
    let store = format!(
        "select gnomon.store_embedding('{}', 'support', '{}', {})",
        w.t1,
        ew.twin_hash,
        sql_vector()
    );
    let replace = format!(
        "do $$ declare n uuid := gnomon.create_node('{t1}', 'support', '{kind}'); begin
           perform gnomon.write_node('{t1}', n, '{episode}', null, 'unknown', null, 'unknown',
                                     '{{\"name\": \"zebra support\"}}', null);
           perform gnomon.write_node('{t1}', n, '{episode}', null, 'unknown', null, 'unknown',
                                     '{{\"name\": \"replaced\"}}', null);
         end $$",
        t1 = w.t1,
        kind = gnomon::ROOT_NODE_KIND,
        episode = w.t1_support,
    );
    for role in [USER, WORKER] {
        for statement in [&store, &replace] {
            for later in [
                claims(w.t1, &["billing"]),
                claims(w.t1, &[]),
                claims(w.t2, &["support"]),
            ] {
                let mut client = w.db.login().await;
                let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
                tx.batch_execute(statement).await.unwrap();
                tx.query_typed(
                    "select set_config('request.jwt.claims', $1, true)",
                    &[(&later, Type::TEXT)],
                )
                .await
                .unwrap();
                assert_refused(
                    tx.commit().await,
                    &format!("{role} with {later}: {statement}"),
                );
            }
        }
    }
    assert_eq!(embedding_rows(&w.db).await, before);
}

#[tokio::test]
async fn callers_hold_only_select_on_the_search_text_tables_and_each_gnomon_role_only_what_it_needs()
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
        for table in SEARCH_TEXT_TABLES {
            let privileges: Vec<String> = admin
                .query_typed(
                    "select p from unnest(array['SELECT', 'INSERT', 'UPDATE', 'DELETE',
                                              'TRUNCATE', 'REFERENCES', 'TRIGGER', 'MAINTAIN']) p
                     where has_table_privilege($1, ('gnomon.' || $2)::regclass, p)
                     union all
                     select 'UPDATE (' || a.attname || ')'
                     from pg_attribute a
                     where a.attrelid = ('gnomon.' || $2)::regclass and a.attnum > 0
                       and not a.attisdropped
                       and has_column_privilege($1, a.attrelid, a.attnum, 'UPDATE')",
                    &[(&role, Type::TEXT), (table, Type::TEXT)],
                )
                .await
                .unwrap()
                .iter()
                .map(|r| r.get(0))
                .collect();
            let expected: Vec<&str> = match (role, *table) {
                (r, _) if r == support::LOGIN_ROLE => vec![],
                ("gnomon_eraser", _) | ("gnomon_definer", "embedding") => {
                    vec!["SELECT", "DELETE"]
                }
                ("gnomon_definer", _) => vec!["SELECT", "INSERT", "DELETE"],
                ("gnomon_writer", "embedding") => vec!["SELECT", "INSERT"],
                ("gnomon_writer", "search_text") => vec!["SELECT", "UPDATE (q)"],
                ("gnomon_writer", _) => vec![],
                _ => vec!["SELECT"],
            };
            assert_eq!(privileges, expected, "{role} on gnomon.{table}");
        }
    }
    // Callers reach Search through its functions. No caller runs the trigger
    // functions, or those that write and delete the search rows.
    for function in [
        "gnomon.derive_bits()",
        "gnomon.delete_unused_vector()",
        "gnomon.apply_search_count_delta()",
        "gnomon.record_search_count_delta()",
        "gnomon.index_changed_search_texts()",
        "gnomon.index_search_text(uuid, text, uuid[], boolean)",
        "gnomon.delete_search_texts(uuid, uuid[])",
        "gnomon.embedding_in_use(uuid, text, text)",
        "gnomon.delete_unused_embeddings(uuid, gnomon.scoped_hash[])",
        "gnomon.refuse_changed_tenant(text, uuid)",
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
            assert!(!may, "{role} may execute {function}");
        }
    }
    // The callers' only policy on each table is a read of their Tenant and
    // Scopes, which the writer shares where it writes, and only in a Scope it
    // may write. The definer reads and writes in the caller's Scopes, and
    // the eraser in every Scope of the Tenant.
    for table in SEARCH_TEXT_TABLES {
        let policies: Vec<(String, Vec<String>, String)> = admin
            .query_typed(
                "select policyname::text, array(select r::text from unnest(roles) r order by 1),
                        cmd::text
                 from pg_policies
                 where schemaname = 'gnomon' and tablename = $1 order by 1",
                &[(table, Type::TEXT)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1), r.get(2)))
            .collect();
        let policy = |name: &str, roles: &[&str], command: &str| {
            (
                format!("{table}_{name}"),
                roles.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
                command.to_owned(),
            )
        };
        let mut readers = vec!["authenticated", "gnomon_worker"];
        if *table != "search_token" {
            readers.push("gnomon_writer");
        }
        let mut expected = vec![
            policy("definer", &["gnomon_definer"], "ALL"),
            policy("eraser", &["gnomon_eraser"], "ALL"),
            policy("tenant_scope", &readers, "SELECT"),
        ];
        match *table {
            "embedding" => expected.push(policy("writer_insert", &["gnomon_writer"], "INSERT")),
            "search_text" => expected.push(policy("writer_update", &["gnomon_writer"], "UPDATE")),
            _ => {}
        }
        assert_eq!(policies, expected, "gnomon.{table}");
    }
}

#[tokio::test]
async fn vector_search_works_with_pgvector_in_a_schema_of_its_own_whatever_the_callers_search_path()
{
    // A deployment whose pgvector lives in a schema the caller roles cannot
    // reach, as Supabase keeps it in `extensions`, before the migrations.
    // The schema belongs to the role that applies the migrations, so the
    // migration can grant the caller roles USAGE on it.
    let db = TestDb::empty_with_login().await;
    let operator = db.operator().await;
    let migrator: String = operator
        .query_typed("select current_user::text", &[])
        .await
        .unwrap()[0]
        .get(0);
    db.admin()
        .await
        .batch_execute(&format!(
            "create schema vecs authorization {}; revoke all on schema vecs from public;
             create extension vector with schema vecs",
            support::quote_ident(&migrator)
        ))
        .await
        .unwrap();
    for (file, sql) in support::migration_files(support::DEFAULT_DIMENSION) {
        operator
            .batch_execute(&sql)
            .await
            .unwrap_or_else(|e| panic!("apply {file}: {e:?}"));
    }
    let store = Store::connect(&db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let t = TenantId(Uuid::new_v4());
    let caller = store.as_worker(t, Scope::new("support"), None);
    let episode = caller
        .record_episode(&NewEpisode {
            tenant: Some(t),
            scope: Scope::new("support"),
            content: "an Episode".into(),
            reference_time: "2024-01-01T00:00:00Z".parse().unwrap(),
            authority: None,
        })
        .await
        .unwrap();
    let (node, _) = caller
        .create_node(
            &gnomon::NewNode {
                tenant: Some(t),
                scope: Scope::new("support"),
                kind: gnomon::ROOT_NODE_KIND.into(),
            },
            &gnomon::Patch::new(
                episode,
                gnomon::ValidTime::UNKNOWN,
                support::erasure::values(json!({ "name": "Ada" })),
            ),
        )
        .await
        .unwrap();
    let as_of = gnomon::AsOf::current("2024-06-01T00:00:00Z".parse().unwrap());
    let version = caller.read_node(t, node, as_of).await.unwrap().unwrap();
    let embedding = support::vectors::Rng::new(1).unit();
    let hash = sha256(&db, "Ada").await;
    caller
        .store_embedding(t, &Scope::new("support"), &hash, &embedding)
        .await
        .unwrap();
    let found = support::branches::vector(&caller, t, &embedding, as_of, 5)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].version, version.id);

    // A caller whose own search path leads to a schema of look-alikes
    // reaches the same functions: every name the functions use is qualified.
    let mut client = db.login().await;
    let tx = as_caller(
        &mut client,
        WORKER,
        &json!({ "role": "gnomon_worker", "app_metadata": { "tenant_id": t.0.to_string(), "scopes": ["support"] } })
            .to_string(),
    )
    .await;
    tx.batch_execute(
        "create function pg_temp.binary_quantize(real[]) returns bit language sql as $$ select B'1' $$;
         set local search_path = pg_temp, public",
    )
    .await
    .unwrap();
    let ids: Vec<Uuid> = tx
        .query_typed(
            "select id from gnomon.search_vector($1, $2, $3, null, 5)",
            &[
                (&t.0, Type::UUID),
                (&embedding, Type::FLOAT4_ARRAY),
                (&as_of.valid_at, Type::TIMESTAMPTZ),
            ],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(ids, vec![version.id.0]);

    // Resolution too. The search index trigger quantizes a name's full vector
    // as the definer role, and the caller's look-alike is not used.
    let names: Vec<String> = tx
        .query_typed(
            "select name from gnomon.resolve($1, 'ada', $2, null, 5)",
            &[(&t.0, Type::UUID), (&embedding, Type::FLOAT4_ARRAY)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(names, vec!["Ada".to_owned()]);
    tx.commit().await.unwrap();
    let twin = caller
        .create_node(
            &gnomon::NewNode {
                tenant: Some(t),
                scope: Scope::new("support"),
                kind: gnomon::ROOT_NODE_KIND.into(),
            },
            &gnomon::Patch::new(
                episode,
                gnomon::ValidTime::UNKNOWN,
                support::erasure::values(json!({ "name": "Ada" })),
            ),
        )
        .await
        .unwrap()
        .0;
    let found = caller
        .resolve(t, &gnomon::Mention::embedding(&embedding), 5)
        .await
        .unwrap();
    assert_eq!(
        found.len(),
        2,
        "the twin's name took its bits from the stored full vector"
    );
    assert!(found.iter().any(|c| c.node == twin));
}
