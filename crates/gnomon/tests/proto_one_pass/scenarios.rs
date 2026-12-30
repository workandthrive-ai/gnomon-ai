//! PROTOTYPE. The data sets and the timed cases.

use std::time::{Duration, Instant};

use gnomon::{
    KindOf, NewEdge, NewEpisode, NewKind, NewNode, Patch, ROOT_NODE_KIND, Scope, ValidTime,
};
use jiff::{SignedDuration, Timestamp};
use serde_json::{Map, Value, json};
use tokio_postgres::types::Type;
use uuid::Uuid;

use super::client::{self, Merge, Phases, TakenIn, Write};
use super::support::{self, TestDb, perf};

use perf::Stats;

const WRITE_VARIANTS: [Merge; 3] = [
    Merge::Sql,
    Merge::Rust(TakenIn::Table),
    Merge::Rust(TakenIn::Row),
];

fn smoke() -> bool {
    std::env::var_os("PROTO_SMOKE").is_some()
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .split(' ')
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

fn day(d: i64) -> Timestamp {
    "2023-01-01T00:00:00Z".parse::<Timestamp>().unwrap() + SignedDuration::from_hours(24 * d)
}

fn values(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        other => panic!("not an object: {other}"),
    }
}

struct Base {
    db: TestDb,
    store: gnomon::Store,
    tenant: gnomon::TenantId,
}

impl Base {
    async fn new() -> Base {
        let db = TestDb::migrated().await;
        db.grant_erasure("gnomon_worker").await;
        db.grant_kind_registration("gnomon_worker").await;
        let store = gnomon::Store::connect(&db.login_url(), &support::connect_options())
            .await
            .unwrap();
        Base {
            db,
            store,
            tenant: support::tenant(),
        }
    }

    fn caller(&self) -> gnomon::Caller<'_> {
        self.store
            .as_worker(self.tenant, Scope::new(perf::SCOPE), None)
    }

    async fn episode(&self, i: i64) -> gnomon::EpisodeId {
        self.caller()
            .record_episode(&NewEpisode {
                tenant: Some(self.tenant),
                scope: Scope::new(perf::SCOPE),
                content: format!("an Episode {i}"),
                reference_time: day(i % 7),
                authority: None,
            })
            .await
            .unwrap()
    }

    async fn patch(&self, i: i64, valid: ValidTime) -> Patch {
        Patch::new(
            self.episode(i).await,
            valid,
            values(json!({ "name": format!("n{}", i % 5), "aliases": [format!("a{}", i % 3)] })),
        )
    }

    async fn create(&self, patch: &Patch) -> gnomon::NodeId {
        let node = NewNode {
            tenant: Some(self.tenant),
            scope: Scope::new(perf::SCOPE),
            kind: ROOT_NODE_KIND.to_owned(),
        };
        self.caller().create_node(&node, patch).await.unwrap().0
    }

    async fn write(&self, node: gnomon::NodeId, patch: &Patch) {
        self.caller()
            .write_node(self.tenant, node, patch)
            .await
            .unwrap();
    }

    fn spread(i: i64, n: i64) -> ValidTime {
        let from = (i * 37 + n * 11) % 330;
        ValidTime::between(day(from), day(from + 10 + (i * 13) % 50))
    }

    /// As the patch suite's `node_with`: two Contributions a write.
    async fn node_with(&self, contributions: usize, n: i64) -> gnomon::NodeId {
        let first = self.patch(0, ValidTime::between(day(0), day(400))).await;
        let node = self.create(&first).await;
        for i in 1..(contributions as i64 / 2) {
            let patch = self.patch(i, Self::spread(i, n)).await;
            self.write(node, &patch).await;
        }
        node
    }

    async fn node_with_versions(&self, versions: i64) -> gnomon::NodeId {
        let named = |i: i64| async move {
            Patch::new(
                self.episode(0).await,
                ValidTime::between(day(i), day(i + 1)),
                values(json!({ "name": format!("v{i}") })),
            )
        };
        let node = self.create(&named(0).await).await;
        for i in 1..versions {
            self.write(node, &named(i).await).await;
        }
        node
    }

    /// An Edge of `contributions` Contributions (`holds` and `role` a write),
    /// every fifth write of which takes its end from a Version of `source`.
    async fn edge_with(
        &self,
        contributions: usize,
        n: i64,
        source: &[Uuid],
        ends: (gnomon::NodeId, gnomon::NodeId),
    ) -> Uuid {
        let role = |i: i64| values(json!({ "role": format!("r{}", i % 5) }));
        let edge = NewEdge {
            tenant: Some(self.tenant),
            scope: Scope::new(perf::SCOPE),
            kind: "linked".to_owned(),
            source: ends.0,
            target: ends.1,
        };
        let first = Patch::new(
            self.episode(0).await,
            ValidTime::between(day(0), day(400)),
            role(0),
        );
        let (edge, _) = self.caller().create_edge(&edge, &first).await.unwrap();
        for i in 1..(contributions as i64 / 2) {
            if i % 5 == 0 {
                self.borrow(edge.0, i, n, source).await;
            } else {
                let patch = Patch::new(self.episode(i).await, Self::spread(i, n), role(i));
                self.caller()
                    .write_edge(self.tenant, edge, &patch)
                    .await
                    .unwrap();
            }
        }
        edge.0
    }

    async fn borrow(&self, edge: Uuid, i: i64, n: i64, source: &[Uuid]) {
        let episode = self.episode(i).await;
        let mut db = self.db.login().await;
        let tx = db.transaction().await.unwrap();
        tx.batch_execute("set local role gnomon_worker")
            .await
            .unwrap();
        tx.query_typed(
            "select set_config('request.jwt.claims', $1, true)",
            &[(&client::claims(self.tenant.0), Type::TEXT)],
        )
        .await
        .unwrap();
        // The source Version `k` ends on day 300 + k, so the start is before it.
        let k = ((i + n) % source.len() as i64) as usize;
        let from = day((i * 37 + n * 11) % 290);
        let borrow = json!({ "to": { "version": source[k], "side": "to" } });
        tx.query_typed(
            "select status from gnomon.write_edge_borrowing(
               $1, $2, $3, $4, 'instant', null, null, $5, null, $6)",
            &[
                (&self.tenant.0, Type::UUID),
                (&edge, Type::UUID),
                (&episode.0, Type::UUID),
                (&from, Type::TIMESTAMPTZ),
                (&json!({ "role": format!("r{}", i % 5) }), Type::JSONB),
                (&borrow, Type::JSONB),
            ],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// A Node whose Versions each end on a day of their own, for Edges to take
    /// an end from.
    async fn source(&self) -> (gnomon::NodeId, Vec<Uuid>) {
        let mut node = None;
        for k in 0..50 {
            let patch = Patch::new(
                self.episode(k).await,
                ValidTime::between(day(299 + k), day(300 + k)),
                values(json!({ "name": format!("s{k}") })),
            );
            match node {
                None => node = Some(self.create(&patch).await),
                Some(n) => self.write(n, &patch).await,
            }
        }
        let node = node.unwrap();
        let versions = self
            .db
            .admin()
            .await
            .query_typed(
                "select id from gnomon.version
                 where node_id = $1 and recorded_to = 'infinity' order by valid_from",
                &[(&node.0, Type::UUID)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        (node, versions)
    }

    /// The SQL Store and the prototype's, as copies of this one.
    async fn split(self) -> (TestDb, TestDb) {
        let Base { db, store, .. } = self;
        drop(store);
        db.admin().await.batch_execute("analyze").await.unwrap();
        let sql = db.proto_clone().await;
        let rust = db.proto_clone().await;
        rust.admin()
            .await
            .batch_execute(include_str!("proto.sql"))
            .await
            .unwrap_or_else(|e| panic!("proto.sql: {e:?}"));
        let taken: i64 = rust
            .admin()
            .await
            .query_typed("select count(*) from gnomon.proto_taken", &[])
            .await
            .unwrap()[0]
            .get(0);
        println!("taken bounds in this data set: {taken}");
        (sql, rust)
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn p50(times: &[Phases], of: impl Fn(&Phases) -> Duration) -> Stats {
    Stats::of(&times.iter().map(of).collect::<Vec<_>>())
}

/// Prints each variant of a case against the SQL merge and the agreed mark.
fn report(case: &str, times: &[(Merge, Vec<Phases>)], erasure: bool) {
    let sql = p50(&times[0].1, |p| p.total);
    println!(
        "CASE {case}: SQL p50 {:.2} ms, p95 {:.2} ms, n = {}, load {}",
        sql.p50,
        sql.p95,
        sql.n,
        load()
    );
    for (merge, t) in &times[1..] {
        let s = p50(t, |p| p.total);
        let ratio = s.p50 / sql.p50;
        let fail = if erasure {
            ratio > 1.25
        } else {
            ratio > 1.5 && s.p50 - sql.p50 > 2.0
        };
        println!(
            "  {merge:?}: p50 {:.2} ms, p95 {:.2} ms, ratio {ratio:.2}, {:+.2} ms, {} \
             (fetch {:.2}, compute {:.2}, apply {:.2})",
            s.p50,
            s.p95,
            s.p50 - sql.p50,
            if fail { "FAIL" } else { "pass" },
            p50(t, |p| p.fetch).p50,
            p50(t, |p| p.compute).p50,
            p50(t, |p| p.apply).p50,
        );
    }
}

async fn same_history(case: &str, dbs: &[TestDb]) {
    let mut first: Option<Vec<String>> = None;
    for db in dbs {
        let history = client::history(&db.admin().await).await;
        match &first {
            None => first = Some(history),
            Some(want) => {
                let differs = want.iter().zip(&history).find(|(a, b)| a != b);
                assert!(
                    want == &history,
                    "{case}: histories differ, {} rows and {}: {differs:?}",
                    want.len(),
                    history.len()
                );
                println!("  history equal: {} Versions", history.len());
            }
        }
    }
}

/// Times each variant on its own copy, one write after another, the order
/// turned each time. The first `warm` writes are discarded.
/// The Episodes of `after` are then retracted, untimed, which recomputes over
/// the whole Valid time what the timed windows left alone, before the
/// histories are compared.
async fn writes(case: &str, base: Base, writes: Vec<Write>, warm: usize, after: Vec<Uuid>) {
    let tenant = base.tenant.0;
    let (sql, rust) = base.split().await;
    let row = rust.proto_clone().await;
    let dbs = [sql, rust, row];
    let mut clients = vec![];
    for db in &dbs {
        db.admin().await.batch_execute("analyze").await.unwrap();
        clients.push(db.login().await);
    }
    let mut times: Vec<(Merge, Vec<Phases>)> =
        WRITE_VARIANTS.iter().map(|&m| (m, vec![])).collect();
    for (i, w) in writes.iter().enumerate() {
        for k in 0..3 {
            let v = (i + k) % 3;
            let took = client::write(&clients[v], tenant, WRITE_VARIANTS[v], w).await;
            if i >= warm {
                times[v].1.push(took);
            }
        }
    }
    report(case, &times, false);
    for &episode in &after {
        for v in 0..3 {
            client::retract(&clients[v], tenant, WRITE_VARIANTS[v], episode).await;
        }
    }
    drop(clients);
    same_history(case, &dbs).await;
}

/// Times a Retract Episode or an Erasure, each run on a fresh copy.
async fn destructive(
    case: &str,
    sql: &TestDb,
    rust: &TestDb,
    tenant: Uuid,
    episode: Uuid,
    erase: bool,
) {
    let runs = if smoke() { 2 } else { 8 };
    let mut times: Vec<(Merge, Vec<Phases>)> = [Merge::Sql, Merge::Rust(TakenIn::Table)]
        .iter()
        .map(|&m| (m, vec![]))
        .collect();
    let mut last = vec![];
    for i in 0..runs {
        last.clear();
        for k in 0..2 {
            let v = (i + k) % 2;
            let db = [sql, rust][v].proto_clone().await;
            let client = db.login().await;
            let took = if erase {
                client::erase(&client, tenant, times[v].0, episode).await
            } else {
                client::retract(&client, tenant, times[v].0, episode).await
            };
            if i > 0 {
                times[v].1.push(took);
            }
            drop(client);
            last.push((v, db));
        }
    }
    report(case, &times, erase);
    last.sort_by_key(|(v, _)| *v);
    let dbs: Vec<TestDb> = last.into_iter().map(|(_, db)| db).collect();
    same_history(case, &dbs).await;
}

fn node_write(node: gnomon::NodeId, patch: &Patch, from: Option<i64>, to: Option<i64>) -> Write {
    Write {
        id: node.0,
        is_edge: false,
        episode: patch.episode.0,
        from: from.map(day),
        to: to.map(day),
        values: Value::Object(patch.values.clone()),
    }
}

struct Sizes {
    nodes: i64,
    per_node: i64,
    warm_nodes: i64,
}

fn sizes() -> Sizes {
    if smoke() {
        Sizes {
            nodes: 2,
            per_node: 2,
            warm_nodes: 1,
        }
    } else {
        Sizes {
            nodes: 20,
            per_node: 3,
            warm_nodes: 3,
        }
    }
}

/// Bounded or open-ended patches on Nodes of `contributions` Contributions.
async fn patches(case: &str, contributions: usize, open_ended: bool) {
    let s = sizes();
    let base = Base::new().await;
    let loading = Instant::now();
    let mut nodes = vec![];
    for n in 0..s.warm_nodes + s.nodes {
        nodes.push(base.node_with(contributions, n).await);
    }
    let mut timed = vec![];
    for round in 0..s.per_node {
        for (n, &node) in nodes.iter().enumerate() {
            let from = (round * 61 + n as i64 * 29) % 330;
            let to = (!open_ended).then_some(from + 14);
            let valid = match to {
                Some(to) => ValidTime::between(day(from), day(to)),
                None => ValidTime::since(day(from)),
            };
            let patch = base.patch(round + 1000, valid).await;
            timed.push(node_write(node, &patch, Some(from), to));
        }
    }
    println!("loaded {case} in {:.0}s", loading.elapsed().as_secs_f64());
    writes(case, base, timed, s.warm_nodes as usize, vec![]).await;
}

async fn rewrite() {
    let (count, versions) = if smoke() { (3, 20) } else { (12, 200) };
    let base = Base::new().await;
    let loading = Instant::now();
    let mut timed = vec![];
    for _ in 0..count {
        let node = base.node_with_versions(versions).await;
        let patch = Patch::new(
            base.episode(1).await,
            ValidTime::since(day(0)),
            values(json!({ "aliases": ["rewritten"] })),
        );
        timed.push(node_write(node, &patch, Some(0), None));
    }
    println!("loaded rewrite in {:.0}s", loading.elapsed().as_secs_f64());
    writes("rewrite every one of 200 Versions", base, timed, 1, vec![]).await;
}

async fn edges(contributions: usize) {
    let s = sizes();
    let base = Base::new().await;
    let loading = Instant::now();
    base.caller()
        .register_kind(&NewKind {
            tenant: Some(base.tenant),
            name: "linked".into(),
            of: KindOf::Edge {
                source: vec![ROOT_NODE_KIND.to_owned()],
                target: vec![ROOT_NODE_KIND.to_owned()],
            },
            parent: None,
            properties: json!({ "type": "object", "properties": { "role": { "type": "string" } } }),
            search: vec![],
        })
        .await
        .unwrap();
    let (_, source) = base.source().await;
    let first = base.patch(0, ValidTime::since(day(0))).await;
    let a = base.create(&first).await;
    let mut edges = vec![];
    for n in 0..s.warm_nodes + s.nodes {
        let first = base.patch(n, ValidTime::since(day(0))).await;
        let b = base.create(&first).await;
        edges.push(base.edge_with(contributions, n, &source, (a, b)).await);
    }
    let mut timed = vec![];
    for round in 0..s.per_node {
        for (n, &edge) in edges.iter().enumerate() {
            let from = (round * 61 + n as i64 * 29) % 330;
            let episode = base.episode(round + 1000).await;
            timed.push(Write {
                id: edge,
                is_edge: true,
                episode: episode.0,
                from: Some(day(from)),
                to: Some(day(from + 14)),
                values: json!({ "role": "timed" }),
            });
        }
    }
    // One timed write's Episode of each Edge.
    let after = timed
        .iter()
        .rev()
        .take(edges.len())
        .map(|w| w.episode)
        .collect();
    println!(
        "loaded Edges of {contributions} in {:.0}s",
        loading.elapsed().as_secs_f64()
    );
    let case =
        format!("bounded on an Edge of {contributions} Contributions, a fifth of writes borrowing");
    writes(&case, base, timed, s.warm_nodes as usize, after).await;
}

/// One Episode that wrote to many Nodes, each written again afterwards.
async fn many_nodes() {
    let nodes_n = if smoke() { 10 } else { 500 };
    let base = Base::new().await;
    let loading = Instant::now();
    let mut nodes = vec![];
    for n in 0..nodes_n {
        nodes.push(base.node_with(4, n).await);
    }
    let target = base.episode(3).await;
    let batch: Vec<(gnomon::NodeId, Patch)> = nodes
        .iter()
        .enumerate()
        .map(|(n, &node)| {
            let valid = Base::spread(7, n as i64);
            let values = values(json!({ "name": "target" }));
            (node, Patch::new(target, valid, values))
        })
        .collect();
    base.caller()
        .write_nodes(base.tenant, &batch)
        .await
        .unwrap();
    for i in 0..4 {
        for (n, &node) in nodes.iter().enumerate() {
            let patch = base.patch(10 + i, Base::spread(10 + i, n as i64)).await;
            base.write(node, &patch).await;
        }
    }
    println!(
        "loaded {nodes_n} Nodes in {:.0}s",
        loading.elapsed().as_secs_f64()
    );
    let tenant = base.tenant.0;
    let (sql, rust) = base.split().await;
    let case = format!("Retract Episode over {nodes_n} Nodes");
    destructive(&case, &sql, &rust, tenant, target.0, false).await;
    let case = format!("Erase Episode over {nodes_n} Nodes");
    destructive(&case, &sql, &rust, tenant, target.0, true).await;
}

/// An early Episode of one Node with a long history, so the replay has many
/// steps.
async fn long_node() {
    let contributions = if smoke() { 20 } else { 500 };
    let base = Base::new().await;
    let first = base.patch(0, ValidTime::between(day(0), day(400))).await;
    let node = base.create(&first).await;
    let mut target = None;
    for i in 1..(contributions / 2) {
        let patch = base.patch(i, Base::spread(i, 1)).await;
        base.write(node, &patch).await;
        if i == 5 {
            target = Some(patch.episode);
        }
    }
    let target = target.unwrap();
    let tenant = base.tenant.0;
    let (sql, rust) = base.split().await;
    let case = format!("Retract an early Episode of a Node of {contributions} Contributions");
    destructive(&case, &sql, &rust, tenant, target.0, false).await;
    let case = format!("Erase an early Episode of a Node of {contributions} Contributions");
    destructive(&case, &sql, &rust, tenant, target.0, true).await;
}

/// What one more advisory lock costs: in a function, and as a statement of its
/// own.
async fn lock_cost() {
    let db = TestDb::migrated().await;
    let client = db.login().await;
    let n = 20_000;
    let started = Instant::now();
    client
        .batch_execute(&format!(
            "do $$ begin for i in 1..{n} loop perform pg_advisory_xact_lock_shared(i % 100); \
             end loop; end $$"
        ))
        .await
        .unwrap();
    let inside = ms(started.elapsed()) / f64::from(n);
    client.batch_execute("begin").await.unwrap();
    let mut times = vec![];
    for i in 0..2000_i64 {
        let started = Instant::now();
        client
            .query_typed(
                "select pg_advisory_xact_lock_shared($1)",
                &[(&i, Type::INT8)],
            )
            .await
            .unwrap();
        times.push(started.elapsed());
    }
    client.batch_execute("commit").await.unwrap();
    println!(
        "LOCK: {:.4} ms a call inside a function; {:.3} ms p50 as its own round trip",
        inside,
        Stats::of(&times).p50
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a prototype's timing run"]
async fn time_the_one_pass_merge() {
    let only = std::env::var("PROTO_ONLY").unwrap_or_default();
    let want = |name: &str| only.is_empty() || only.split(',').any(|o| o == name);
    println!("start load {}", load());
    if want("lock") {
        lock_cost().await;
    }
    if want("small") {
        patches("bounded on a Node of 10 Contributions", 10, false).await;
    }
    if want("long") {
        let c = if smoke() { 20 } else { 500 };
        patches("bounded on a Node of 500 Contributions", c, false).await;
        patches("open-ended on a Node of 500 Contributions", c, true).await;
    }
    if want("rewrite") {
        rewrite().await;
    }
    if want("edge") {
        edges(if smoke() { 30 } else { 500 }).await;
    }
    if want("many") {
        many_nodes().await;
    }
    if want("longnode") {
        long_node().await;
    }
    println!("end load {}", load());
}
