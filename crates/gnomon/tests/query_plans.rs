//! The query plans performance work reads (#124): those the performance suite
//! saves in its records. They run here, in the ordinary suite, because CI does
//! not run the performance suite. The plans of an Erase Episode's reads of a
//! Node's or an Edge's rows (#301, #377) are here too, and those of the
//! lookups behind borrowed bounds (ADR-0058): `gnomon.list_statements`'s, the
//! merge's of Retractions with nothing left to retract, a write's of the
//! bounds it supplies and a borrow's of its suppliers.

#![allow(clippy::unwrap_used)]

mod support;

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use gnomon::{
    AsOf, Bound, BoundSide, BoundStatement, Conversation, EndOfValidity, KindOf, Mention,
    NewEpisode, NewKind, NewNode, Patch, ROOT_NODE_KIND, Retraction, Scope, SearchRequest, Store,
    TenantId, ValidTime,
};
use serde_json::{Value, json};
use support::erasure::World;
use support::perf::Record;
use support::{TestDb, plans};
use tokio_postgres::types::{ToSql, Type};

const SCOPE: &str = "here";

/// A database holding one Node named `alpha` in [`SCOPE`].
async fn one_node() -> (TestDb, TenantId) {
    let db = TestDb::migrated().await;
    let tenant = support::tenant();
    let store = db.store().await;
    let caller = store.as_worker(tenant, Scope::new(SCOPE), None);
    let episode = caller
        .record_episode(&NewEpisode {
            tenant: Some(tenant),
            ..NewEpisode::new(Scope::new(SCOPE), "an Episode", support::utc(2024, 1, 1))
        })
        .await
        .unwrap();
    let Value::Object(values) = json!({ "name": "alpha" }) else {
        unreachable!()
    };
    caller
        .create_node(
            &NewNode {
                tenant: Some(tenant),
                scope: Scope::new(SCOPE),
                kind: ROOT_NODE_KIND.to_owned(),
            },
            &Patch::new(episode, ValidTime::since(support::utc(2024, 1, 1)), values),
        )
        .await
        .unwrap();
    (db, tenant)
}

/// One Search for `alpha` by a worker of `scope`.
async fn search_alpha(store: &Store, tenant: TenantId, scope: &str) {
    let request = SearchRequest::text("alpha", AsOf::current(support::utc(2025, 1, 1)));
    store
        .as_worker(tenant, Scope::new(scope), None)
        .search(tenant, &request, 10)
        .await
        .unwrap();
}

/// The plans of [`search_alpha`].
async fn search_plans(db: &TestDb, tenant: TenantId, scope: &str) -> Vec<Value> {
    plans::of_call(&db.name, async |store| {
        search_alpha(store, tenant, scope).await
    })
    .await
}

/// Whether any node of any of these plans reads `table`.
fn reads(plans: &[Value], table: &str) -> bool {
    fn in_node(node: &Value, table: &str) -> bool {
        node["Relation Name"] == table
            || node["Plans"]
                .as_array()
                .is_some_and(|children| children.iter().any(|c| in_node(c, table)))
    }
    plans.iter().any(|p| in_node(&p["explain"]["Plan"], table))
}

/// The plan of the statement the Store itself sent whose text names
/// `function`. auto_explain reports it after the statements nested in it, so
/// it is the last that does. A Search sends one statement for its graph
/// results and then one for its Episodes.
fn top_level_plan<'a>(plans: &'a [Value], function: &str) -> &'a Value {
    let found = plans.iter().rev().find(|p| {
        let text = p["explain"]["Query Text"].as_str().unwrap();
        text.contains(function)
    });
    &found.expect("a plan of the function")["explain"]
}

#[tokio::test]
async fn a_searchs_plans_include_its_nested_statements_as_the_caller() {
    let (db, tenant) = one_node().await;

    let plans = search_plans(&db, tenant, SCOPE).await;
    // The Store's statement scans one function. Only a nested statement shows
    // the token table that function reads.
    assert!(reads(&plans, "search_token"), "{plans:#?}");
    let own = top_level_plan(&plans, "gnomon.search(");
    assert_eq!(own["Plan"]["Actual Rows"].as_f64(), Some(1.0), "{own:#}");

    // Row-level security applies under the caller's role and claims, so a
    // worker of another Scope finds nothing.
    let elsewhere = search_plans(&db, tenant, "elsewhere").await;
    let own = top_level_plan(&elsewhere, "gnomon.search(");
    assert_eq!(own["Plan"]["Actual Rows"].as_f64(), Some(0.0), "{own:#}");
}

#[tokio::test]
async fn a_record_saves_the_plans_of_a_search_and_of_a_resolution_by_class() {
    let (db, tenant) = one_node().await;
    // A name of its own, to find this record among those on disk.
    let case = format!("query_plans_{}", db.name);
    let record = Record::start(&case, &db.name).await;
    let mut written = record.finish(json!({ "numbers": 1 }));

    // The numbers are on disk before a plan is taken.
    let read = |path: &Path| -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    assert_eq!(read(&written.path)["results"], json!({ "numbers": 1 }));

    written
        .take_plans("a Search class", "alpha", async |store| {
            search_alpha(store, tenant, SCOPE).await
        })
        .await;
    written
        .take_plans("a Resolution class", "alpha", async |store| {
            store
                .as_worker(tenant, Scope::new(SCOPE), None)
                .resolve(tenant, &Mention::text("alpha"), 10)
                .await
                .unwrap();
        })
        .await;

    let saved = read(&written.path);
    std::fs::remove_file(&written.path).unwrap();
    assert_eq!(saved["results"], json!({ "numbers": 1 }));
    let saved = saved["plans"].as_array().expect("the record holds plans");
    let classes: Vec<_> = saved.iter().map(|p| p["class"].as_str().unwrap()).collect();
    assert_eq!(classes, ["a Search class", "a Resolution class"]);
    for (entry, function, table) in [
        (&saved[0], "gnomon.search(", "search_token"),
        (&saved[1], "gnomon.resolve(", "node_name"),
    ] {
        assert_eq!(entry["text"], "alpha");
        let statements = entry["statements"].as_array().unwrap();
        top_level_plan(statements, function);
        assert!(reads(statements, table), "{statements:#?}");
    }
}

/// What `scripts/plans.sh` prints for `sql`, piped to it, on `db` in the
/// harness's container, with `options` of its own and `arguments` for psql:
/// psql's rows, then its notices.
fn plans_script(db: &TestDb, options: &[&str], arguments: &[&str], sql: &str) -> (String, String) {
    let mut run = Command::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/plans.sh"
    ))
    .args(options)
    .args([db.name.as_str(), "-At"])
    .args(arguments)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("run scripts/plans.sh");
    run.stdin.take().unwrap().write_all(sql.as_bytes()).unwrap();
    let out = run.wait_with_output().unwrap();
    let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
    let (rows, notices) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "{rows}{notices}");
    (rows, notices)
}

#[tokio::test]
async fn the_plans_script_shows_the_nested_plans_of_a_search_as_a_caller() {
    // The script reaches a container the harness started, not a server that
    // `GNOMON_TEST_DATABASE_URL` names.
    if std::env::var_os("GNOMON_TEST_DATABASE_URL").is_some() {
        return;
    }
    let (db, tenant) = one_node().await;
    let tenant = tenant.0.to_string();
    let search = format!(
        "select 'found', count(*), current_user from gnomon.search(
           '{tenant}', 'alpha', null, '2025-01-01', null, '{{}}', 1, 1, 1, 1, 0.5, 0.5, 10);"
    );

    for role in ["gnomon_worker", "authenticated"] {
        let (rows, notices) =
            plans_script(&db, &["-r", role, "-t", &tenant, "-s", SCOPE], &[], &search);
        assert!(rows.contains(&format!("found|1|{role}")), "{rows}{notices}");
        // A statement nested in the Search reads the token table.
        assert!(notices.contains("Query Text:"), "{notices}");
        assert!(notices.contains("on search_token"), "{notices}");
    }
    // A new connection from inside psql, and a psql told to read no startup
    // file, keep the caller role, which cannot bypass row-level security.
    let reconnect = format!(
        "\\connect {}\n{search}\nselect 'bypass', rolbypassrls, rolsuper from pg_roles
         where rolname = current_user;",
        db.name
    );
    let (rows, notices) = plans_script(&db, &["-t", &tenant, "-s", SCOPE], &["-X"], &reconnect);
    assert!(rows.contains("found|1|gnomon_worker"), "{rows}{notices}");
    assert!(rows.contains("bypass|f|f"), "{rows}{notices}");
    assert!(notices.contains("on search_token"), "{notices}");

    // The caller role is the connection's own, so `reset role` keeps it.
    // `set role none` returns to the superuser.
    let roles = "reset role;
        select 'reset', current_user;
        set role none;
        select 'none', rolsuper from pg_roles where rolname = current_user;";
    let (rows, notices) = plans_script(&db, &[], &[], roles);
    assert!(rows.contains("reset|gnomon_worker"), "{rows}{notices}");
    assert!(rows.contains("none|t"), "{rows}{notices}");

    // A quote or a space in a Scope reaches the claims as it is.
    let claims =
        "select current_setting('request.jwt.claims')::json #>> '{app_metadata,scopes,0}';";
    let odd = r#"a "quoted\" Scope"#;
    let (rows, notices) = plans_script(&db, &["-s", odd], &[], claims);
    assert!(rows.lines().any(|l| l == odd), "{rows}{notices}");

    // Under the claims of another Scope, the same Search finds nothing.
    let (rows, notices) = plans_script(&db, &["-t", &tenant, "-s", "elsewhere"], &[], &search);
    assert!(rows.contains("found|0|gnomon_worker"), "{rows}{notices}");
}

/// Loads `n` Nodes and `n` Edges between them in `w`'s Scope, with one
/// statement, bound statement, Contribution and Version about each, one
/// Community member and one Summary for each Node and one Sentence for each
/// Edge, and analyzes every table. They go in as the
/// superuser with triggers and foreign keys off, so they need no Episode or
/// Contribution of their own. Their IDs are time-ordered, as the Store's are,
/// so the Nodes and Edges a test writes afterwards sort after them.
async fn load_other_rows(w: &World, n: i32) {
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute(
        "set local session_replication_role = replica;
         create temporary table loaded (i int, node_id uuid, edge_id uuid) on commit drop;",
    )
    .await
    .unwrap();
    tx.execute_typed(
        "insert into loaded select i, gnomon.uuid_v7(), gnomon.uuid_v7()
         from generate_series(1, $1) i",
        &[(&n, Type::INT4)],
    )
    .await
    .unwrap();
    let scope = support::erasure::SCOPE;
    for insert in [
        "insert into gnomon.node (tenant_id, scope, id, kind)
         select $1, $2, node_id, 'account' from loaded",
        "insert into gnomon.edge (tenant_id, scope, id, kind, source_id, target_id)
         select $1, $2, edge_id, 'owns', node_id, node_id from loaded",
        "insert into gnomon.statement (
           tenant_id, scope, node_id, edge_id, episode_id, kind,
           valid_from, valid_from_precision, valid_to, valid_to_precision,
           episode_reference_time, episode_recorded_at)
         select $1, $2, x.node_id, x.edge_id, gen_random_uuid(), 'retraction',
                '-infinity', 'unknown', 'infinity', 'unknown', now(), now()
         from loaded l
         cross join lateral (values (l.node_id, null::uuid), (null, l.edge_id))
           x(node_id, edge_id)",
        "insert into gnomon.bound_statement (
           tenant_id, scope, node_id, edge_id, episode_id, contribution_id, side, kind,
           bound_at, bound_precision, episode_reference_time, episode_recorded_at, merge_rule)
         select $1, $2, x.node_id, x.edge_id, gen_random_uuid(), l.i, 'from', 'refinement',
                now(), 'instant', now(), now(), 'latest_wins'
         from loaded l
         cross join lateral (values (l.node_id, null::uuid), (null, l.edge_id))
           x(node_id, edge_id)",
        "insert into gnomon.contribution (
           tenant_id, scope, node_id, edge_id, episode_id, property, value,
           valid_from, valid_from_precision, valid_to, valid_to_precision,
           episode_reference_time, episode_recorded_at, merge_rule)
         select $1, $2, x.node_id, x.edge_id, gen_random_uuid(), 'plan', '1'::jsonb,
                '-infinity', 'unknown', 'infinity', 'unknown', now(), now(), 'latest_wins'
         from loaded l
         cross join lateral (values (l.node_id, null::uuid), (null, l.edge_id))
           x(node_id, edge_id)",
        "insert into gnomon.version (
           tenant_id, scope, node_id, edge_id, props,
           valid_from, valid_from_precision, valid_to, valid_to_precision)
         select $1, $2, x.node_id, x.edge_id, '{\"plan\": 1}'::jsonb,
                '-infinity', 'unknown', 'infinity', 'unknown'
         from loaded l
         cross join lateral (values (l.node_id, null::uuid), (null, l.edge_id))
           x(node_id, edge_id)",
        "insert into gnomon.community_member (tenant_id, scope, community_id, node_id)
         select $1, $2, gen_random_uuid(), node_id from loaded",
        "insert into gnomon.summary (tenant_id, scope, node_id, content, as_of_valid)
         select $1, $2, node_id, 'a Summary', now() from loaded",
        "insert into gnomon.sentence (tenant_id, scope, version_id, sentence)
         select v.tenant_id, v.scope, v.id, 'a Sentence' from gnomon.version v
         join loaded l on l.edge_id = v.edge_id
         where v.tenant_id = $1 and v.scope = $2",
    ] {
        tx.execute_typed(insert, &[(&w.tenant.0, Type::UUID), (&scope, Type::TEXT)])
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    admin.batch_execute("analyze").await.unwrap();
}

/// A read of one table in a plan.
struct Read {
    table: String,
    /// The index it went through, or the node's type when it went through
    /// none.
    through: String,
    /// The shared blocks it touched each time it ran.
    blocks: f64,
}

/// The index of a scan node: its own, or those of the bitmap scans under it.
fn through(node: &Value) -> String {
    let mut indexes = vec![];
    fn collect(node: &Value, indexes: &mut Vec<String>) {
        if let Some(index) = node["Index Name"].as_str() {
            indexes.push(index.to_owned());
        }
        for child in node["Plans"].as_array().into_iter().flatten() {
            collect(child, indexes);
        }
    }
    collect(node, &mut indexes);
    if indexes.is_empty() {
        node["Node Type"].as_str().unwrap().to_owned()
    } else {
        indexes.join(" and ")
    }
}

/// Each read of one of `tables` under `node`, a node of a plan. The delete or
/// update that holds the reads is not one, and a node that never ran is not
/// either.
fn table_reads(node: &Value, tables: &[&str], out: &mut Vec<Read>) {
    let loops = node["Actual Loops"].as_f64();
    if let Some(table) = node["Relation Name"].as_str()
        && tables.contains(&table)
        && node["Node Type"] != "ModifyTable"
        && loops.is_some_and(|loops| loops > 0.0)
    {
        let number = |key: &str| node[key].as_f64().unwrap();
        let blocks = number("Shared Hit Blocks") + number("Shared Read Blocks");
        out.push(Read {
            table: table.to_owned(),
            through: through(node),
            blocks: blocks / number("Actual Loops"),
        });
    }
    for child in node["Plans"].as_array().into_iter().flatten() {
        table_reads(child, tables, out);
    }
}

/// The tables whose reads an Erase Episode makes by the Node or Edge, or by
/// the Episode.
const NODE_TABLES: [&str; 5] = [
    "statement",
    "bound_statement",
    "contribution",
    "version",
    "community_member",
];

/// The shared blocks a read may touch each time it runs: the pages from an
/// index's root to one leaf, its metapage, and the next leaf when the key ends
/// one. A read of the whole Scope, or of the whole Tenant's part of an index,
/// touches tens or hundreds.
const PROBE_BLOCKS: f64 = 6.0;

/// The same for a history guard, which looks up the three Nodes and Edges the
/// Episode touched in one read: a descent for each, and the pages of their
/// rows.
const GUARD_BLOCKS: f64 = 16.0;

/// Each read the test follows, as the check it belongs to, its table and the
/// index it goes through.
const EXPECTED_READS: [(&str, &str, &str); 31] = [
    ("read of what a reached Node reaches", "edge", "edge_pkey"),
    ("read of what a reached Node reaches", "node", "node_pkey"),
    (
        "read of what a reached Node reaches",
        "summary",
        "summary_node",
    ),
    (
        "read of the names a Node holds",
        "version",
        "version_versioned",
    ),
    (
        "read of the Edges of a reached Node",
        "edge",
        "edge_source and edge_target",
    ),
    (
        "read of the Sentences a lost name reaches",
        "edge",
        "edge_pkey",
    ),
    (
        "read of the Sentences a lost name reaches",
        "version",
        "version_no_overlap",
    ),
    (
        "read of the Sentences a lost name reaches",
        "sentence",
        "sentence_pkey",
    ),
    (
        "read of the Communities an erased Edge reaches",
        "community_member",
        "community_member_node",
    ),
    (
        "read of the Communities an erased Edge reaches",
        "node",
        "node_pkey",
    ),
    ("foreign key check", "statement", "statement_node"),
    ("foreign key check", "statement", "statement_edge"),
    (
        "foreign key check",
        "bound_statement",
        "bound_statement_node",
    ),
    (
        "foreign key check",
        "bound_statement",
        "bound_statement_edge",
    ),
    (
        "probe before a Node is deleted",
        "statement",
        "statement_node",
    ),
    (
        "probe before a Node is deleted",
        "bound_statement",
        "bound_statement_node",
    ),
    (
        "probe before a Node is deleted",
        "contribution",
        "contribution_node",
    ),
    ("probe before a Node is deleted", "version", "version_as_of"),
    (
        "probe before a Node is deleted",
        "community_member",
        "community_member_node",
    ),
    (
        "probe before an Edge is deleted",
        "statement",
        "statement_edge",
    ),
    (
        "probe before an Edge is deleted",
        "bound_statement",
        "bound_statement_edge",
    ),
    (
        "probe before an Edge is deleted",
        "contribution",
        "contribution_edge",
    ),
    (
        "probe before an Edge is deleted",
        "version",
        "version_edge_as_of",
    ),
    ("history guard", "contribution", "contribution_versioned"),
    ("history guard", "version", "version_no_overlap"),
    (
        "history guard",
        "bound_statement",
        "bound_statement_versioned",
    ),
    (
        "delete of the Episode's bound statements",
        "bound_statement",
        "bound_statement_episode",
    ),
    (
        "delete of the Episode's bound statements",
        "bound_statement",
        "bound_statement_contribution",
    ),
    (
        "delete of the Episode's bound statements",
        "contribution",
        "contribution_episode",
    ),
    (
        "delete of a Retraction's statement",
        "statement",
        "statement_pkey",
    ),
    (
        "reset of statements that name a Version",
        "statement",
        "statement_versioned",
    ),
];

/// What an Erase Episode's reads of a Node's or an Edge's rows go through
/// (#301, #377), on analyzed tables that hold 10,000 rows of each kind.
#[tokio::test]
async fn an_erasures_reads_of_a_node_or_an_edge_go_through_an_index() {
    let w = World::new().await;
    // Enough rows of other Nodes and Edges that a read of the whole Scope
    // costs hundreds of blocks, and a read of the Tenant's part of an index
    // tens.
    load_other_rows(&w, 5_000).await;
    let e = w.episode(support::utc(2024, 1, 1), None).await;
    let r = w.episode(support::utc(2024, 2, 1), None).await;
    // Two Nodes and an Edge that only `e` holds, so its Erasure deletes all
    // three.
    let plan = json!({ "plan": "basic" });
    let account = w.node("account", e, ValidTime::UNKNOWN, plan).await;
    let name = json!({ "name": "Acme" });
    let company = w.node("company", e, ValidTime::UNKNOWN, name).await;
    let share = json!({ "share": 100 });
    w.edge(account, company, e, ValidTime::UNKNOWN, share).await;
    // Another Episode's Edge to the company, with a Sentence, which the loss
    // of the company's name reaches.
    let plan = json!({ "plan": "pro" });
    let owner = w.node("account", r, ValidTime::UNKNOWN, plan).await;
    let share = json!({ "share": 5 });
    let owns = w.edge(owner, company, r, ValidTime::UNKNOWN, share).await;
    let sentence = w.current_edge_version(owns, support::utc(2024, 3, 1)).await;
    w.store_sentence(sentence, "an account owns Acme").await;
    // A Retraction by another Episode of a Version only `e` supplied, which
    // the Erasure deletes with the statement that records it.
    let version = w.read(account, support::utc(2024, 1, 1)).await.unwrap().id;
    let retraction = Retraction {
        episode: r,
        version,
    };
    w.caller()
        .retract_node_version(w.tenant, account, &retraction)
        .await
        .unwrap();
    // The planner's statistics cover the Nodes and Edge under test too.
    w.db.admin().await.batch_execute("analyze").await.unwrap();

    let plans = plans::of_rolled_back_write(
        &w.db.name,
        &w.claims(),
        "select from gnomon.erase_episode($1, $2)",
        &[(&w.tenant.0, Type::UUID), (&e.0, Type::UUID)],
    )
    .await;

    let mut checks = BTreeSet::new();
    for plan in &plans {
        let text = plan["explain"]["Query Text"].as_str().unwrap();
        // The foreign keys on a Node or an Edge. An Erasure also checks those
        // on an Episode and a Contribution, which this test leaves out. Nor
        // does it follow the foreign key checks on Contributions, Versions
        // and Community members: each gives the Scope, which their indexes
        // have always led with.
        let of_node_or_edge = text.contains("\"node_id\"") || text.contains("\"edge_id\"");
        let (check, tables, blocks): (_, &[&str], f64) = if text.contains("FOR KEY SHARE")
            && of_node_or_edge
        {
            (
                "foreign key check",
                &["statement", "bound_statement"],
                PROBE_BLOCKS,
            )
        } else if text.contains("select e.id from gnomon.edge e") && text.contains("not exists") {
            // The Edges nothing is left of, found before they are deleted.
            (
                "probe before an Edge is deleted",
                &NODE_TABLES,
                PROBE_BLOCKS,
            )
        } else if text.contains("v_nodes")
            && (text.contains("from gnomon.community_member m")
                || text.contains("select distinct n.scope from gnomon.node n"))
        {
            // The Communities, and the Scopes of the Nodes, which that read
            // names. One descent for each end of the erased Edge.
            (
                "read of the Communities an erased Edge reaches",
                &["community_member", "node"],
                GUARD_BLOCKS,
            )
        } else if text.contains("v.props ->> 'name'") && text.contains("v.scope = p_scope") {
            // One descent for each of the Nodes and Edges the Episode
            // touched.
            ("read of the names a Node holds", &["version"], GUARD_BLOCKS)
        } else if (text.contains("gnomon.edge e")
            && (text.contains("array_agg(x.id)") || text.contains("array_agg(x.scope)")))
            || (text.contains("gnomon.summary s") && text.contains("array_agg(distinct s.scope)"))
        {
            // The ends of the Edges that join a reached Node, the Scopes of
            // what an Erasure of them writes to, and the Summaries it
            // deletes.
            (
                "read of what a reached Node reaches",
                &["edge", "node", "summary"],
                GUARD_BLOCKS,
            )
        } else if text.contains("e.source_id = any(p_nodes)") {
            (
                "read of the Edges of a reached Node",
                &["edge"],
                GUARD_BLOCKS,
            )
        } else if text.contains("join gnomon.sentence s") {
            (
                "read of the Sentences a lost name reaches",
                &["edge", "version", "sentence"],
                GUARD_BLOCKS,
            )
        } else if text.contains("delete from gnomon.node n") {
            ("probe before a Node is deleted", &NODE_TABLES, PROBE_BLOCKS)
        } else if text.contains("versioned_id = any(v_touched)") {
            // One descent for each of the three Nodes and Edges the
            // Episode touched, and the pages of their rows.
            ("history guard", &NODE_TABLES, GUARD_BLOCKS)
        } else if text.contains("delete from gnomon.bound_statement b")
            && text.contains("p_episode_id")
        {
            (
                "delete of the Episode's bound statements",
                &NODE_TABLES,
                PROBE_BLOCKS,
            )
        } else if text.contains("delete from gnomon.statement s") && text.contains("v_retractions")
        {
            (
                "delete of a Retraction's statement",
                &NODE_TABLES,
                PROBE_BLOCKS,
            )
        } else if text.contains("update gnomon.statement s set version_id = null") {
            (
                "reset of statements that name a Version",
                &NODE_TABLES,
                PROBE_BLOCKS,
            )
        } else {
            continue;
        };
        let mut reads = vec![];
        table_reads(&plan["explain"]["Plan"], tables, &mut reads);
        for read in reads {
            assert!(
                read.blocks <= blocks,
                "a {check} through {} touched {} blocks of {}: {plan:#}",
                read.through,
                read.blocks,
                read.table,
            );
            checks.insert((check, read.table, read.through));
        }
    }
    let expected: BTreeSet<_> = EXPECTED_READS
        .map(|(check, table, index)| (check, table.to_owned(), index.to_owned()))
        .into();
    assert_eq!(checks, expected, "{plans:#?}");
}

/// The shared blocks a delete of one table's rows may touch when it deletes
/// those of three Nodes and Edges: a descent for each and the pages of their
/// rows. A scan of the table, which at 10,000 rows is over two hundred blocks,
/// fails it.
const DELETE_BLOCKS: f64 = 24.0;

/// What an Erase Node, an Erase Edge and an Erase Scope read to delete the
/// statements, bound statements and Contributions of the Nodes and Edges they
/// erase (#409), on analyzed tables that hold 10,000 rows of each kind of
/// other Nodes and Edges. The IDs they delete may lie in several Scopes, so
/// the deletes cannot name one.
#[tokio::test]
async fn an_erasures_deletes_of_a_nodes_or_an_edges_rows_go_through_an_index() {
    let w = World::new().await;
    load_other_rows(&w, 5_000).await;
    let e = w.episode(support::utc(2024, 1, 1), None).await;
    let account = w
        .node("account", e, ValidTime::UNKNOWN, json!({ "plan": "basic" }))
        .await;
    let company = w
        .node("company", e, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;
    let share = w
        .edge(
            account,
            company,
            e,
            ValidTime::UNKNOWN,
            json!({ "share": 100 }),
        )
        .await;
    // A Scope of its own that holds little, to erase whole.
    let other = "billing";
    let other_episode = w
        .episode_in(other, support::utc(2024, 1, 1), "an account")
        .await;
    let a = w
        .node_in(other, "account", other_episode, json!({ "plan": "basic" }))
        .await;
    let b = w
        .node_in(other, "company", other_episode, json!({ "name": "Acme" }))
        .await;
    w.edge_in(other, a, b, other_episode, json!({ "share": 100 }))
        .await;
    // An Edge of that Scope that joins a Node of the first, so that erasing
    // the Node deletes rows in two Scopes.
    w.edge_in(other, account, b, other_episode, json!({ "share": 50 }))
        .await;
    w.db.admin().await.batch_execute("analyze").await.unwrap();
    let other_claims = json!({
        "role": "gnomon_worker",
        "app_metadata": { "tenant_id": w.tenant.0.to_string(), "scopes": [other] }
    })
    .to_string();

    let mut deletes = BTreeSet::new();
    for (erasure, claims, sql, id) in [
        (
            "Erase Node",
            w.claims(),
            "select from gnomon.erase_node($1, $2)",
            (&account.0 as &(dyn ToSql + Sync), Type::UUID),
        ),
        (
            "Erase Edge",
            w.claims(),
            "select from gnomon.erase_edge($1, $2)",
            (&share.0 as &(dyn ToSql + Sync), Type::UUID),
        ),
        (
            "Erase Scope",
            other_claims,
            "select from gnomon.erase_scope($1, $2)",
            (&other as &(dyn ToSql + Sync), Type::TEXT),
        ),
    ] {
        let tenant = (&w.tenant.0 as &(dyn ToSql + Sync), Type::UUID);
        let plans = plans::of_rolled_back_write(&w.db.name, &claims, sql, &[tenant, id]).await;
        for plan in &plans {
            let text = plan["explain"]["Query Text"].as_str().unwrap();
            if !text.contains("p_ids") {
                continue;
            }
            for table in ["statement", "bound_statement", "contribution"] {
                if !text.contains(&format!("delete from gnomon.{table} ")) {
                    continue;
                }
                let mut reads = vec![];
                table_reads(&plan["explain"]["Plan"], &[table], &mut reads);
                for read in reads {
                    assert!(
                        read.blocks <= DELETE_BLOCKS,
                        "{erasure}'s delete of {table} through {} touched {} blocks: {plan:#}",
                        read.through,
                        read.blocks,
                    );
                    // The Scope an Erase Scope erases holds a few rows, so the
                    // planner may use any index that leads with it. The
                    // bound on the blocks is what fails a scan of the table.
                    let through = if erasure == "Erase Scope" {
                        "an index".to_owned()
                    } else {
                        read.through
                    };
                    deletes.insert((erasure, read.table, through));
                }
            }
        }
    }
    let expected: BTreeSet<_> = [
        ("Erase Node", "statement", "statement_versioned"),
        ("Erase Node", "bound_statement", "bound_statement_versioned"),
        ("Erase Node", "contribution", "contribution_versioned"),
        ("Erase Edge", "statement", "statement_versioned"),
        ("Erase Edge", "bound_statement", "bound_statement_versioned"),
        ("Erase Edge", "contribution", "contribution_versioned"),
        ("Erase Scope", "statement", "an index"),
        ("Erase Scope", "bound_statement", "an index"),
        ("Erase Scope", "contribution", "an index"),
    ]
    .map(|(erasure, table, index)| (erasure, table.to_owned(), index.to_owned()))
    .into();
    assert_eq!(deletes, expected);
}

/// What `gnomon.list_statements` reads to find the bounds a statement
/// borrowed, the end of an End of validity (#622) and either bound of a
/// Correction (#624): the statement's Contributions by `contribution_statement`,
/// their bound statements by `bound_statement_contribution` and the Episode
/// Retractions of their Episodes by primary key, each a probe of a few blocks,
/// with and without nested loops, on analyzed tables that hold 10,000 rows of
/// each kind of other Nodes and Edges. Under row-level security the planner
/// can misjudge row counts, and a scan of any of the three touches over ninety
/// blocks (CODING_STANDARDS.md, ADR-0010).
#[tokio::test]
async fn list_statements_reads_borrowed_bounds_by_keyed_probes() {
    let w = World::new().await;
    load_other_rows(&w, 5_000).await;
    // `contribution_statement` holds only the Contributions of a statement,
    // so the other Contributions name the other statements.
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute(
        "set local session_replication_role = replica;
         update gnomon.contribution c set statement_id = s.id
           from gnomon.statement s
           where s.tenant_id = c.tenant_id and s.versioned_id = c.versioned_id
             and c.statement_id is null;
         insert into gnomon.episode_retraction (tenant_id, scope, episode_id)
         select tenant_id, scope, episode_id from gnomon.bound_statement;",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let writer = w.episode(support::utc(2024, 1, 1), None).await;
    let ender = w.episode(support::utc(2024, 6, 1), None).await;
    let vt = ValidTime {
        from: Bound::At(support::utc(2024, 1, 1)),
        to: Bound::At(support::utc(2025, 1, 1)),
    };
    let account = w
        .node("account", writer, vt, json!({ "plan": "basic" }))
        .await;
    w.caller()
        .end_node_validity(
            w.tenant,
            account,
            &EndOfValidity {
                episode: ender,
                at: Bound::At(support::utc(2024, 6, 1)),
            },
        )
        .await
        .unwrap();
    // The ending borrowed its end, which the listing shows.
    let listed = w
        .caller()
        .list_node_statements(w.tenant, account)
        .await
        .unwrap();
    assert_eq!(listed[0].valid_time.to, Bound::At(support::utc(2025, 1, 1)));
    w.db.admin().await.batch_execute("analyze").await.unwrap();

    for settings in ["", "set local enable_nestloop = off"] {
        let plans = plans::of_rolled_back_write_under(
            &w.db.name,
            &w.claims(),
            settings,
            "select count(*) from gnomon.list_statements($1, $2)",
            &[(&w.tenant.0, Type::UUID), (&account.0, Type::UUID)],
        )
        .await;
        let mut seen = BTreeSet::new();
        for plan in &plans {
            let text = plan["explain"]["Query Text"].as_str().unwrap();
            if !text.contains("b.borrowed") {
                continue;
            }
            let mut reads = vec![];
            table_reads(
                &plan["explain"]["Plan"],
                &["contribution", "bound_statement", "episode_retraction"],
                &mut reads,
            );
            for read in reads {
                assert!(
                    read.blocks <= PROBE_BLOCKS,
                    "with {settings:?}, a read of {} through {} touched {} blocks: {plan:#}",
                    read.table,
                    read.through,
                    read.blocks,
                );
                seen.insert((read.table, read.through));
            }
        }
        let expected: BTreeSet<_> = [
            ("contribution", "contribution_statement"),
            ("bound_statement", "bound_statement_contribution"),
            ("episode_retraction", "episode_retraction_pkey"),
        ]
        .map(|(table, index)| (table.to_owned(), index.to_owned()))
        .into();
        assert_eq!(seen, expected, "with {settings:?}: {plans:#?}");
    }
}

/// Every merge looks for the Node's or Edge's Retractions with nothing left to
/// retract (`gnomon.retractions_with_nothing_left`, #623). It reads that Node's
/// statements, the Episodes behind each Retraction and their Episode
/// Retractions by index probes of a few blocks, with and without nested loops,
/// on analyzed tables that hold 10,000 Retractions of other Nodes and Edges,
/// each with an Episode behind it that is retracted.
#[tokio::test]
async fn the_merge_finds_idle_retractions_by_keyed_probes() {
    let w = World::new().await;
    load_other_rows(&w, 5_000).await;
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute(
        "set local session_replication_role = replica;
         insert into gnomon.retracted_version_episode (
           tenant_id, scope, statement_id, episode_id, episode_reference_time,
           episode_recorded_at)
         select tenant_id, scope, id, episode_id, now(), now() from gnomon.statement;
         insert into gnomon.episode_retraction (tenant_id, scope, episode_id)
         select tenant_id, scope, episode_id from gnomon.retracted_version_episode;",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let writer = w.episode(support::utc(2024, 1, 1), None).await;
    let retracting = w.episode(support::utc(2024, 6, 1), None).await;
    let account = w
        .node(
            "account",
            writer,
            ValidTime::UNKNOWN,
            json!({ "plan": "basic" }),
        )
        .await;
    let version = w
        .caller()
        .read_node(w.tenant, account, AsOf::current(support::utc(2024, 3, 1)))
        .await
        .unwrap()
        .unwrap()
        .id;
    w.caller()
        .retract_node_version(
            w.tenant,
            account,
            &Retraction {
                episode: retracting,
                version,
            },
        )
        .await
        .unwrap();
    w.db.admin().await.batch_execute("analyze").await.unwrap();

    for settings in ["", "set local enable_nestloop = off"] {
        let plans = plans::of_rolled_back_write_under(
            &w.db.name,
            &w.claims(),
            settings,
            "select count(*) from gnomon.write_node(
               $1, $2, $3, null, null, null, null, '{\"plan\": \"pro\"}', null)",
            &[
                (&w.tenant.0, Type::UUID),
                (&account.0, Type::UUID),
                (&writer.0, Type::UUID),
            ],
        )
        .await;
        let mut seen = BTreeSet::new();
        for plan in &plans {
            let text = plan["explain"]["Query Text"].as_str().unwrap();
            if !text.contains("s.kind = 'retraction'") {
                continue;
            }
            let mut reads = vec![];
            table_reads(
                &plan["explain"]["Plan"],
                &[
                    "statement",
                    "retracted_version_episode",
                    "episode_retraction",
                ],
                &mut reads,
            );
            for read in reads {
                assert!(
                    read.blocks <= PROBE_BLOCKS,
                    "with {settings:?}, a read of {} through {} touched {} blocks: {plan:#}",
                    read.table,
                    read.through,
                    read.blocks,
                );
                seen.insert((read.table, read.through));
            }
        }
        let expected: BTreeSet<_> = [
            ("statement", "statement_versioned"),
            (
                "retracted_version_episode",
                "retracted_version_episode_pkey",
            ),
            ("episode_retraction", "episode_retraction_pkey"),
        ]
        .map(|(table, index)| (table.to_owned(), index.to_owned()))
        .into();
        assert_eq!(seen, expected, "with {settings:?}: {plans:#?}");
    }
}

/// Every write of a stated bound looks for bounds of the Node or Edge that are
/// borrowed at that instant (`gnomon.supply_borrowed_bound`, #626). It reads
/// that Node's bound statements, the Episode Retractions of their Episodes and
/// that of the writing Episode by index probes of a few blocks, with and
/// without nested loops, on analyzed tables that hold 10,000 bound statements
/// of other Nodes and Edges, each borrowed and of a retracted Episode.
#[tokio::test]
async fn a_write_finds_the_borrowed_bounds_it_supplies_by_keyed_probes() {
    let w = World::new().await;
    load_other_rows(&w, 5_000).await;
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute(
        "set local session_replication_role = replica;
         update gnomon.bound_statement set borrowed = true;
         insert into gnomon.episode_retraction (tenant_id, scope, episode_id)
         select tenant_id, scope, episode_id from gnomon.bound_statement;",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let writer = w.episode(support::utc(2024, 1, 1), None).await;
    let ender = w.episode(support::utc(2024, 6, 1), None).await;
    let later = w.episode(support::utc(2024, 7, 1), None).await;
    let vt = ValidTime {
        from: Bound::At(support::utc(2024, 1, 1)),
        to: Bound::At(support::utc(2025, 1, 1)),
    };
    let account = w
        .node("account", writer, vt, json!({ "plan": "basic" }))
        .await;
    w.caller()
        .end_node_validity(
            w.tenant,
            account,
            &EndOfValidity {
                episode: ender,
                at: Bound::At(support::utc(2024, 6, 1)),
            },
        )
        .await
        .unwrap();
    w.db.admin().await.batch_execute("analyze").await.unwrap();

    for settings in ["", "set local enable_nestloop = off"] {
        // It states the end the ending borrowed, and supplies it.
        let plans = plans::of_rolled_back_write_under(
            &w.db.name,
            &w.claims(),
            settings,
            "select count(*) from gnomon.write_node(
               $1, $2, $3, '2025-01-01', null, null, null, '{\"plan\": \"pro\"}', null)",
            &[
                (&w.tenant.0, Type::UUID),
                (&account.0, Type::UUID),
                (&later.0, Type::UUID),
            ],
        )
        .await;
        let mut seen = BTreeSet::new();
        for plan in &plans {
            let text = plan["explain"]["Query Text"].as_str().unwrap();
            if !text.contains("group by x.contribution_id, x.side") {
                continue;
            }
            let mut reads = vec![];
            table_reads(
                &plan["explain"]["Plan"],
                &["bound_statement", "episode_retraction"],
                &mut reads,
            );
            for read in reads {
                assert!(
                    read.blocks <= PROBE_BLOCKS,
                    "with {settings:?}, a read of {} through {} touched {} blocks: {plan:#}",
                    read.table,
                    read.through,
                    read.blocks,
                );
                seen.insert((read.table, read.through));
            }
        }
        let expected: BTreeSet<_> = [
            ("bound_statement", "bound_statement_versioned"),
            ("episode_retraction", "episode_retraction_pkey"),
        ]
        .map(|(table, index)| (table.to_owned(), index.to_owned()))
        .into();
        assert_eq!(seen, expected, "with {settings:?}: {plans:#?}");
    }
}

/// A write that borrows a bound finds the Episodes that stated it
/// (`gnomon.borrow_bound`, #628) by keyed probes: the Contributions of the
/// Node or Edge it borrows from, their bound statements and the Episode
/// Retractions of the Episodes of either, and before that the Version it
/// names. Each touches a few blocks, with and without nested loops, on
/// analyzed tables that hold 10,000 rows of each kind of other Nodes and
/// Edges, each bound statement borrowed and of a retracted Episode. The write
/// borrows from another Edge, so it also looks the Version up to take that
/// Edge's lock.
#[tokio::test]
async fn a_borrow_finds_its_suppliers_by_keyed_probes() {
    let w = World::new().await;
    load_other_rows(&w, 5_000).await;
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute(
        "set local session_replication_role = replica;
         update gnomon.bound_statement set borrowed = true;
         insert into gnomon.episode_retraction (tenant_id, scope, episode_id)
         select tenant_id, scope, episode_id from gnomon.bound_statement;",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let writer = w.episode(support::utc(2024, 1, 1), None).await;
    let mover = w.episode(support::utc(2024, 6, 1), None).await;
    let later = w.episode(support::utc(2024, 7, 1), None).await;
    let account = w
        .node(
            "account",
            writer,
            ValidTime::UNKNOWN,
            json!({ "name": "one" }),
        )
        .await;
    let company = w
        .node(
            "company",
            writer,
            ValidTime::UNKNOWN,
            json!({ "name": "one" }),
        )
        .await;
    let since = |y| ValidTime::since(support::utc(y, 1, 1));
    let newer = w
        .edge(account, company, writer, since(2024), json!({}))
        .await;
    let older = w
        .edge(account, company, writer, since(2020), json!({}))
        .await;
    let read = async || {
        w.caller()
            .read_edge(w.tenant, newer, AsOf::current(support::utc(2026, 1, 1)))
            .await
            .unwrap()
            .unwrap()
            .id
    };
    // The start of the Edge it borrows from is a bound statement's.
    w.caller()
        .state_edge_bound(
            w.tenant,
            newer,
            &BoundStatement {
                episode: mover,
                version: read().await,
                side: BoundSide::Start,
                bound: Bound::At(support::utc(2025, 1, 1)),
            },
        )
        .await
        .unwrap();
    let borrow = json!({ "to": { "version": read().await.0.to_string(), "side": "from" } });
    w.db.admin().await.batch_execute("analyze").await.unwrap();

    for settings in ["", "set local enable_nestloop = off"] {
        let plans = plans::of_rolled_back_write_under(
            &w.db.name,
            &w.claims(),
            settings,
            "select count(*) from gnomon.write_edge_borrowing(
               $1, $2, $3, '2020-01-01', null, null, null, null, null, $4)",
            &[
                (&w.tenant.0, Type::UUID),
                (&older.0, Type::UUID),
                (&later.0, Type::UUID),
                (&borrow, Type::JSONB),
            ],
        )
        .await;
        let mut seen = BTreeSet::new();
        for plan in &plans {
            let text = plan["explain"]["Query Text"].as_str().unwrap();
            let part = if text.contains("one_each as") {
                "suppliers"
            } else if text.contains("p_borrow ->") {
                "source"
            } else {
                continue;
            };
            let mut reads = vec![];
            table_reads(
                &plan["explain"]["Plan"],
                &[
                    "contribution",
                    "bound_statement",
                    "episode_retraction",
                    "version",
                ],
                &mut reads,
            );
            for read in reads {
                assert!(
                    read.blocks <= PROBE_BLOCKS,
                    "with {settings:?}, the {part} read of {} through {} touched {} blocks: \
                     {plan:#}",
                    read.table,
                    read.through,
                    read.blocks,
                );
                seen.insert((part, read.table, read.through));
            }
        }
        let expected: BTreeSet<_> = [
            ("source", "version", "version_pkey"),
            ("suppliers", "contribution", "contribution_versioned"),
            (
                "suppliers",
                "bound_statement",
                "bound_statement_contribution",
            ),
            ("suppliers", "episode_retraction", "episode_retraction_pkey"),
        ]
        .map(|(part, table, index)| (part, table.to_owned(), index.to_owned()))
        .into();
        assert_eq!(seen, expected, "with {settings:?}");
    }
}

/// Loads `n` Episodes of other Nodes in `w`'s Scope, and a retraction of each,
/// as the superuser with triggers and foreign keys off, as `load_other_rows`
/// does. The Episodes the merge looks up are then among thousands, so a plan
/// that scans the table is not the cheaper one.
async fn load_other_episodes(w: &World, n: i32) {
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute("set local session_replication_role = replica;")
        .await
        .unwrap();
    let scope = support::erasure::SCOPE;
    for insert in [
        "insert into gnomon.episode (tenant_id, scope, id, content, reference_time, authority)
         select $1, $2, gnomon.uuid_v7(), 'another Episode', now(), 0
         from generate_series(1, $3)",
        "insert into gnomon.episode_retraction (tenant_id, scope, episode_id)
         select e.tenant_id, e.scope, e.id from gnomon.episode e
         where e.content = 'another Episode'",
    ] {
        let params: Vec<(&(dyn ToSql + Sync), Type)> = if insert.contains("generate_series") {
            vec![
                (&w.tenant.0, Type::UUID),
                (&scope, Type::TEXT),
                (&n, Type::INT4),
            ]
        } else {
            vec![]
        };
        tx.execute_typed(insert, &params).await.unwrap();
    }
    tx.commit().await.unwrap();
    admin.batch_execute("analyze").await.unwrap();
}

/// What `gnomon.held_bound_groups` reads, which `gnomon.merge_candidates`,
/// `gnomon.contribution_bound` and `gnomon.state_bound_of` call on every
/// write (#576). A Node holds the sequence of #576: three bound statements
/// in two groups, of three Episodes, among thousands of bound statements,
/// Contributions, Episodes and retractions of other Nodes. The bound
/// statements come through the index on the Node's ID, three entries of it,
/// and each statement's Contribution, Episodes and retractions by key, at most
/// one probe for each row it names, so the cost grows with the Node's own
/// bound statements and no table is scanned, though the planner is pushed off
/// nested loops. No timing is asserted.
#[tokio::test]
async fn the_held_groups_of_a_node_read_its_bound_statements_and_what_they_name_by_key() {
    let w = World::new().await;
    w.caller()
        .set_merge_rule(w.tenant, "account", gnomon::MergeRule::Ranked)
        .await
        .unwrap();
    load_other_rows(&w, 5_000).await;
    load_other_episodes(&w, 5_000).await;
    let at = support::utc;
    let first = w.episode(at(2024, 1, 1), Some(0)).await;
    let strong = w.episode(at(2024, 2, 1), Some(5)).await;
    let platinum = w.episode(at(2024, 3, 1), Some(0)).await;
    let middle = w.episode(at(2024, 4, 1), Some(1)).await;
    let node = w
        .node(
            "account",
            first,
            ValidTime::between(at(2024, 1, 1), at(2024, 7, 1)),
            json!({ "plan": "gold" }),
        )
        .await;
    let statement = |episode, version, bound| gnomon::BoundStatement {
        episode,
        version,
        side: gnomon::BoundSide::End,
        bound: gnomon::Bound::At(bound),
    };
    let gold = w.read(node, at(2024, 2, 1)).await.unwrap().id;
    w.caller()
        .state_bound(w.tenant, node, &statement(strong, gold, at(2024, 5, 1)))
        .await
        .unwrap();
    w.write(
        node,
        platinum,
        ValidTime::since(at(2024, 5, 1)),
        json!({ "plan": "platinum" }),
    )
    .await;
    let gold = w.read(node, at(2024, 2, 1)).await.unwrap().id;
    w.caller()
        .state_bound(w.tenant, node, &statement(middle, gold, at(2024, 6, 1)))
        .await
        .unwrap();
    w.db.admin().await.batch_execute("analyze").await.unwrap();

    // The table, the index scans the call makes of it and the entries they
    // read. The statements are 3 rows. Each names a Contribution (3 probes),
    // its own Episode and its Contribution's, and the retraction of each of
    // those (which find none: no Episode of the Node is retracted). Two of the
    // Contributions are of one Episode, whose Authority and retraction the
    // plan looks up once (`Memoize`), so each takes 5 probes and not 6. The
    // second index scan of the statements looks for a borrowed bound on the
    // other side of the one Contribution a statement is taken for (#577), and
    // finds none.
    let expected = [
        ("gnomon.bound_statement", 2, 3),
        ("gnomon.contribution", 3, 3),
        ("gnomon.episode", 5, 5),
        ("gnomon.episode_retraction", 5, 0),
    ];
    // As the role the write functions run as, under the caller's claims.
    let mut client = w.db.admin().await;
    for (table, scans, entries) in expected {
        for setting in support::texts::PLAN_SETTINGS {
            let tx = client.transaction().await.unwrap();
            tx.batch_execute("set local role gnomon_writer")
                .await
                .unwrap();
            tx.query_typed(
                "select set_config('request.jwt.claims', $1, true)",
                &[(&w.claims(), Type::TEXT)],
            )
            .await
            .unwrap();
            if !setting.is_empty() {
                tx.batch_execute(setting).await.unwrap();
            }
            let before = support::texts::reads(&tx, table).await;
            let groups: i64 = tx
                .query_typed(
                    "select count(*) from gnomon.held_bound_groups($1, $2, $3, now())",
                    &[
                        (&w.tenant.0, Type::UUID),
                        (&support::erasure::SCOPE, Type::TEXT),
                        (&node.0, Type::UUID),
                    ],
                )
                .await
                .unwrap()[0]
                .get(0);
            let r = support::texts::reads(&tx, table).await - before;
            tx.rollback().await.unwrap();
            assert_eq!(groups, 1, "with {setting:?}");
            assert_eq!(
                (r.sequential_scans, r.index_scans, r.index_entries),
                (0, scans, entries),
                "with {setting:?}, the call read {table} by {r:?}, where {scans} index scans \
                 reading {entries} entries in all are the plan"
            );
        }
    }
}

/// What `gnomon.kind_merge_rule` reads, which every write of a Node or an Edge
/// calls once. The Kind `team_account` below `account` has changed its rule
/// 1,000 times, and so has `account`, among one change of each of 4,000 other
/// Kinds of the Tenant. The call reads the latest change of each Kind of the
/// lineage by key: one entry each, and none for the root Kind, so its cost does
/// not grow with the changes, though the planner is pushed off nested loops. No
/// timing is asserted.
#[tokio::test]
async fn a_kinds_merge_rule_reads_the_latest_change_of_each_kind_of_its_lineage_by_key() {
    let w = World::new().await;
    w.caller()
        .register_kind(&NewKind {
            tenant: Some(w.tenant),
            name: "team_account".into(),
            of: KindOf::Node,
            parent: Some("account".into()),
            properties: json!({ "type": "object", "properties": {} }),
            search: vec![],
        })
        .await
        .unwrap();
    // The other Kinds are not registered, so the foreign key is off.
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute("set local session_replication_role = replica")
        .await
        .unwrap();
    tx.execute_typed(
        "insert into gnomon.kind_merge (tenant_id, kind, merge_rule)
         select $1, x.kind, case when i % 2 = 0 then 'latest_wins' else 'ranked' end
         from generate_series(1, 4000) i
         cross join lateral (values ('other ' || i), (case when i <= 1000 then 'account' end),
                                    (case when i <= 1000 then 'team_account' end)) x(kind)
         where x.kind is not null",
        &[(&w.tenant.0, Type::UUID)],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    support::texts::vacuum_until_clean(&w.db, "gnomon.kind_merge").await;

    for (setting, r, found) in support::texts::reads_of_call(
        &w,
        "gnomon.kind_merge",
        "select count(*) from gnomon.kind_merge_rule($1, 'team_account') r where r = 'latest_wins'",
        &[(&w.tenant.0, Type::UUID)],
    )
    .await
    {
        assert_eq!(found, 1, "with {setting:?}");
        assert_eq!(
            (r.sequential_scans, r.index_scans, r.index_entries),
            (0, 3, 2),
            "with {setting:?}, the call read gnomon.kind_merge by {r:?}, where one probe for each \
             of the 3 Kinds of the lineage, reading its latest change, is the plan"
        );
    }
}

/// What `gnomon.read_background` reads, which the graph stage of an Episode
/// with a Conversation calls once (#678). The Conversation holds 500 earlier
/// Episodes and 500 later ones, in a Scope with 10,000 Episodes of other Conversations and of
/// none. The call reads the Episode by its key and then, under row-level
/// security, the last 5 entries of `episode_conversation`, one for each
/// Episode it returns, so its cost grows with the limit and not with the
/// Conversation or the Scope. No timing is asserted.
#[tokio::test]
async fn the_background_of_an_episode_is_read_from_the_end_of_its_conversation() {
    let w = World::new().await;
    let mut admin = w.db.admin().await;
    let tx = admin.transaction().await.unwrap();
    tx.batch_execute("set local session_replication_role = replica")
        .await
        .unwrap();
    for insert in [
        "insert into gnomon.episode
           (tenant_id, scope, id, content, reference_time, conversation)
         select $1, $2, gnomon.uuid_v7(), 'elsewhere', '2024-01-01',
                case when i % 2 = 0 then 'thread ' || i end
         from generate_series(1, 10000) i",
        "insert into gnomon.episode
           (tenant_id, scope, id, content, reference_time, conversation)
         select $1, $2, gnomon.uuid_v7(), 'earlier',
                timestamptz '2025-01-01' + i * interval '1 minute', 'here'
         from generate_series(-500, 500) i
         where i <> 0",
    ] {
        tx.execute_typed(
            insert,
            &[
                (&w.tenant.0, Type::UUID),
                (&support::erasure::SCOPE, Type::TEXT),
            ],
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    let episode = w
        .caller()
        .record_episode(&NewEpisode {
            tenant: Some(w.tenant),
            conversation: Some(Conversation::new("here")),
            ..NewEpisode::new(
                Scope::new(support::erasure::SCOPE),
                "the new one",
                support::utc(2025, 1, 1),
            )
        })
        .await
        .unwrap();
    support::texts::vacuum_until_clean(&w.db, "gnomon.episode").await;

    for (setting, r, found) in support::texts::reads_of_call(
        &w,
        "gnomon.episode",
        "select count(*) from gnomon.read_background($1, $2, 5)",
        &[(&w.tenant.0, Type::UUID), (&episode.0, Type::UUID)],
    )
    .await
    {
        assert_eq!(found, 5, "with {setting:?}");
        assert_eq!(
            (r.sequential_scans, r.index_scans, r.index_entries),
            (0, 2, 6),
            "with {setting:?}, the call read gnomon.episode by {r:?}, where the Episode by its \
             key and the last 5 entries of its Conversation are the plan"
        );
    }
}
