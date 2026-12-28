//! Ranked merge and Authority (ADR-0007). A Kind's merge rule is written only
//! by the definer function that sets it, each Contribution and bound statement
//! records the rule its Kind had and no caller can set or change it
//! (ADR-0055), and a caller gets no right to change an Episode's Authority or
//! a Version beyond what Nodes and Versions already granted.

use crate::helpers::{USER, WORKER, WRITERS, as_caller, assert_refused, claims, nodes};
use crate::support;
use crate::support::TestDb;
use gnomon::{EpisodeId, NewEpisode, Scope, Store, TenantId};
use tokio_postgres::Client;
use tokio_postgres::types::Type;
use uuid::Uuid;

#[tokio::test]
async fn no_caller_may_set_a_merge_rule_until_the_deployment_grants_it_and_then_only_in_its_own_tenant()
 {
    let n = nodes().await;
    let set = "select gnomon.set_merge_rule($1, 'person', 'ranked')";
    n.w.db.grant_kind_registration(USER).await;
    {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(n.w.t1, &["support"])).await;
        tx.query_typed(
            "select gnomon.register_kind($1, 'person', 'node', null, '{}', '{}', null, null)",
            &[(&n.w.t1, Type::UUID)],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    // The worker role was never granted the right: it is refused.
    {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, WORKER, &claims(n.w.t1, &["support"])).await;
        assert_refused(
            tx.query_typed(set, &[(&n.w.t1, Type::UUID)]).await,
            "the worker setting a merge rule without the grant",
        );
    }
    // The role that has it cannot name another Tenant, whose Kind it can neither see nor change.
    for tenant in [n.w.t2] {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(n.w.t1, &["support"])).await;
        assert_refused(
            tx.query_typed(set, &[(&tenant, Type::UUID)]).await,
            "setting a rule in another Tenant",
        );
    }
    // Within its own Tenant it can, and root Kinds have no rule to set.
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(n.w.t1, &["support"])).await;
    tx.query_typed(set, &[(&n.w.t1, Type::UUID)]).await.unwrap();
    let err = tx
        .query_typed(
            "select gnomon.set_merge_rule($1, 'node', 'ranked')",
            &[(&n.w.t1, Type::UUID)],
        )
        .await
        .expect_err("a root Kind has no rule of its own");
    assert_eq!(err.code().map(|c| c.code()), Some(gnomon::INVALID_KIND));
}

#[tokio::test]
async fn a_caller_calling_set_merge_rule_directly_cannot_name_a_rule_but_latest_wins_or_ranked() {
    // The Store's `MergeRule` names only these two, so only a direct call can
    // name another, and it is refused as an invalid Kind.
    let n = nodes().await;
    n.w.db.grant_kind_registration(USER).await;
    let mut client = n.w.db.login().await;
    let tx = as_caller(&mut client, USER, &claims(n.w.t1, &["support"])).await;
    tx.query_typed(
        "select gnomon.register_kind($1, 'person', 'node', null, '{}', '{}', null, null)",
        &[(&n.w.t1, Type::UUID)],
    )
    .await
    .unwrap();
    let err = tx
        .query_typed(
            "select gnomon.set_merge_rule($1, 'person', 'fastest')",
            &[(&n.w.t1, Type::UUID)],
        )
        .await
        .expect_err("a merge rule named fastest was set");
    assert_eq!(err.code().map(|c| c.code()), Some(gnomon::INVALID_KIND));
    assert_eq!(
        err.as_db_error().unwrap().message(),
        "a merge rule is latest_wins or ranked"
    );
    drop(tx);

    // The two it names are the two a direct call may set.
    let tx = as_caller(&mut client, USER, &claims(n.w.t1, &["support"])).await;
    tx.query_typed(
        "select gnomon.register_kind($1, 'person', 'node', null, '{}', '{}', null, null)",
        &[(&n.w.t1, Type::UUID)],
    )
    .await
    .unwrap();
    for rule in ["ranked", "latest_wins"] {
        tx.query_typed(
            "select gnomon.set_merge_rule($1, 'person', $2)",
            &[(&n.w.t1, Type::UUID), (&rule, Type::TEXT)],
        )
        .await
        .unwrap();
        let rows = tx
            .query_typed(
                "select gnomon.kind_merge_rule($1, 'person')",
                &[(&n.w.t1, Type::UUID)],
            )
            .await
            .unwrap();
        assert_eq!(rows[0].get::<_, String>(0), rule);
    }
}

#[tokio::test]
async fn a_caller_cannot_write_the_merge_rule_table_directly() {
    let n = nodes().await;
    n.w.db.grant_kind_registration(USER).await;
    {
        let mut client = n.w.db.login().await;
        let tx = as_caller(&mut client, USER, &claims(n.w.t1, &["support"])).await;
        tx.query_typed(
            "select gnomon.register_kind($1, 'person', 'node', null, '{}', '{}', null, null)",
            &[(&n.w.t1, Type::UUID)],
        )
        .await
        .unwrap();
        tx.query_typed(
            "select gnomon.set_merge_rule($1, 'person', 'ranked')",
            &[(&n.w.t1, Type::UUID)],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    for role in [USER, WORKER] {
        for sql in [
            "insert into gnomon.kind_merge (tenant_id, kind, merge_rule) select tenant_id, 'person', 'latest_wins' from gnomon.kind",
            "update gnomon.kind_merge set merge_rule = 'latest_wins'",
            "delete from gnomon.kind_merge",
            "truncate gnomon.kind_merge",
        ] {
            let mut client = n.w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(n.w.t1, &["support"])).await;
            assert_refused(tx.batch_execute(sql).await, &format!("{role}: {sql}"));
        }
    }
    let rows: i64 =
        n.w.db
            .admin()
            .await
            .query_typed("select count(*) from gnomon.kind_merge", &[])
            .await
            .unwrap()[0]
            .get(0);
    assert_eq!(rows, 1, "only the definer function's row exists");
}

/// A Version no longer says how its values were chosen (ADR-0055): a Version
/// can hold properties chosen under different rules. No function of the schema
/// returns a Version's rule, from a read function to a traversal's neighbour.
/// The one function that returns a merge rule is the write's own, which reads
/// the Kind's rule once and records it on the rows the call stores.
#[tokio::test]
async fn no_read_function_returns_a_versions_merge_rule() {
    let n = nodes().await;
    let admin = n.w.db.admin().await;

    // A column is a rule by its type, whatever it is called, or by its name,
    // should it return the rule as text.
    let returning_a_rule = admin
        .query_typed(
            "select p.proname::text, a.name
             from pg_proc p
             join pg_namespace s on s.oid = p.pronamespace
             cross join lateral unnest(p.proargnames, p.proargmodes, p.proallargtypes)
               as a(name, mode, type)
             where s.nspname = 'gnomon' and a.mode in ('o', 'b', 't')
               and (a.type = 'gnomon.merge_rule'::regtype or a.name ~ 'merge_rule$')
             order by 1, 2",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get::<_, String>(0), r.get::<_, String>(1)))
        .collect::<Vec<_>>();
    assert_eq!(
        returning_a_rule,
        [("admit_write".to_owned(), "merge_rule".to_owned())]
    );

    // A function that returns whole Version rows would carry the column too.
    let returning_version_rows = admin
        .query_typed(
            "select p.proname::text
             from pg_proc p
             join pg_namespace s on s.oid = p.pronamespace
             where s.nspname = 'gnomon' and p.prorettype = 'gnomon.version'::regtype
             order by 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get::<_, String>(0))
        .collect::<Vec<_>>();
    assert_eq!(returning_version_rows, Vec::<String>::new());
}

#[tokio::test]
async fn a_caller_cannot_set_or_change_the_merge_rule_a_contribution_or_bound_statement_records() {
    let n = nodes().await;
    let admin = n.w.db.admin().await;
    for table in ["contribution", "bound_statement"] {
        // The column is the Store's to fill: every row has one and none has
        // a default a caller could rely on to choose it.
        let column = admin
            .query_typed(
                "select is_nullable, column_default, udt_name from information_schema.columns
                 where table_schema = 'gnomon' and table_name = $1 and column_name = 'merge_rule'",
                &[(&table, Type::TEXT)],
            )
            .await
            .unwrap();
        assert_eq!(column.len(), 1, "gnomon.{table} has the column");
        assert_eq!(column[0].get::<_, String>(0), "NO", "gnomon.{table}");
        assert_eq!(
            column[0].get::<_, Option<String>>(1),
            None,
            "gnomon.{table}"
        );
        assert_eq!(
            column[0].get::<_, String>(2),
            "merge_rule",
            "gnomon.{table}"
        );

        // No role can change a row's rule. Only `gnomon_writer`, which the
        // write functions run as, and `gnomon_eraser` may hold INSERT, and no
        // caller can become either
        // (`a_caller_cannot_forge_the_erasure_bypass_or_delete_what_an_erasure_rewrote`).
        for role in [
            USER,
            WORKER,
            "gnomon_definer",
            "gnomon_eraser",
            "gnomon_writer",
        ] {
            let held = |privilege: &'static str| {
                let admin = &admin;
                async move {
                    admin
                        .query_typed(
                            &format!(
                                "select has_column_privilege('{role}', 'gnomon.{table}', \
                                 'merge_rule', '{privilege}')"
                            ),
                            &[],
                        )
                        .await
                        .unwrap()[0]
                        .get::<_, bool>(0)
                }
            };
            assert!(
                !held("UPDATE").await,
                "{role} can update gnomon.{table}.merge_rule"
            );
            if role != "gnomon_writer" && role != "gnomon_eraser" {
                assert!(
                    !held("INSERT").await,
                    "{role} can insert gnomon.{table}.merge_rule"
                );
            }
        }
    }

    for role in [USER, WORKER] {
        for sql in [
            "insert into gnomon.contribution (tenant_id, scope, node_id, episode_id, property,
               value, valid_from, valid_from_precision, valid_to, valid_to_precision,
               episode_reference_time, episode_recorded_at, merge_rule)
             select e.tenant_id, e.scope, (select id from gnomon.node limit 1), e.id, 'name',
               '\"x\"', '2024-01-01', 'day', '2024-02-01', 'day', e.reference_time,
               e.recorded_at, 'ranked' from gnomon.episode e limit 1",
            "insert into gnomon.bound_statement (tenant_id, scope, node_id, episode_id,
               contribution_id, side, bound_at, bound_precision, episode_reference_time,
               episode_recorded_at, merge_rule)
             select c.tenant_id, c.scope, c.node_id, c.episode_id, c.id, 'to', '2024-01-01',
               'day', c.episode_reference_time, c.episode_recorded_at, 'ranked'
             from gnomon.contribution c limit 1",
            "update gnomon.contribution set merge_rule = 'ranked'",
            "update gnomon.contribution set merge_rule = 'latest_wins'",
            "update gnomon.bound_statement set merge_rule = 'ranked'",
        ] {
            let mut client = n.w.db.login().await;
            let tx = as_caller(&mut client, role, &claims(n.w.t1, &["support"])).await;
            assert_refused(tx.batch_execute(sql).await, &format!("{role}: {sql}"));
        }
    }

    // No write function a caller runs takes a rule.
    let named: Vec<String> = admin
        .query_typed(
            "select p.oid::regprocedure::text from pg_proc p
             where p.oid::regprocedure::text = any($1)
               and exists (select from unnest(p.proargnames) a where a ilike '%rule%')",
            &[(&WRITERS, Type::TEXT_ARRAY)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert!(named.is_empty(), "a write function takes a rule: {named:?}");
}

/// Every grant on the gnomon schema and on each relation and function in
/// it, to any role but the object's owner. An object with no ACL holds its
/// built-in default.
async fn gnomon_grants(client: &Client) -> Vec<String> {
    client
        .query_typed(
            "with objects as (
               select 'schema' as kind, n.nspname::text as name,
                      coalesce(n.nspacl, acldefault('n'::\"char\", n.nspowner)) as acl, n.nspowner as owner
               from pg_namespace n where n.nspname = 'gnomon'
               union all
               select 'relation', c.oid::regclass::text,
                      coalesce(c.relacl, acldefault(case when c.relkind = 'S' then 's' else 'r' end::\"char\",
                                                    c.relowner)),
                      c.relowner
               from pg_class c
               where c.relnamespace = 'gnomon'::regnamespace
                 and c.relkind in ('r', 'p', 'v', 'm', 'S', 'f')
               union all
               select 'function', p.oid::regprocedure::text,
                      coalesce(p.proacl, acldefault('f'::\"char\", p.proowner)), p.proowner
               from pg_proc p where p.pronamespace = 'gnomon'::regnamespace
             )
             select format('%s %s: %s %s', o.kind, o.name,
                           case when a.grantee = 0 then 'public' else a.grantee::regrole::text end,
                           a.privilege_type)
             from objects o, aclexplode(o.acl) a
             where a.grantee <> o.owner
             order by 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

#[tokio::test]
async fn global_default_privileges_give_callers_no_right_the_migrations_do_not() {
    // The role that applies the migrations grants callers everything on
    // every table, sequence, function and schema it creates, in any
    // schema, before the first migration runs. The last file revokes what
    // that grants on gnomon's objects, so the chain ends with the grants a
    // chain without default privileges has, and an Episode stays immutable.
    let db = TestDb::empty_with_login().await;
    let operator = db.operator().await;
    for objects in ["tables", "sequences", "functions", "schemas"] {
        operator
            .batch_execute(&format!(
                "alter default privileges grant all on {objects} to authenticated, gnomon_worker"
            ))
            .await
            .unwrap();
    }
    for (file, sql) in support::migration_files(support::DEFAULT_DIMENSION) {
        operator
            .batch_execute(&sql)
            .await
            .unwrap_or_else(|e| panic!("apply {file}: {e:?}"));
    }

    let plain = TestDb::migrated().await;
    let expected = gnomon_grants(&plain.admin().await).await;
    let granted = gnomon_grants(&db.admin().await).await;
    let extra: Vec<_> = granted.iter().filter(|g| !expected.contains(g)).collect();
    let missing: Vec<_> = expected.iter().filter(|g| !granted.contains(g)).collect();
    assert!(
        extra.is_empty() && missing.is_empty(),
        "grants beyond the migrations': {extra:#?}\ngrants the migrations give that are missing: {missing:#?}"
    );

    let store = Store::connect(&db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let t = Uuid::new_v4();
    let EpisodeId(episode) = store
        .as_worker(TenantId(t), Scope::new("support"), None)
        .record_episode(&NewEpisode {
            tenant: Some(TenantId(t)),
            authority: Some(1),
            ..NewEpisode::new(
                Scope::new("support"),
                "an Episode",
                "2024-01-01T00:00:00Z".parse().unwrap(),
            )
        })
        .await
        .unwrap();
    for role in [USER, WORKER] {
        for sql in [
            "update gnomon.episode set authority = 99, content = 'rewritten'",
            "delete from gnomon.episode",
        ] {
            let mut client = db.login().await;
            let tx = as_caller(&mut client, role, &claims(t, &["support"])).await;
            assert_refused(tx.batch_execute(sql).await, &format!("{role}: {sql}"));
        }
    }
    let row = db
        .admin()
        .await
        .query_typed(
            "select content, authority from gnomon.episode where id = $1",
            &[(&episode, Type::UUID)],
        )
        .await
        .unwrap();
    assert_eq!(row.len(), 1);
    assert_eq!(row[0].get::<_, String>(0), "an Episode");
    assert_eq!(row[0].get::<_, Option<i32>>(1), Some(1));
}
