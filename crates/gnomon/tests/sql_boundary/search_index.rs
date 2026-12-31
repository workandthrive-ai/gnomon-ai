//! The search texts, Passages, token rows and BM25 counts (ADR-0010, ADR-0061):
//! a caller reads only its own and writes none, and the search index triggers
//! are the definer's.

use crate::helpers::{USER, WORKER, as_caller, assert_refused, claims, searchable_world, world};
use crate::support;
use tokio_postgres::types::Type;
use uuid::Uuid;

/// The search texts and the Passages, their token tables, the BM25 counts of
/// each Scope and each transaction's changes to them (ADR-0010, ADR-0061),
/// which `0001_schema.sql` creates.
const SEARCH_TABLES: &[&str] = &[
    "search_text",
    "search_token",
    "passage",
    "passage_token",
    "search_token_frequency",
    "search_scope_length",
    "search_count_delta",
];

/// The five search index trigger functions, definers (ADR-0009), one for each
/// job: they write those tables and the name rows, and delete the full vectors
/// nothing uses. `gnomon.store_embedding` alone updates the bits of a search
/// text.
const SEARCH_INDEX_FUNCTIONS: [&str; 5] = [
    "gnomon.delete_unused_vector()",
    "gnomon.apply_search_count_delta()",
    "gnomon.record_search_count_delta()",
    "gnomon.index_changed_search_texts()",
    "gnomon.index_episode_passages()",
];

/// Every trigger that calls a function of `gnomon_definer`, as its table, its
/// name and the function of its job: the vector cleanup, the count apply, the
/// record of count changes, the indexing of texts and that of Passages.
const SEARCH_INDEX_TRIGGERS: &[(&str, &str, &str)] = &[
    (
        "embedding",
        "embedding_unused",
        "gnomon.delete_unused_vector()",
    ),
    (
        "search_text",
        "search_text_unused",
        "gnomon.delete_unused_vector()",
    ),
    (
        "node_name",
        "node_name_unused",
        "gnomon.delete_unused_vector()",
    ),
    (
        "search_count_delta",
        "search_count_delta_apply",
        "gnomon.apply_search_count_delta()",
    ),
    (
        "search_token",
        "search_token_count_inserted",
        "gnomon.record_search_count_delta()",
    ),
    (
        "search_token",
        "search_token_count_deleted",
        "gnomon.record_search_count_delta()",
    ),
    (
        "passage_token",
        "passage_token_count_inserted",
        "gnomon.record_search_count_delta()",
    ),
    (
        "passage_token",
        "passage_token_count_deleted",
        "gnomon.record_search_count_delta()",
    ),
    (
        "episode",
        "episode_index_passages",
        "gnomon.index_episode_passages()",
    ),
    (
        "version",
        "version_index_search_text",
        "gnomon.index_changed_search_texts()",
    ),
    (
        "version",
        "version_reindex_search_text",
        "gnomon.index_changed_search_texts()",
    ),
    (
        "sentence",
        "sentence_index_search_text_insert",
        "gnomon.index_changed_search_texts()",
    ),
    (
        "sentence",
        "sentence_index_search_text_update",
        "gnomon.index_changed_search_texts()",
    ),
    (
        "summary",
        "summary_index_search_text",
        "gnomon.index_changed_search_texts()",
    ),
    (
        "community",
        "community_index_search_text",
        "gnomon.index_changed_search_texts()",
    ),
];

#[tokio::test]
async fn a_caller_reads_only_its_own_tenants_and_scopes_token_rows_and_counts() {
    let w = searchable_world().await;
    for role in [USER, WORKER] {
        let mut client = w.db.login().await;
        let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
        for table in SEARCH_TABLES {
            // Every transaction's changes to the counts go at its commit.
            if *table == "search_count_delta" {
                continue;
            }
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
                    "select scope from gnomon.search_full_text($1, 'zebra billing support', $2, null, 10)",
                    &[(&tenant, Type::UUID), (&at, Type::TIMESTAMPTZ)],
                )
                .await
                .unwrap()
                .iter()
                .map(|r| r.get(0))
                .collect();
            assert_eq!(scopes, expected, "{role} searched {tenant}");
        }
        // The counts a caller reads are its own Scope's: one search text,
        // which says "zebra" and "support", and one Passage.
        let documents: Vec<(bool, i64)> = tx
            .query_typed(
                "select passage, sum(versions)::bigint from gnomon.search_scope_length
                 where tenant_id = $1 group by passage order by passage",
                &[(&w.t1, Type::UUID)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        assert_eq!(
            documents,
            [(false, 1), (true, 1)],
            "{role} counted documents of another Scope"
        );
    }
}

#[tokio::test]
async fn a_caller_cannot_write_the_search_texts_token_rows_or_counts_directly_even_in_its_own_scope()
 {
    let w = searchable_world().await;
    let admin = w.db.admin().await;
    let tables: Vec<String> = SEARCH_TABLES.iter().map(|t| t.to_string()).collect();
    let before = support::erasure::rows_of(&admin, &tables).await;
    let own_version: Uuid = admin
        .query_typed(
            "select id from gnomon.version where tenant_id = $1 and scope = 'support'",
            &[(&w.t1, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0);
    let (t, own_episode) = (w.t1, w.t1_support);
    let forgeries = |scope: &str| {
        vec![
            // A forged search text of the caller's own Version, and changes to
            // its own.
            format!(
                "insert into gnomon.search_text (tenant_id, scope, version_id, words, valid_from,
                                                 valid_to, recorded_from, recorded_to)
                 values ('{t}', '{scope}', '{own_version}', 1, '-infinity', 'infinity', now(),
                         'infinity')"
            ),
            format!("update gnomon.search_text set words = 99 where scope = '{scope}'"),
            format!("update gnomon.search_text set q = null where scope = '{scope}'"),
            format!(
                "update gnomon.search_text set recorded_to = 'infinity' where scope = '{scope}'"
            ),
            format!("delete from gnomon.search_text where scope = '{scope}'"),
            // A forged word for the caller's own Version.
            format!(
                "insert into gnomon.search_token (tenant_id, scope, token, text_id, tf, dl)
                 values ('{t}', '{scope}', 'forged', '{own_version}', 1, 1)"
            ),
            format!("update gnomon.search_token set tf = 99 where scope = '{scope}'"),
            format!("delete from gnomon.search_token where scope = '{scope}'"),
            // A forged Passage, and a forged word for the caller's own.
            format!(
                "insert into gnomon.passage (tenant_id, scope, episode_id, ordinal, starts_at,
                                             content, words)
                 values ('{t}', '{scope}', '{own_episode}', 1, 0, 'forged', 1)"
            ),
            format!("update gnomon.passage set content = 'forged' where scope = '{scope}'"),
            format!("delete from gnomon.passage where scope = '{scope}'"),
            format!(
                "insert into gnomon.passage_token (tenant_id, scope, token, episode_id, ordinal,
                                                   tf, dl)
                 values ('{t}', '{scope}', 'forged', '{own_episode}', 0, 1, 1)"
            ),
            format!("update gnomon.passage_token set tf = 99 where scope = '{scope}'"),
            format!("delete from gnomon.passage_token where scope = '{scope}'"),
            // A Passage's vector, which only `store_passage_embedding` writes.
            format!(
                "insert into gnomon.passage_embedding (tenant_id, scope, episode_id, ordinal,
                                                       embedding)
                 values ('{t}', '{scope}', '{own_episode}', 0,
                         array_fill(1::real, array[gnomon.embedding_dimension()]))"
            ),
            format!("update gnomon.passage_embedding set ordinal = 1 where scope = '{scope}'"),
            format!("delete from gnomon.passage_embedding where scope = '{scope}'"),
            format!(
                "insert into gnomon.search_token_frequency (tenant_id, scope, token, versions)
                 values ('{t}', '{scope}', 'forged', 1000)"
            ),
            format!(
                "update gnomon.search_token_frequency set versions = 1000 where scope = '{scope}'"
            ),
            format!("delete from gnomon.search_token_frequency where scope = '{scope}'"),
            format!(
                "insert into gnomon.search_scope_length (tenant_id, scope, versions, words)
                 values ('{t}', 'elsewhere', 1000, 1000)"
            ),
            format!(
                "update gnomon.search_scope_length set versions = 1000 where scope = '{scope}'"
            ),
            format!("delete from gnomon.search_scope_length where scope = '{scope}'"),
            format!(
                "insert into gnomon.search_count_delta (tenant_id, scope, token, versions, words)
                 values ('{t}', '{scope}', null, 1000, 1000)"
            ),
            // The functions that write and delete the rows, called directly.
            format!(
                "select gnomon.index_search_text('{t}', 'version', array['{own_version}'::uuid],
                                                 true)"
            ),
            format!("select gnomon.delete_search_texts('{t}', array['{own_version}'::uuid])"),
            format!("select gnomon.embedding_in_use('{t}', '{scope}', repeat('ab', 32))"),
            format!(
                "select gnomon.delete_unused_embeddings(
                   '{t}', array[('{scope}', repeat('ab', 32))::gnomon.scoped_hash])"
            ),
        ]
    };
    for role in [USER, WORKER] {
        for scope in ["support", "billing"] {
            for sql in forgeries(scope) {
                // As the caller's own statement, and from a trigger of the
                // caller's own on a temporary table, which every role may
                // create.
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
                    let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
                    assert_refused(
                        tx.batch_execute(&attempt).await,
                        &format!("{role}: {attempt}"),
                    );
                }
            }
        }
        // No caller can call a trigger function, or attach it to a table of
        // its own.
        for function in SEARCH_INDEX_FUNCTIONS {
            for sql in [
                format!(
                    "create temp table pulled (i int);
                     create trigger pull after insert on pulled referencing new table as changed
                       for each statement execute function {function};"
                ),
                format!(
                    "create trigger pull after insert on gnomon.search_token
                       for each statement execute function {function};"
                ),
                format!(
                    "create trigger pull after insert on gnomon.search_text
                       for each statement execute function {function};"
                ),
            ] {
                let mut client = w.db.login().await;
                let tx = as_caller(&mut client, role, &claims(w.t1, &["support"])).await;
                assert_refused(tx.batch_execute(&sql).await, &format!("{role}: {sql}"));
            }
        }
    }
    assert_eq!(support::erasure::rows_of(&admin, &tables).await, before);
}

#[tokio::test]
async fn the_search_index_functions_are_definers_no_role_may_execute_and_callers_hold_only_select()
{
    let w = world().await;
    let admin = w.db.admin().await;
    for function in SEARCH_INDEX_FUNCTIONS {
        let row = admin
            .query_typed(
                &format!(
                    "select p.prosecdef, p.proowner::regrole::text,
                            array(select coalesce(nullif(a.grantee, 0)::regrole::text, 'public')
                                  from aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
                                  where a.grantee <> p.proowner)
                     from pg_proc p where p.oid = '{function}'::regprocedure"
                ),
                &[],
            )
            .await
            .unwrap();
        let (definer, owner, grantees): (bool, String, Vec<String>) =
            (row[0].get(0), row[0].get(1), row[0].get(2));
        assert!(definer, "{function} is a definer");
        assert_eq!(owner, "gnomon_definer", "owner of {function}");
        assert_eq!(grantees, Vec::<String>::new(), "who may execute {function}");
    }
    // The one function that did all four jobs is gone, and each trigger that
    // calls a function of the definer calls the one of its job.
    let old: Option<String> = admin
        .query_typed(
            "select to_regprocedure('gnomon.maintain_search_index()')::text",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(old, None, "the function of all four jobs");
    let mut triggers: Vec<(String, String, String)> = admin
        .query_typed(
            "select c.relname::text, t.tgname::text,
                    p.pronamespace::regnamespace::text || '.' || p.proname || '()'
             from pg_trigger t join pg_proc p on p.oid = t.tgfoid
             join pg_class c on c.oid = t.tgrelid
             where not t.tgisinternal and p.proowner = 'gnomon_definer'::regrole",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect();
    triggers.sort();
    let mut expected: Vec<(String, String, String)> = SEARCH_INDEX_TRIGGERS
        .iter()
        .map(|(table, trigger, function)| {
            (
                (*table).to_owned(),
                (*trigger).to_owned(),
                (*function).to_owned(),
            )
        })
        .collect();
    expected.sort();
    assert_eq!(triggers, expected);
    for role in [USER, WORKER, support::LOGIN_ROLE] {
        for table in SEARCH_TABLES {
            let privileges: Vec<String> = admin
                .query_typed(
                    "select p from unnest(array['SELECT', 'INSERT', 'UPDATE', 'DELETE',
                                              'TRUNCATE', 'REFERENCES', 'TRIGGER', 'MAINTAIN']) p
                     where has_table_privilege($1, ('gnomon.' || $2)::regclass, p)",
                    &[(&role, Type::TEXT), (table, Type::TEXT)],
                )
                .await
                .unwrap()
                .iter()
                .map(|r| r.get(0))
                .collect();
            let expected: Vec<String> = if role == support::LOGIN_ROLE {
                vec![]
            } else {
                vec!["SELECT".into()]
            };
            assert_eq!(privileges, expected, "{role} on gnomon.{table}");
        }
    }
}
