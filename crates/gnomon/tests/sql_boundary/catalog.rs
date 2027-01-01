//! The catalog, read as the caller would see it. These pin the acceptance
//! criteria for every table and function a later migration adds.

use crate::helpers::{DUE_PAIRS, USER, WORKER, WRITERS, world};
use crate::support;
use crate::support::TestDb;
use crate::support::erasure::BM25_COUNT_TABLES;
use tokio_postgres::Client;
use tokio_postgres::types::Type;

/// The policies' conditions on the Tenant, the readable Scopes and the
/// writable Scopes, as PostgreSQL prints them: each a sub-select (ADR-0005).
const TENANT_CONDITION: &str = "(tenant_id = ( SELECT gnomon.tenant_id() AS tenant_id))";
const READABLE_CONDITION: &str =
    "(scope = ANY (( SELECT gnomon.allowed_scopes() AS allowed_scopes)::text[]))";
const WRITABLE_CONDITION: &str =
    "(scope = ANY (( SELECT gnomon.writable_scopes() AS writable_scopes)::text[]))";

/// The Ontology's tables. They carry a Tenant and no Scope, because every
/// Scope of a Tenant shares one Ontology, and their policies check the Tenant
/// alone.
const ONTOLOGY_TABLES: &[&str] = &["kind", "kind_rule", "kind_merge"];

/// Every table has RLS and a Tenant, and every policy reads only the
/// caller's Tenant and Scopes, with two exceptions. The eraser role's policies
/// check the Tenant alone, because an Erasure removes what depends on what it
/// erases in every Scope (#83). The search index trigger's policies on the
/// BM25 counts reach every Scope whose counts its own transaction changed.
/// No other role gains reach outside the caller's Scopes.
#[tokio::test]
async fn every_gnomon_table_has_rls_and_every_policy_but_the_erasers_and_the_counts_reads_only_the_callers_scopes()
 {
    let w = world().await;
    let client = w.db.login().await;
    let tables = client
        .query_typed(
            "select c.relname, c.relrowsecurity,
                    exists (select from pg_attribute a where a.attrelid = c.oid and a.attname = 'tenant_id' and not a.attisdropped),
                    exists (select from pg_attribute a where a.attrelid = c.oid and a.attname = 'scope' and not a.attisdropped)
             from pg_class c join pg_namespace n on n.oid = c.relnamespace
             where n.nspname = 'gnomon' and c.relkind in ('r', 'p')
             order by 1",
            &[],
        )
        .await
        .unwrap();
    assert!(tables.len() >= 4);
    for t in &tables {
        let (name, rls, tenant, scope): (String, bool, bool, bool) =
            (t.get(0), t.get(1), t.get(2), t.get(3));
        assert!(rls, "gnomon.{name} has no RLS");
        if name == "schema_version" || name == "tenancy" {
            // The ledger describes the schema, and the tenancy row
            // describes the deployment. Neither holds a graph.
            continue;
        }
        assert!(tenant, "gnomon.{name} lacks a tenant_id column");
        let policies = client
            .query_typed(
                "select qual, with_check, roles::text[] from pg_policies
                 where schemaname = 'gnomon' and tablename = $1",
                &[(&name, Type::TEXT)],
            )
            .await
            .unwrap();
        assert!(!policies.is_empty(), "gnomon.{name} has no policy");
        let ontology = ONTOLOGY_TABLES.contains(&name.as_str());
        assert_eq!(
            scope, !ontology,
            "gnomon.{name}: graph tables have a scope column and Ontology tables none"
        );
        let expected = if ontology {
            TENANT_CONDITION.to_owned()
        } else {
            format!("({TENANT_CONDITION} AND {READABLE_CONDITION})")
        };
        for p in &policies {
            let (using, check, roles): (Option<String>, Option<String>, Vec<String>) =
                (p.get(0), p.get(1), p.get(2));
            assert!(
                using.is_some() || check.is_some(),
                "gnomon.{name} has a policy that checks nothing"
            );
            // The eraser, for Erasure alone: every Scope of the caller's
            // Tenant, and no other Tenant (#83). Its functions check the
            // Scopes of what they erase and of what they return.
            // The Ontology's tables check the Tenant alone for every role.
            if roles == ["gnomon_eraser"] && !ontology {
                let tenant = Some(TENANT_CONDITION.to_owned());
                assert_eq!(using, tenant, "gnomon.{name}: the eraser's USING");
                assert_eq!(check, tenant, "gnomon.{name}: the eraser's CHECK");
                continue;
            }
            // The search index function, a definer, changes the BM25 counts
            // only of a Scope whose changes its own transaction recorded,
            // and records only its own transaction's changes (migration
            // 0016). No caller writes either table.
            if BM25_COUNT_TABLES.contains(&name.as_str()) && roles == ["gnomon_definer"] {
                let pending = format!(
                    "({TENANT_CONDITION} AND (EXISTS ( SELECT\n   \
                     FROM gnomon.search_count_delta d\n  \
                     WHERE ((d.tenant_id = {name}.tenant_id) AND \
                     (d.written_in = pg_current_xact_id_if_assigned()) AND \
                     (d.scope = {name}.scope)))))"
                );
                let (own_using, own_check) = if name == "search_count_delta" {
                    (
                        format!(
                            "({TENANT_CONDITION} AND \
                             (written_in = pg_current_xact_id_if_assigned()))"
                        ),
                        format!("({TENANT_CONDITION} AND (written_in = pg_current_xact_id()))"),
                    )
                } else {
                    (pending.clone(), pending)
                };
                assert_eq!(using, Some(own_using), "gnomon.{name} the definer's USING");
                assert_eq!(check, Some(own_check), "gnomon.{name} the definer's CHECK");
                continue;
            }
            // Finding due work reads across Tenants: every row of the two
            // tables it reads, and no other table (ADR-0060).
            if roles == ["gnomon_scheduler"] {
                assert!(
                    ["stage_record", "maintain_request"].contains(&name.as_str()),
                    "gnomon.{name} has a policy for the scheduler"
                );
                assert_eq!(using.as_deref(), Some("true"), "gnomon.{name}");
                assert_eq!(check, None, "gnomon.{name}");
                continue;
            }
            // The writer role writes only a Scope the caller may both read
            // and write, and some of its policies add a condition (#81).
            if roles == ["gnomon_writer"] {
                let writable = format!(
                    "({TENANT_CONDITION} AND {READABLE_CONDITION} AND {WRITABLE_CONDITION}"
                );
                for e in [&using, &check].into_iter().flatten() {
                    assert!(
                        e.starts_with(&writable),
                        "gnomon.{name}: the writer's policy is {e}"
                    );
                }
                continue;
            }
            if let Some(using) = using {
                assert_eq!(using, expected, "gnomon.{name} USING");
            }
            if let Some(check) = check {
                assert_eq!(check, expected, "gnomon.{name} WITH CHECK");
            }
        }
    }
}

/// An Erasure runs as `gnomon_eraser`. When no policy shows that role a row, a
/// delete it is granted skips the row and reports success. So every table with
/// a Scope has a policy that lets it read and delete every row of the Tenant,
/// and no restrictive policy that narrows it (#543).
#[tokio::test]
async fn every_table_with_a_scope_has_an_eraser_policy() {
    let w = world().await;
    let client = w.db.login().await;
    let tables = client
        .query_typed(
            "select c.relname::text,
                    (select count(*) from unnest(array['SELECT', 'DELETE']) needed
                     where exists (select from pg_policies p
                                   where p.schemaname = n.nspname and p.tablename = c.relname
                                     and p.permissive = 'PERMISSIVE'
                                     and 'gnomon_eraser' = any (p.roles)
                                     and p.cmd in ('ALL', needed)
                                     and p.qual = $1)
                       and not exists (select from pg_policies p
                                       where p.schemaname = n.nspname and p.tablename = c.relname
                                         and p.permissive = 'RESTRICTIVE'
                                         and p.roles && array['gnomon_eraser', 'public']::name[]
                                         and p.cmd in ('ALL', needed))) = 2
             from pg_class c join pg_namespace n on n.oid = c.relnamespace
             where n.nspname = 'gnomon' and c.relkind in ('r', 'p')
               and exists (select from pg_attribute a
                           where a.attrelid = c.oid and a.attname = 'scope' and not a.attisdropped)
             order by 1",
            &[(&TENANT_CONDITION, Type::TEXT)],
        )
        .await
        .unwrap();
    assert!(!tables.is_empty(), "no table with a Scope");
    let missing: Vec<String> = tables
        .iter()
        .filter(|t| !t.get::<_, bool>(1))
        .map(|t| t.get(0))
        .collect();
    assert!(
        missing.is_empty(),
        "tables with a Scope and no eraser policy that reaches every row of the Tenant: {missing:?}"
    );
}

/// The functions each deployment supplies to tell a policy who is calling
/// (ADR-0005), and whether each returns a set of Scope keys.
const POLICY_FUNCTIONS: &[(&str, bool)] = &[
    ("tenant_id", false),
    ("allowed_scopes", true),
    ("writable_scopes", true),
    ("user_id", false),
];

/// Every place a gnomon policy calls one of [`POLICY_FUNCTIONS`] other than
/// as a sub-select of its own, as `table.policy USING|CHECK: function`. A
/// call in a sub-select runs once for the statement, and a call outside one
/// runs for every row the policy checks (ADR-0005). A call inside a larger
/// sub-select counts as outside one. The Scope functions' sub-selects are
/// cast to `text[]`, the one form `any` reads as an array.
async fn policy_calls_outside_a_sub_select(
    client: &impl tokio_postgres::GenericClient,
) -> Vec<String> {
    let policies = client
        .query_typed(
            "select tablename::text, policyname::text, qual, with_check from pg_policies
             where schemaname = 'gnomon' order by 1, 2",
            &[],
        )
        .await
        .unwrap();
    assert!(policies.len() > 40, "too few policies: {}", policies.len());
    let mut found = vec![];
    for p in &policies {
        let (table, name): (String, String) = (p.get(0), p.get(1));
        for (clause, expr) in [
            ("USING", p.get::<_, Option<String>>(2)),
            ("CHECK", p.get(3)),
        ] {
            let Some(expr) = expr else { continue };
            for (function, array) in POLICY_FUNCTIONS {
                let call = format!("gnomon.{function}()");
                let sub_select = if *array {
                    format!("( SELECT {call} AS {function})::text[]")
                } else {
                    format!("( SELECT {call} AS {function})")
                };
                let calls = expr.matches(&call).count();
                let in_sub_selects = expr.matches(&sub_select).count();
                if calls != in_sub_selects {
                    found.push(format!("{table}.{name} {clause}: {function}"));
                }
            }
        }
    }
    found
}

/// Every policy calls the policy functions in sub-selects of their own
/// (ADR-0005), and the check names each policy that calls one otherwise.
#[tokio::test]
async fn every_policy_calls_the_policy_functions_in_a_sub_select() {
    let db = TestDb::migrated().await;
    let mut admin = db.admin().await;
    let tx = admin.transaction().await.unwrap();
    assert_eq!(
        policy_calls_outside_a_sub_select(&tx).await,
        Vec::<String>::new()
    );

    tx.batch_execute(
        "create policy probe_bare on gnomon.node for select to authenticated
           using (tenant_id = gnomon.tenant_id() and scope = any(gnomon.allowed_scopes()));
         create policy probe_one_bare on gnomon.node for insert to gnomon_writer
           with check (tenant_id = (select gnomon.tenant_id())
                       and scope = any ((select gnomon.allowed_scopes())::text[])
                       and scope = any (gnomon.writable_scopes()));
         create policy probe_correlated on gnomon.episode for select to authenticated
           using (exists (select from gnomon.node n
                          where n.tenant_id = episode.tenant_id
                            and n.scope = any (gnomon.allowed_scopes())));
         create policy probe_user on gnomon.episode for update to gnomon_writer
           using (true) with check (recorded_by = gnomon.user_id());
         create policy probe_good on gnomon.episode for delete to gnomon_writer
           using (tenant_id = (select gnomon.tenant_id())
                  and recorded_by = (select gnomon.user_id()));",
    )
    .await
    .unwrap();
    assert_eq!(
        policy_calls_outside_a_sub_select(&tx).await,
        vec![
            "episode.probe_correlated USING: allowed_scopes".to_owned(),
            "episode.probe_user CHECK: user_id".to_owned(),
            "node.probe_bare USING: tenant_id".to_owned(),
            "node.probe_bare USING: allowed_scopes".to_owned(),
            "node.probe_one_bare CHECK: writable_scopes".to_owned(),
        ]
    );
    tx.rollback().await.unwrap();
}

/// The SECURITY DEFINER functions `gnomon_definer` owns (ADR-0009): Kind
/// registration, the setting of a Kind's merge rule, and the five trigger
/// functions that write the search tables, one for each job.
const DEFINERS: &[&str] = &[
    "gnomon.apply_search_count_delta(",
    "gnomon.delete_unused_vector(",
    "gnomon.index_changed_search_texts(",
    "gnomon.index_episode_passages(",
    "gnomon.record_search_count_delta(",
    "gnomon.register_kind(",
    "gnomon.set_merge_rule(",
];

/// The SECURITY DEFINER functions `gnomon_eraser` owns: the four Erasures
/// (ADR-0009, #83).
const ERASERS: &[&str] = &[
    "gnomon.erase_episode(",
    "gnomon.erase_node(",
    "gnomon.erase_edge(",
    "gnomon.erase_scope(",
    "gnomon.forget_gap_failure(",
    "gnomon.request_maintain_after_erasure(",
];

/// The tables of history that only Erasure deletes or rewrites. Neither
/// `gnomon_definer` nor a caller role holds a write privilege on any of them
/// (ADR-0009).
const HISTORY_TABLES: &[&str] = &[
    "gnomon.episode",
    "gnomon.episode_retraction",
    "gnomon.version",
    "gnomon.citation",
    "gnomon.contribution",
    "gnomon.statement",
    "gnomon.bound_statement",
];

/// The read functions and the helpers they call as the caller, which the
/// caller roles execute besides [`WRITERS`] (#81). Kind registration, the
/// merge-rule setter and Erasure are the deployment's to grant.
const CALLER_READS: &[&str] = &[
    "gnomon.allowed_scopes()",
    "gnomon.call_tenant(uuid)",
    // The write check a call that spends model calls runs first, and the
    // functions it calls as the caller (#49).
    "gnomon.check_write_scope(uuid,text)",
    "gnomon.refuse_read_only_scope(text)",
    "gnomon.require_visible_scope(text,text)",
    "gnomon.require_writable_scope(text,text)",
    "gnomon.writable_scopes()",
    "gnomon.default_tenant()",
    "gnomon.embedding_dimension()",
    "gnomon.embedding_vector(real[])",
    "gnomon.is_symmetric_kind(text)",
    "gnomon.kind_lineage(uuid,text)",
    "gnomon.kind_merge_rule(uuid,text)",
    "gnomon.kind_search(uuid,text)",
    "gnomon.list_citations(uuid,uuid)",
    "gnomon.list_gaps(uuid,text,text,uuid,text,integer)",
    "gnomon.list_episode_gaps(uuid,text,uuid,integer)",
    "gnomon.passages_without_embedding(uuid,uuid)",
    "gnomon.read_gap_failures(uuid,text)",
    "gnomon.read_erasure_count(uuid,text)",
    "gnomon.list_node_episodes(uuid,uuid)",
    "gnomon.list_statements(uuid,uuid)",
    "gnomon.neighbourhood_edges(uuid,uuid[],timestamp with time zone,timestamp with time zone)",
    "gnomon.period_end(timestamp with time zone,gnomon.time_precision)",
    "gnomon.read_background(uuid,uuid,integer)",
    "gnomon.read_scope_edges(uuid,text,timestamp with time zone,timestamp with time zone)",
    "gnomon.read_scope_summaries(uuid,text,timestamp with time zone,timestamp with time zone)",
    "gnomon.read_edge(uuid,uuid,timestamp with time zone,timestamp with time zone)",
    "gnomon.read_edge_version(uuid,uuid)",
    "gnomon.read_episode(uuid,uuid)",
    "gnomon.read_kind(uuid,text)",
    "gnomon.read_node(uuid,uuid,timestamp with time zone,timestamp with time zone)",
    "gnomon.read_nodes(uuid,uuid[],timestamp with time zone,timestamp with time zone)",
    "gnomon.read_stage_records(uuid,uuid)",
    "gnomon.read_stage_usage(uuid,uuid)",
    "gnomon.read_summaries(uuid,uuid,timestamp with time zone,timestamp with time zone)",
    "gnomon.reserved_kinds()",
    "gnomon.resolve(uuid,text,real[],timestamp with time zone,integer)",
    "gnomon.resolve_full_text(uuid,text,timestamp with time zone,integer)",
    "gnomon.resolve_vector(uuid,real[],timestamp with time zone,integer)",
    "gnomon.root_kinds()",
    "gnomon.root_properties()",
    "gnomon.search(uuid,text,real[],timestamp with time zone,timestamp with time zone,uuid[],integer,double precision,double precision,double precision,double precision,double precision,integer)",
    "gnomon.search_connectedness(uuid,uuid[],uuid[],uuid[],timestamp with time zone,timestamp with time zone)",
    "gnomon.search_episodes(uuid,text,real[],timestamp with time zone,text,text,double precision,double precision,integer)",
    "gnomon.search_episodes_full_text(uuid,text,timestamp with time zone,text,text,double precision,integer)",
    "gnomon.search_episodes_vector(uuid,real[],timestamp with time zone,text,text,integer)",
    "gnomon.search_full_text(uuid,text,timestamp with time zone,timestamp with time zone,integer)",
    "gnomon.search_mentions(uuid,uuid[],text[],uuid[],text[],timestamp with time zone,timestamp with time zone)",
    "gnomon.search_neighbourhood(uuid,uuid[],integer,timestamp with time zone,timestamp with time zone,integer)",
    "gnomon.search_vector(uuid,real[],timestamp with time zone,timestamp with time zone,integer)",
    "gnomon.search_texts(uuid,text,uuid[])",
    "gnomon.sees_node(uuid,uuid)",
    "gnomon.tenant_id()",
    "gnomon.traverse(uuid,uuid,timestamp with time zone,timestamp with time zone,text,text[])",
    "gnomon.uncertain_at(timestamp with time zone,timestamp with time zone,gnomon.time_precision)",
];

/// The writes no caller role may make on any gnomon table, or any column.
const WRITE_PRIVILEGES: &[&str] = &["INSERT", "UPDATE", "DELETE", "TRUNCATE"];

/// The table and column write privileges, and the functions, `role` holds
/// in `client`'s database, directly or through a role it belongs to.
async fn caller_rights(client: &Client, role: &str) -> (Vec<String>, Vec<String>) {
    let writes: Vec<String> = client
        .query_typed(
            "select format('%s %s', c.oid::regclass, p)
             from pg_class c, unnest($2::text[]) p
             where c.relnamespace = 'gnomon'::regnamespace and c.relkind in ('r', 'p')
               and (has_table_privilege($1, c.oid, p)
                    or (p in ('INSERT', 'UPDATE') and has_any_column_privilege($1, c.oid, p)))
             order by 1",
            &[(&role, Type::TEXT), (&WRITE_PRIVILEGES, Type::TEXT_ARRAY)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    let mut functions: Vec<String> = client
        .query_typed(
            "select replace(p.oid::regprocedure::text, ', ', ',')
             from pg_proc p
             where p.pronamespace = 'gnomon'::regnamespace
               and has_function_privilege($1, p.oid, 'EXECUTE')",
            &[(&role, Type::TEXT)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    functions.sort();
    (writes, functions)
}

#[tokio::test]
async fn no_caller_role_holds_a_write_privilege_and_each_executes_only_the_store_functions() {
    let mut expected: Vec<String> = WRITERS
        .iter()
        .chain(CALLER_READS)
        .map(|f| f.to_string())
        .collect();
    expected.sort();
    // Once as the files leave it, and once after the role that applies them
    // granted callers everything on every object it creates.
    let plain = TestDb::migrated().await;
    let granting = TestDb::empty_with_login().await;
    let operator = granting.operator().await;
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
    for db in [&plain, &granting] {
        let admin = db.admin().await;
        // The search index trigger's owner writes the search tables and the
        // Ontology, and no table of history. Only the eraser is let past the
        // triggers that check a write, so this is a privilege, not a
        // convention (ADR-0009, #83).
        let (writes, _) = caller_rights(&admin, "gnomon_definer").await;
        let history: Vec<_> = writes
            .iter()
            .filter(|w| {
                HISTORY_TABLES
                    .iter()
                    .any(|t| w.split(' ').next() == Some(t))
            })
            .collect();
        assert!(history.is_empty(), "gnomon_definer may write {history:#?}");
        for role in [USER, WORKER, support::LOGIN_ROLE] {
            let (writes, functions) = caller_rights(&admin, role).await;
            assert!(writes.is_empty(), "{role} may write: {writes:#?}");
            if role == support::LOGIN_ROLE {
                // NOINHERIT: it reaches the caller roles' rights only by
                // switching to one.
                assert!(functions.is_empty(), "{role} executes {functions:#?}");
                continue;
            }
            // Only the worker finds due work (ADR-0060).
            let mut expected = expected.clone();
            if role == WORKER {
                expected.push(DUE_PAIRS.to_string());
            }
            let extra: Vec<_> = functions.iter().filter(|f| !expected.contains(f)).collect();
            let missing: Vec<_> = expected.iter().filter(|f| !functions.contains(f)).collect();
            assert!(
                extra.is_empty() && missing.is_empty(),
                "{role} executes functions beyond the Store's: {extra:#?}\n\
                 and lacks: {missing:#?}"
            );
        }
    }
}

#[tokio::test]
async fn every_gnomon_function_runs_as_the_invoker_with_a_search_path_ending_in_pg_temp_but_the_definers_and_writers()
 {
    let w = world().await;
    let client = w.db.login().await;
    let functions = client
        .query_typed(
            "select p.oid::regprocedure::text, p.prosecdef, coalesce(p.proconfig, '{}'),
                    p.proowner::regrole::text
             from pg_proc p join pg_namespace n on n.oid = p.pronamespace
             where n.nspname = 'gnomon'",
            &[],
        )
        .await
        .unwrap();
    let names: Vec<String> = functions.iter().map(|f| f.get(0)).collect();
    for expected in [
        "gnomon.record_episode(",
        "gnomon.read_episode(",
        "gnomon.tenant_id()",
        "gnomon.allowed_scopes()",
        "gnomon.register_kind(",
        "gnomon.read_kind(",
        "gnomon.create_node(",
        "gnomon.write_node(",
        "gnomon.state_bound(",
        "gnomon.set_merge_rule(",
        "gnomon.kind_merge_rule(",
        "gnomon.read_node(",
        "gnomon.read_nodes(",
        "gnomon.create_edge(",
        "gnomon.write_edge(",
        "gnomon.write_edge_borrowing(",
        "gnomon.state_edge_bound(",
        "gnomon.read_edge(",
        "gnomon.traverse(",
        "gnomon.list_citations(",
        "gnomon.list_node_episodes(",
        "gnomon.default_tenant()",
        "gnomon.call_tenant(",
        "gnomon.switch_to_multi_tenant()",
        "gnomon.erase_episode(",
        "gnomon.erase_node(",
        "gnomon.erase_edge(",
        "gnomon.erase_scope(",
        "gnomon.store_sentence(",
        "gnomon.list_gaps(",
    ] {
        assert!(
            names.iter().any(|n| n.starts_with(expected)),
            "{expected} is missing from {names:?}"
        );
    }
    for f in &functions {
        let (name, definer, config, owner): (String, bool, Vec<String>, String) =
            (f.get(0), f.get(1), f.get(2), f.get(3));
        let compact = name.replace(", ", ",");
        let owned_by = if name == DUE_PAIRS {
            Some("gnomon_scheduler")
        } else if DEFINERS.iter().any(|d| name.starts_with(d)) {
            Some("gnomon_definer")
        } else if ERASERS.iter().any(|d| name.starts_with(d)) {
            Some("gnomon_eraser")
        } else if WRITERS.contains(&compact.as_str()) {
            Some("gnomon_writer")
        } else {
            None
        };
        assert_eq!(
            definer,
            owned_by.is_some(),
            "{name}: SECURITY DEFINER is {definer}"
        );
        if let Some(role) = owned_by {
            assert_eq!(owner, role, "{name} is owned by {owner}");
        }
        // With an empty path, Postgres still searches the temporary schema
        // first for tables and types, so every path lists it, last.
        let path = config
            .iter()
            .find_map(|c| c.strip_prefix("search_path="))
            .unwrap_or_else(|| panic!("{name} does not pin search_path: {config:?}"));
        let schemas: Vec<&str> = path
            .split(',')
            .map(|p| p.trim().trim_matches('"'))
            .collect();
        assert_eq!(
            schemas.first(),
            Some(&"pg_catalog"),
            "{name}: search_path {path:?} does not start with pg_catalog"
        );
        assert_eq!(
            schemas.last(),
            Some(&"pg_temp"),
            "{name}: search_path {path:?} does not end with pg_temp"
        );
    }
}

/// Communities are gone (#759): no relation, column, constraint, index,
/// trigger, type or function of the schema names one, a function's body and
/// its comments included.
#[tokio::test]
async fn the_schema_names_no_community() {
    let db = TestDb::migrated().await;
    let rows = db
        .admin()
        .await
        .query_typed(
            "with s as (select oid from pg_namespace where nspname = 'gnomon')
             select name from (
               select relname::text as name from pg_class, s where relnamespace = s.oid
               union all
               select c.relname || '.' || a.attname from pg_attribute a
                 join pg_class c on c.oid = a.attrelid, s
                 where c.relnamespace = s.oid and not a.attisdropped
               union all select conname::text from pg_constraint, s where connamespace = s.oid
               union all
               select t.tgname::text from pg_trigger t join pg_class c on c.oid = t.tgrelid, s
                 where c.relnamespace = s.oid
               union all select typname::text from pg_type, s where typnamespace = s.oid
               union all
               select proname || case when prosrc ilike '%communit%' then ' (body)' else '' end
                 from pg_proc, s
                 where pronamespace = s.oid
                   and (proname ilike '%communit%' or prosrc ilike '%communit%')
             ) x
             where name ilike '%communit%' or name like '% (body)'
             order by 1",
            &[],
        )
        .await
        .unwrap();
    let found: Vec<String> = rows.iter().map(|r| r.get(0)).collect();
    assert!(found.is_empty(), "the schema names a Community: {found:#?}");
}

#[tokio::test]
async fn the_search_functions_and_resolutions_full_text_half_run_with_jit_off() {
    // At 200,000 visible rows the plan cost of the full-text branch made JIT
    // inline and optimise it: 218 ms against 3.6 ms with JIT off, and 444 ms
    // against 1.7 ms for Resolution's full-text half (#122). A direct call of
    // the vector branch took 300 ms at 50,000 visible rows against 43 ms with
    // JIT off, because its scan settings made JIT compile small lookups
    // (#86). Each function sets JIT off for its own statements, whatever the
    // caller's session sets.
    let w = world().await;
    let client = w.db.login().await;
    let names = [
        "search",
        "search_episodes",
        "search_episodes_full_text",
        "search_episodes_vector",
        "search_full_text",
        "search_vector",
        "resolve_full_text",
    ];
    let functions = client
        .query_typed(
            "select p.proname::text, p.oid::regprocedure::text, coalesce(p.proconfig, '{}')
             from pg_proc p join pg_namespace n on n.oid = p.pronamespace
             where n.nspname = 'gnomon' and p.proname = any($1)
             order by 1",
            &[(&&names[..], Type::TEXT_ARRAY)],
        )
        .await
        .unwrap();
    let found: Vec<String> = functions.iter().map(|f| f.get(0)).collect();
    let mut expected: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    expected.sort();
    assert_eq!(found, expected, "one function of each name");
    for f in &functions {
        let (name, config): (String, Vec<String>) = (f.get(1), f.get(2));
        assert!(
            config.iter().any(|c| c == "jit=off"),
            "{name} does not set jit = off: {config:?}"
        );
    }
}

#[tokio::test]
async fn the_definer_roles_cannot_log_in_or_bypass_rls_and_no_role_belongs_to_one_or_one_to_a_role()
{
    let w = world().await;
    let client = w.db.login().await;
    // A migrating role acts as each definer role for one step, under the
    // server's lock when a test applies the files (tests/install.rs).
    let _lock = support::Server::get().await.lock();
    // `gnomon_writer` owns every function a caller writes through,
    // `gnomon_definer` Kind registration, the merge-rule setter and the
    // search index trigger, `gnomon_eraser` Erasure, and `gnomon_scheduler`
    // the function that finds due work (ADR-0009, ADR-0060, #81, #83).
    for role in support::upgrade::OWNER_ROLES {
        let row = client
            .query_typed(
                "select rolcanlogin, rolinherit, rolsuper or rolbypassrls,
                        exists (select from pg_auth_members m where m.member = r.oid),
                        array(select m.member::regrole::text from pg_auth_members m
                              where m.roleid = r.oid and (m.set_option or m.inherit_option)),
                        array(select m.member::regrole::text from pg_auth_members m
                              where m.roleid = r.oid),
                        array(select c.oid::regclass::text from pg_class c where c.relowner = r.oid)
                 from pg_roles r where rolname = $1",
                &[(&role, Type::TEXT)],
            )
            .await
            .unwrap();
        assert_eq!(row.len(), 1, "the role {role} exists");
        let (login, inherit, bypass, member): (bool, bool, bool, bool) =
            (row[0].get(0), row[0].get(1), row[0].get(2), row[0].get(3));
        assert!(!login, "{role} can log in");
        assert!(!inherit, "{role} inherits");
        assert!(!bypass, "{role} can bypass RLS");
        assert!(!member, "{role} is a member of another role");
        // The migration role may act as the role only while it hands it the
        // functions. A CREATEROLE role keeps ADMIN on a role it created, which
        // lets it grant the role but not act as it.
        let members: Vec<String> = row[0].get(4);
        assert!(members.is_empty(), "{members:?} can act as {role}");
        let all_members: Vec<String> = row[0].get(5);
        for caller in [USER, WORKER, support::LOGIN_ROLE] {
            assert!(
                !all_members.iter().any(|m| m == caller),
                "{caller} is a member of {role}"
            );
        }
        // Row-level security applies to a role that owns no table.
        let owned: Vec<String> = row[0].get(6);
        assert!(owned.is_empty(), "{role} owns {owned:?}");
    }
}

#[tokio::test]
async fn the_migrations_grant_kind_registration_to_no_role_but_its_owner() {
    let w = world().await;
    let client = w.db.admin().await;
    let grantees: Vec<String> = client
        .query_typed(
            &format!(
                "select coalesce(nullif(a.grantee, 0)::regrole::text, 'public')
                 from pg_proc p, aclexplode(p.proacl) a
                 where p.oid = '{}'::regprocedure and a.grantee <> p.proowner",
                support::REGISTER_KIND
            ),
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert!(
        grantees.is_empty(),
        "Kind registration is granted to {grantees:?}"
    );
}

#[tokio::test]
async fn the_caller_roles_cannot_bypass_rls() {
    let w = world().await;
    let client = w.db.login().await;
    let rows = client
        .query_typed(
            "select rolname::text, rolsuper or rolbypassrls from pg_roles where rolname = any($1)",
            &[(&vec![USER, WORKER], Type::TEXT_ARRAY)],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    for r in rows {
        let (name, bypass): (String, bool) = (r.get(0), r.get(1));
        assert!(!bypass, "{name} can bypass RLS");
    }
}
