//! What more than one module of these tests uses: the callers, the worlds they
//! act in, and the checks on what they are refused.

use crate::support;
use crate::support::TestDb;
use gnomon::{EpisodeId, NewEpisode, Scope, Store, TenantId};
use serde_json::json;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::Type;
use tokio_postgres::{Client, Transaction};
use uuid::Uuid;

pub const USER: &str = "authenticated";

pub const WORKER: &str = "gnomon_worker";

pub fn claims(tenant: Uuid, scopes: &[&str]) -> String {
    json!({ "role": "authenticated", "app_metadata": { "tenant_id": tenant.to_string(), "scopes": scopes } })
        .to_string()
}

/// Opens a transaction as `role` with `claims`, the way a caller would.
pub async fn as_caller<'c>(client: &'c mut Client, role: &str, claims: &str) -> Transaction<'c> {
    let tx = client.transaction().await.unwrap();
    tx.batch_execute(&format!("set local role {role}"))
        .await
        .unwrap();
    tx.query_typed(
        "select set_config('request.jwt.claims', $1, true)",
        &[(&claims, Type::TEXT)],
    )
    .await
    .unwrap();
    tx
}

pub fn assert_refused(result: Result<impl std::fmt::Debug, tokio_postgres::Error>, what: &str) {
    match result {
        Err(e) => assert_eq!(
            e.code(),
            Some(&SqlState::INSUFFICIENT_PRIVILEGE),
            "{what}: expected a privilege or RLS refusal, got {e:?}"
        ),
        Ok(v) => panic!("{what} was allowed: {v:?}"),
    }
}

/// Writes a Community of `members` in `scope` that cites `episode`, and
/// returns its ID. It calls the SQL function, because no gnomon call writes a
/// Community (#802). The function and these tests go in #759.
pub async fn write_community(
    db: &TestDb,
    tenant: Uuid,
    scope: &str,
    members: &[Uuid],
    content: &str,
    episode: Uuid,
) -> Uuid {
    // The count as it stands, read past RLS: a test may have erased before.
    let count: i64 = db
        .admin()
        .await
        .query_typed(
            "select coalesce((select erasures from gnomon.erasure_count
                              where tenant_id = $1 and scope = $2), 0)",
            &[(&tenant, Type::UUID), (&scope, Type::TEXT)],
        )
        .await
        .unwrap()[0]
        .get(0);
    let mut client = db.login().await;
    let tx = as_caller(&mut client, USER, &claims(tenant, &[scope])).await;
    let id = tx
        .query_typed(
            "select gnomon.write_community($1, $2, '{}', null, $3, $4,
                 '2024-06-01T00:00:00Z', array[$5], array[null]::text[],
                 array[null]::text[], $6)",
            &[
                (&tenant, Type::UUID),
                (&scope, Type::TEXT),
                (&members, Type::UUID_ARRAY),
                (&content, Type::TEXT),
                (&episode, Type::UUID),
                (&count, Type::INT8),
            ],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.commit().await.unwrap();
    id
}

/// Two Tenants, each with an Episode in `support` and one in `billing`.
pub struct World {
    pub db: TestDb,
    pub t1: Uuid,
    pub t2: Uuid,
    pub t1_support: Uuid,
    pub t1_billing: Uuid,
    pub t2_support: Uuid,
}

pub async fn world() -> World {
    let db = TestDb::migrated().await;
    let store = Store::connect(&db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let (t1, t2) = (Uuid::new_v4(), Uuid::new_v4());
    let record = |t: Uuid, scope: &str| {
        let store = &store;
        let scope = scope.to_owned();
        async move {
            let EpisodeId(id) = store
                .as_worker(TenantId(t), Scope::new(scope.clone()), None)
                .record_episode(&NewEpisode {
                    tenant: Some(TenantId(t)),
                    ..NewEpisode::new(
                        Scope::new(scope.clone()),
                        format!("{t} {scope}"),
                        "2024-01-01T00:00:00Z".parse().unwrap(),
                    )
                })
                .await
                .unwrap();
            id
        }
    };
    let t1_support = record(t1, "support").await;
    let t1_billing = record(t1, "billing").await;
    let t2_support = record(t2, "support").await;
    record(t2, "billing").await;
    World {
        db,
        t1,
        t2,
        t1_support,
        t1_billing,
        t2_support,
    }
}

pub async fn visible_ids(
    tx: &Transaction<'_>,
    sql: &str,
    params: &[(&(dyn tokio_postgres::types::ToSql + Sync), Type)],
) -> Vec<Uuid> {
    tx.query_typed(sql, params)
        .await
        .unwrap()
        .iter()
        .map(|r| r.get::<_, Uuid>(0))
        .collect()
}

/// The function that finds due work, a definer owned by `gnomon_scheduler`
/// that the worker alone executes (ADR-0060).
pub const DUE_PAIRS: &str = "gnomon.due_pairs()";

/// The functions a caller writes through, each a definer owned by
/// `gnomon_writer` (#81).
pub const WRITERS: &[&str] = &[
    "gnomon.record_episode(uuid,text,text,timestamp with time zone,integer,text,text,boolean,boolean)",
    "gnomon.record_episode_with_id(uuid,text,uuid,text,timestamp with time zone,integer,text,text,boolean,boolean)",
    "gnomon.create_node(uuid,text,text)",
    "gnomon.create_edge(uuid,text,text,uuid,uuid)",
    "gnomon.write_node(uuid,uuid,uuid,timestamp with time zone,text,timestamp with time zone,text,jsonb,jsonb)",
    "gnomon.write_edge(uuid,uuid,uuid,timestamp with time zone,text,timestamp with time zone,text,jsonb,jsonb)",
    "gnomon.write_edge_borrowing(uuid,uuid,uuid,timestamp with time zone,text,timestamp with time zone,text,jsonb,jsonb,jsonb)",
    "gnomon.correct_node(uuid,uuid,uuid,timestamp with time zone,text,timestamp with time zone,text,jsonb,jsonb)",
    "gnomon.correct_edge(uuid,uuid,uuid,timestamp with time zone,text,timestamp with time zone,text,jsonb,jsonb)",
    "gnomon.correct_edge_borrowing(uuid,uuid,uuid,timestamp with time zone,text,timestamp with time zone,text,jsonb,jsonb,jsonb)",
    "gnomon.state_bound(uuid,uuid,uuid,uuid,text,timestamp with time zone,text)",
    "gnomon.state_edge_bound(uuid,uuid,uuid,uuid,text,timestamp with time zone,text)",
    "gnomon.end_validity(uuid,uuid,boolean,uuid,timestamp with time zone,text)",
    "gnomon.retract_version(uuid,uuid,boolean,uuid,uuid)",
    "gnomon.retract_episode(uuid,uuid)",
    "gnomon.stage_pending(uuid,uuid,text,boolean)",
    "gnomon.claim_stage(uuid,uuid,interval,integer,interval,text)",
    "gnomon.schedule_maintain(uuid,interval)",
    "gnomon.claim_maintain(uuid,interval)",
    "gnomon.finish_maintain(uuid,text,uuid,text,interval,interval)",
    "gnomon.count_due(uuid)",
    "gnomon.finish_stage(uuid,uuid,text,uuid,gnomon.stage_status,text,integer,interval)",
    "gnomon.add_stage_usage(uuid,uuid,text,text,integer,bigint,bigint,numeric)",
    "gnomon.write_summary(uuid,text,uuid,text,timestamp with time zone,uuid[],text[],text[],bigint,bigint)",
    "gnomon.write_community(uuid,text,uuid[],uuid,uuid[],text,timestamp with time zone,uuid[],text[],text[],bigint)",
    "gnomon.end_community(uuid,text,uuid)",
    "gnomon.store_embedding(uuid,text,text,real[])",
    "gnomon.store_passage_embedding(uuid,uuid,integer,real[])",
    "gnomon.store_sentence(uuid,uuid,text,bigint)",
    "gnomon.record_gap_failure(uuid,text,text,uuid,text,text)",
    "gnomon.reset_gap_failures(uuid,text,text,uuid,text)",
];

/// The Kinds of `tenant`, counted past RLS.
pub async fn kind_rows(db: &TestDb, tenant: Uuid) -> i64 {
    db.admin()
        .await
        .query_typed(
            "select (select count(*) from gnomon.kind where tenant_id = $1)
                  + (select count(*) from gnomon.kind_rule where tenant_id = $1)",
            &[(&tenant, Type::UUID)],
        )
        .await
        .unwrap()[0]
        .get(0)
}

/// Two Tenants with Episodes as in `world`, and in each Tenant's `support`
/// Scope a Node written twice: once to open a Version and once to close it
/// and open another. All of it is committed.
pub struct Nodes {
    pub w: World,
    pub n1: Uuid,
    /// Tenant one's closed Version and its open one.
    pub closed: Uuid,
    pub open: Uuid,
    pub n2: Uuid,
    pub n2_open: Uuid,
}

pub async fn nodes() -> Nodes {
    let w = world().await;
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let mut made = Vec::new();
    for (t, ep) in [(w.t1, w.t1_support), (w.t2, w.t2_support)] {
        let caller = store.as_worker(TenantId(t), Scope::new("support"), None);
        let patch = |n: &str| {
            gnomon::Patch::new(
                EpisodeId(ep),
                gnomon::ValidTime::UNKNOWN,
                match json!({ "name": n }) {
                    serde_json::Value::Object(m) => m,
                    _ => unreachable!(),
                },
            )
        };
        let (node, first) = caller
            .create_node(
                &gnomon::NewNode {
                    tenant: Some(TenantId(t)),
                    scope: Scope::new("support"),
                    kind: gnomon::ROOT_NODE_KIND.into(),
                },
                &patch("first"),
            )
            .await
            .unwrap();
        let second = caller
            .write_node(TenantId(t), node, &patch("second"))
            .await
            .unwrap();
        made.push((node.0, first.opened[0].0, second.opened[0].0));
    }
    Nodes {
        w,
        n1: made[0].0,
        closed: made[0].1,
        open: made[0].2,
        n2: made[1].0,
        n2_open: made[1].2,
    }
}

const WRITE_NODE: &str =
    "select status from gnomon.write_node($1, $2, $3, null, null, null, null, $4, null)";

pub async fn write_node(
    tx: &Transaction<'_>,
    tenant: Uuid,
    node: Uuid,
    episode: Option<Uuid>,
    values: serde_json::Value,
) -> Result<Vec<tokio_postgres::Row>, tokio_postgres::Error> {
    tx.query_typed(
        WRITE_NODE,
        &[
            (&tenant, Type::UUID),
            (&node, Type::UUID),
            (&episode, Type::UUID),
            (&values, Type::JSONB),
        ],
    )
    .await
}

/// The Version rows of a Node and its Citations, counted past RLS.
pub async fn version_rows(db: &TestDb, node: Uuid) -> (i64, i64) {
    let row = db
        .admin()
        .await
        .query_typed(
            "select (select count(*) from gnomon.version where node_id = $1),
                    (select count(*) from gnomon.citation c join gnomon.version v on v.id = c.version_id
                     where v.node_id = $1)",
            &[(&node, Type::UUID)],
        )
        .await
        .unwrap();
    (row[0].get(0), row[0].get(1))
}

/// Opens a transaction as `gnomon_writer` with `claims`, as a write
/// function runs. No caller may do this: the superuser does it for the test.
pub async fn as_writer<'c>(client: &'c mut Client, claims: &str) -> Transaction<'c> {
    let tx = client.transaction().await.unwrap();
    tx.batch_execute("set local role gnomon_writer")
        .await
        .unwrap();
    tx.query_typed(
        "select set_config('request.jwt.claims', $1, true)",
        &[(&claims, Type::TEXT)],
    )
    .await
    .unwrap();
    tx
}

/// The id of the open transaction `tx`, as text. Reading it assigns the id.
pub async fn own_xid(tx: &Transaction<'_>) -> String {
    tx.query_typed("select pg_current_xact_id()::text", &[])
        .await
        .unwrap()[0]
        .get(0)
}

/// What a restore with pg_dump onto a new cluster leaves: committed rows
/// that carry a transaction mark the new cluster's counter reaches again.
/// The superuser sets it, as only a restore can, and with the triggers off,
/// as `pg_restore --disable-triggers` loads rows.
pub async fn restore_marks(db: &TestDb, sql: &str) {
    db.admin()
        .await
        .batch_execute(&format!("set session_replication_role = replica; {sql}"))
        .await
        .unwrap();
}

/// Every gnomon table with a Tenant, from the catalog.
pub async fn tenant_tables(client: &Client) -> Vec<String> {
    client
        .query_typed(
            "select c.relname::text
             from pg_class c join pg_namespace n on n.oid = c.relnamespace
             where n.nspname = 'gnomon' and c.relkind in ('r', 'p')
               and exists (select from pg_attribute a
                           where a.attrelid = c.oid and a.attname = 'tenant_id'
                             and not a.attisdropped)
             order by 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

/// The Nodes of `nodes`, an Edge in each Tenant's `support` Scope from its
/// Node to itself, written once, and a Node of Tenant one in `billing`.
pub struct Edges {
    pub n: Nodes,
    pub e1: Uuid,
    pub e1_open: Uuid,
    pub e2: Uuid,
    pub billing_node: Uuid,
}

pub async fn edges() -> Edges {
    let n = nodes().await;
    let store = Store::connect(&n.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let mut made = Vec::new();
    for (t, ep, node) in [
        (n.w.t1, n.w.t1_support, n.n1),
        (n.w.t2, n.w.t2_support, n.n2),
    ] {
        let (edge, written) = store
            .as_worker(TenantId(t), Scope::new("support"), None)
            .create_edge(
                &gnomon::NewEdge {
                    tenant: Some(TenantId(t)),
                    scope: Scope::new("support"),
                    kind: gnomon::ROOT_EDGE_KIND.into(),
                    source: gnomon::NodeId(node),
                    target: gnomon::NodeId(node),
                },
                &gnomon::Patch::new(
                    EpisodeId(ep),
                    gnomon::ValidTime::UNKNOWN,
                    Default::default(),
                ),
            )
            .await
            .unwrap();
        made.push((edge.0, written.opened[0].0));
    }
    let (billing_node, _) = store
        .as_worker(TenantId(n.w.t1), Scope::new("billing"), None)
        .create_node(
            &gnomon::NewNode {
                tenant: Some(TenantId(n.w.t1)),
                scope: Scope::new("billing"),
                kind: gnomon::ROOT_NODE_KIND.into(),
            },
            &gnomon::Patch::new(
                EpisodeId(n.w.t1_billing),
                gnomon::ValidTime::UNKNOWN,
                serde_json::from_value(json!({ "name": "billing" })).unwrap(),
            ),
        )
        .await
        .unwrap();
    Edges {
        e1: made[0].0,
        e1_open: made[0].1,
        e2: made[1].0,
        billing_node: billing_node.0,
        n,
    }
}

pub fn assert_invalid_write(
    result: Result<impl std::fmt::Debug, tokio_postgres::Error>,
    message: &str,
) {
    match result {
        Err(e) => {
            assert_eq!(
                e.code().map(|c| c.code()),
                Some(gnomon::INVALID_WRITE),
                "{message}: {e:?}"
            );
            assert_eq!(e.as_db_error().unwrap().message(), message);
        }
        Ok(v) => panic!("allowed, expected {message:?}: {v:?}"),
    }
}

pub const CREATE_EDGE: &str = "select gnomon.create_edge($1, 'support', $2, $3, $4)";

pub const ERASE_EPISODE: &str = "select erased_nodes from gnomon.erase_episode($1, $2)";

/// Every row of every gnomon table, counted past RLS.
pub async fn row_count(db: &TestDb) -> i64 {
    let admin = db.admin().await;
    let mut total = 0;
    for table in tenant_tables(&admin).await {
        total += admin
            .query_typed(&format!("select count(*) from gnomon.{table}"), &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
    }
    total
}

pub const ERASE_NODE: &str = "select erased_nodes from gnomon.erase_node($1, $2)";

/// The Nodes fixture with more of Tenant one's graph: a Node of billing, an
/// Edge of billing that joins only it, an Edge of billing that joins `n1`,
/// and an Edge of Tenant two.
pub struct Graph {
    pub n: Nodes,
    pub billing_node: Uuid,
    pub billing_edge: Uuid,
    pub crossing_edge: Uuid,
    pub t2_edge: Uuid,
}

pub async fn graph() -> Graph {
    let n = nodes().await;
    let store = Store::connect(&n.w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let t1 = TenantId(n.w.t1);
    let both = store.as_user(
        match json!({
            "role": "authenticated",
            "app_metadata": { "tenant_id": n.w.t1.to_string(), "scopes": ["support", "billing"] }
        }) {
            serde_json::Value::Object(m) => m,
            _ => unreachable!(),
        },
    );
    let patch = |episode: Uuid| {
        gnomon::Patch::new(
            EpisodeId(episode),
            gnomon::ValidTime::UNKNOWN,
            serde_json::Map::new(),
        )
    };
    let (billing_node, _) = both
        .create_node(
            &gnomon::NewNode {
                tenant: Some(t1),
                scope: Scope::new("billing"),
                kind: gnomon::ROOT_NODE_KIND.into(),
            },
            &gnomon::Patch::new(
                EpisodeId(n.w.t1_billing),
                gnomon::ValidTime::UNKNOWN,
                match json!({ "name": "billing's" }) {
                    serde_json::Value::Object(m) => m,
                    _ => unreachable!(),
                },
            ),
        )
        .await
        .unwrap();
    let edge = |scope: &'static str, source: Uuid, target: Uuid, episode: Uuid| {
        let both = &both;
        let patch = &patch;
        async move {
            both.create_edge(
                &gnomon::NewEdge {
                    tenant: Some(t1),
                    scope: Scope::new(scope),
                    kind: gnomon::ROOT_EDGE_KIND.into(),
                    source: gnomon::NodeId(source),
                    target: gnomon::NodeId(target),
                },
                &patch(episode),
            )
            .await
            .unwrap()
            .0
            .0
        }
    };
    let billing_edge = edge("billing", billing_node.0, billing_node.0, n.w.t1_billing).await;
    let crossing_edge = edge("billing", billing_node.0, n.n1, n.w.t1_billing).await;
    let t2_edge = store
        .as_worker(TenantId(n.w.t2), Scope::new("support"), None)
        .create_edge(
            &gnomon::NewEdge {
                tenant: Some(TenantId(n.w.t2)),
                scope: Scope::new("support"),
                kind: gnomon::ROOT_EDGE_KIND.into(),
                source: gnomon::NodeId(n.n2),
                target: gnomon::NodeId(n.n2),
            },
            &patch(n.w.t2_support),
        )
        .await
        .unwrap()
        .0
        .0;
    n.w.db.grant_erasure(WORKER).await;
    Graph {
        billing_node: billing_node.0,
        billing_edge,
        crossing_edge,
        t2_edge,
        n,
    }
}

/// Stores an embedding of each text the gap listing of `scope` names.
pub async fn embed_gaps(
    caller: &gnomon::Caller<'_>,
    tenant: Option<TenantId>,
    scope: &str,
    seed: u64,
) {
    let mut rng = support::vectors::Rng::new(seed);
    let scope = Scope::new(scope);
    let page = caller.list_gaps(tenant, &scope, None, 1000).await.unwrap();
    for gap in page.gaps {
        if let gnomon::Gap::Embedding { text_hash, .. } = gap {
            caller
                .store_embedding(tenant, &scope, &text_hash, &rng.unit())
                .await
                .unwrap();
        }
    }
}

/// `world()` with a Node named "zebra" and something of its own in each
/// Tenant's `support` and `billing` Scopes, written through the Store by
/// each Scope's worker.
pub async fn searchable_world() -> World {
    let w = world().await;
    let store = Store::connect(&w.db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let admin = w.db.admin().await;
    for row in admin
        .query_typed("select tenant_id, scope, id from gnomon.episode", &[])
        .await
        .unwrap()
    {
        let (tenant, scope, episode): (Uuid, String, Uuid) = (row.get(0), row.get(1), row.get(2));
        let name = format!("zebra {scope}");
        store
            .as_worker(TenantId(tenant), Scope::new(scope.clone()), None)
            .create_node(
                &gnomon::NewNode {
                    tenant: Some(TenantId(tenant)),
                    scope: Scope::new(scope),
                    kind: gnomon::ROOT_NODE_KIND.into(),
                },
                &gnomon::Patch::new(
                    EpisodeId(episode),
                    gnomon::ValidTime::UNKNOWN,
                    support::erasure::values(json!({ "name": name })),
                ),
            )
            .await
            .unwrap();
    }
    w
}

/// SHA-256 of the UTF-8 bytes of `text` in hex, without the Store's function.
pub async fn sha256(db: &TestDb, text: &str) -> String {
    db.admin()
        .await
        .query_typed(
            "select encode(sha256(convert_to($1, 'UTF8')), 'hex')",
            &[(&text, Type::TEXT)],
        )
        .await
        .unwrap()[0]
        .get(0)
}

/// A unit vector of the embedding dimension, as SQL text.
pub fn sql_vector() -> String {
    let v = support::vectors::Rng::new(5).unit();
    format!(
        "array[{}]::real[]",
        v.iter()
            .map(|x| x.to_string())
            .collect::<Vec<_>>()
            .join(",")
    )
}

/// Fails unless `result` is a refusal: a privilege or RLS refusal, the
/// Store's refusal of an invalid write, or a foreign key.
pub fn assert_refused_write(
    result: Result<impl std::fmt::Debug, tokio_postgres::Error>,
    what: &str,
) {
    match result {
        Err(e) => assert!(
            [
                SqlState::INSUFFICIENT_PRIVILEGE,
                SqlState::from_code(gnomon::INVALID_WRITE),
                SqlState::FOREIGN_KEY_VIOLATION,
            ]
            .iter()
            .any(|c| e.code() == Some(c)),
            "{what}: expected a refusal, got {e:?}"
        ),
        Ok(v) => panic!("{what} was allowed: {v:?}"),
    }
}

/// The tables of the search texts of every source: the rows themselves, with
/// their bits, their token rows and their full vectors.
pub const SEARCH_TEXT_TABLES: &[&str] = &["search_text", "search_token", "embedding"];
