//! PROTOTYPE. The client side of a write, a Retract Episode and an Erasure,
//! under each of the two merges.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio_postgres::types::{FromSql, ToSql, Type};
use tokio_postgres::{Client, Row};
use uuid::Uuid;

use super::merge::{self, At, Bound, Candidate, Claim, Precision, Rows, Taken};
use super::support;

/// A `timestamptz` as Postgres sends it, the infinities included.
#[derive(Clone, Copy)]
pub struct Raw(pub At);

impl<'a> FromSql<'a> for Raw {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Raw, Box<dyn Error + Sync + Send>> {
        Ok(Raw(i64::from_be_bytes(raw.try_into()?)))
    }
    fn accepts(t: &Type) -> bool {
        *t == Type::TIMESTAMPTZ
    }
}

/// The text of `at`, for the JSON the apply call takes.
fn stamp(at: At) -> String {
    match at {
        i64::MIN => "-infinity".into(),
        i64::MAX => "infinity".into(),
        _ => jiff::Timestamp::from_microsecond(at + 946_684_800_000_000)
            .unwrap()
            .to_string(),
    }
}

const PRECISIONS: [&str; 5] = ["unknown", "year", "month", "day", "instant"];

fn precision(text: &str) -> Precision {
    PRECISIONS.iter().position(|p| *p == text).unwrap() as Precision
}

/// Where a taken bound is stored.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TakenIn {
    Row,
    Table,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Merge {
    Sql,
    Rust(TakenIn),
}

#[derive(Default, Clone, Copy)]
pub struct Phases {
    pub total: Duration,
    pub fetch: Duration,
    pub compute: Duration,
    pub apply: Duration,
}

#[derive(Clone)]
struct Held {
    id: Uuid,
    from: At,
    fp: Precision,
    to: At,
    tp: Precision,
    props: Value,
    recorded_from: At,
    recorded_to: At,
}

struct Node {
    scope: String,
    is_edge: bool,
    rows: Rows,
    versions: Vec<Held>,
}

/// Whether a standing Contribution of one of `places` states `at`.
fn supported(at: &str, places: &str) -> String {
    format!(
        "exists (select from gnomon.contribution s
                 where s.tenant_id = c.tenant_id and s.scope = c.scope
                   and s.versioned_id = any ({places})
                   and (s.valid_from = {at} or s.valid_to = {at})
                   and not exists (select from gnomon.episode_retraction r
                                   where r.tenant_id = s.tenant_id
                                     and r.episode_id = s.episode_id))"
    )
}

/// The lookup, only for a row that took a bound there.
fn guarded(at: &str, places: &str) -> String {
    format!(
        "case when {at} is null then false else {} end",
        supported(at, places)
    )
}

/// Reads everything the merge needs of the Nodes and Edges `ids`, in one
/// round trip.
async fn fetch(db: &Client, tenant: Uuid, ids: &[Uuid], taken: TakenIn) -> BTreeMap<Uuid, Node> {
    let taken_columns = match taken {
        TakenIn::Row => format!(
            "c.proto_from_at, c.proto_from_precision, {},
             c.proto_to_at, c.proto_to_precision, {}",
            guarded("c.proto_from_at", "c.proto_from_places"),
            guarded("c.proto_to_at", "c.proto_to_places"),
        ),
        TakenIn::Table => "null::timestamptz, null::text, false,
                           null::timestamptz, null::text, false"
            .into(),
    };
    let claims = format!(
        "select c.versioned_id, c.scope, c.edge_id is not null, c.id, c.episode_id, c.property,
                c.value, c.place, c.valid_from, c.valid_from_precision::text, c.valid_to,
                c.valid_to_precision::text, coalesce(e.authority, 0)::int4,
                c.episode_reference_time, c.episode_recorded_at, c.recorded_at, {taken_columns}
         from gnomon.contribution c
         join gnomon.episode e on e.tenant_id = c.tenant_id and e.id = c.episode_id
         where c.tenant_id = $1 and c.versioned_id = any ($2)
         order by c.versioned_id, c.recorded_at, c.id"
    );
    let table = format!(
        "select c.versioned_id, c.contribution_id, c.side, c.at, c.precision, {}
         from gnomon.proto_taken c
         where c.tenant_id = $1 and c.versioned_id = any ($2)",
        supported("c.at", "c.places")
    );
    let retracted = "select r.episode_id, r.recorded_at from gnomon.episode_retraction r
         where r.tenant_id = $1 and r.episode_id in (
           select c.episode_id from gnomon.contribution c
           where c.tenant_id = $1 and c.versioned_id = any ($2))";
    let versions = "select v.versioned_id, v.id, v.valid_from, v.valid_from_precision::text,
                v.valid_to, v.valid_to_precision::text, v.props, v.recorded_from, v.recorded_to
         from gnomon.version v
         where v.tenant_id = $1 and v.versioned_id = any ($2) and v.recorded_to = 'infinity'";
    let params: [(&(dyn ToSql + Sync), Type); 2] =
        [(&tenant, Type::UUID), (&ids, Type::UUID_ARRAY)];
    let taken_rows = async {
        match taken {
            TakenIn::Row => Ok(vec![]),
            TakenIn::Table => db.query_typed(&table, &params).await,
        }
    };
    let (claims, taken_rows, retracted, versions) = tokio::try_join!(
        db.query_typed(&claims, &params),
        taken_rows,
        db.query_typed(retracted, &params),
        db.query_typed(versions, &params),
    )
    .unwrap();

    let mut nodes: BTreeMap<Uuid, Node> = BTreeMap::new();
    let mut at: HashMap<i64, (Uuid, usize)> = HashMap::new();
    for r in &claims {
        let id: Uuid = r.get(0);
        let node = nodes.entry(id).or_insert_with(|| Node {
            scope: r.get(1),
            is_edge: r.get(2),
            rows: Rows::default(),
            versions: vec![],
        });
        let bound = |r: &Row, i: usize| Bound {
            at: r.get::<_, Raw>(i).0,
            precision: precision(r.get(i + 1)),
        };
        let read_taken = |i: usize| {
            r.get::<_, Option<Raw>>(i).map(|a| Taken {
                bound: Bound {
                    at: a.0,
                    precision: precision(r.get(i + 1)),
                },
                supported: r.get(i + 2),
                lapsed: None,
            })
        };
        at.insert(r.get(3), (id, node.rows.claims.len()));
        node.rows.claims.push(Claim {
            id: r.get(3),
            episode: r.get(4),
            property: r.get(5),
            value: r.get(6),
            place: r.get(7),
            from: bound(r, 8),
            to: bound(r, 10),
            taken: [read_taken(16), read_taken(19)],
            authority: r.get(12),
            reference: r.get::<_, Raw>(13).0,
            episode_recorded: r.get::<_, Raw>(14).0,
            recorded: r.get::<_, Raw>(15).0,
        });
    }
    for r in &taken_rows {
        let (id, i) = at[&r.get::<_, i64>(1)];
        let side = usize::from(r.get::<_, &str>(2) != "from");
        nodes.get_mut(&id).unwrap().rows.claims[i].taken[side] = Some(Taken {
            bound: Bound {
                at: r.get::<_, Raw>(3).0,
                precision: precision(r.get(4)),
            },
            supported: r.get(5),
            lapsed: None,
        });
    }
    let retracted: HashMap<Uuid, At> = retracted
        .iter()
        .map(|r| (r.get(0), r.get::<_, Raw>(1).0))
        .collect();
    for node in nodes.values_mut() {
        node.rows.retracted = retracted.clone();
    }
    for r in &versions {
        nodes.get_mut(&r.get(0)).unwrap().versions.push(Held {
            id: r.get(1),
            from: r.get::<_, Raw>(2).0,
            fp: precision(r.get(3)),
            to: r.get::<_, Raw>(4).0,
            tp: precision(r.get(5)),
            props: r.get(6),
            recorded_from: r.get::<_, Raw>(7).0,
            recorded_to: r.get::<_, Raw>(8).0,
        });
    }
    nodes
}

/// What one step's merge changes.
struct Diff {
    stale: Vec<Uuid>,
    /// Versions to insert.
    opened: Vec<Held>,
    /// The Citations to add, with their Version.
    cites: Vec<(Uuid, merge::Cite)>,
}

/// `gnomon.merge_versions` after its lock: the window, the candidates and the
/// difference from the open Versions.
fn step_diff(node: &Node, open: &[&Held], step: At, window: (At, At)) -> Diff {
    let touching = |v: &&&Held| v.from <= window.1 && v.to >= window.0;
    let w0 = open
        .iter()
        .filter(touching)
        .map(|v| v.from)
        .fold(window.0, At::min);
    let w1 = open
        .iter()
        .filter(touching)
        .map(|v| v.to)
        .fold(window.1, At::max);
    let candidates = merge::merge(&node.rows, step, (w0, w1), node.is_edge);
    let starts: HashMap<At, Precision> = open.iter().map(|v| (v.from, v.fp)).collect();
    let ends: HashMap<At, Precision> = open.iter().map(|v| (v.to, v.tp)).collect();
    let mut standing: HashMap<(At, At), &Held> = open
        .iter()
        .filter(|v| v.from >= w0 && v.to <= w1)
        .map(|v| ((v.from, v.to), *v))
        .collect();
    let mut diff = Diff {
        stale: vec![],
        opened: vec![],
        cites: vec![],
    };
    for c in candidates {
        let Candidate {
            from,
            from_precision,
            to,
            to_precision,
            props,
            cites,
        } = c;
        let fp = from_precision
            .or_else(|| starts.get(&from).copied())
            .unwrap_or(if from == i64::MIN { 0 } else { 4 });
        let tp = to_precision
            .or_else(|| ends.get(&to).copied())
            .unwrap_or(if to == i64::MAX { 0 } else { 4 });
        let props = Value::Object(props);
        let kept = standing
            .get(&(from, to))
            .filter(|v| v.fp == fp && v.tp == tp && v.props == props)
            .map(|v| v.id);
        let id = match kept {
            Some(id) => {
                standing.remove(&(from, to));
                diff.cites
                    .extend(cites.into_iter().filter(|c| c.fresh).map(|c| (id, c)));
                continue;
            }
            None => Uuid::new_v4(),
        };
        diff.cites.extend(cites.into_iter().map(|c| (id, c)));
        diff.opened.push(Held {
            id,
            from,
            fp,
            to,
            tp,
            props,
            recorded_from: step,
            recorded_to: i64::MAX,
        });
    }
    diff.stale = standing.values().map(|v| v.id).collect();
    diff
}

fn version_json(node_id: Uuid, node: &Node, v: &Held) -> Value {
    json!({
        "scope": node.scope, "id": v.id,
        "node_id": (!node.is_edge).then_some(node_id),
        "edge_id": node.is_edge.then_some(node_id),
        "props": v.props,
        "valid_from": stamp(v.from), "valid_from_precision": PRECISIONS[v.fp as usize],
        "valid_to": stamp(v.to), "valid_to_precision": PRECISIONS[v.tp as usize],
        "recorded_from": stamp(v.recorded_from), "recorded_to": stamp(v.recorded_to),
    })
}

fn cite_json(node: &Node, version: Uuid, c: &merge::Cite, at: At) -> Value {
    json!({
        "scope": node.scope, "version_id": version, "episode_id": c.episode,
        "property": c.property, "place": c.place,
        "episode_reference_time": stamp(c.reference),
        "episode_recorded_at": stamp(c.episode_recorded),
        "recorded_at": stamp(at),
    })
}

/// One write's merge for each of `ids`, over `window`: fetch, compute, apply.
async fn merge_now(
    db: &Client,
    tenant: Uuid,
    ids: &[Uuid],
    window: (At, At),
    taken: TakenIn,
    phases: &mut Phases,
) {
    let started = Instant::now();
    let (nodes, now) = tokio::join!(
        fetch(db, tenant, ids, taken),
        db.query_typed("select transaction_timestamp()", &[])
    );
    phases.fetch = started.elapsed();
    let now: At = now.unwrap()[0].get::<_, Raw>(0).0;
    let started = Instant::now();
    let (mut stale, mut versions, mut citations) = (vec![], vec![], vec![]);
    for (&id, node) in &nodes {
        let open: Vec<&Held> = node.versions.iter().collect();
        let diff = step_diff(node, &open, now, window);
        stale.extend(diff.stale);
        versions.extend(diff.opened.iter().map(|v| version_json(id, node, v)));
        citations.extend(diff.cites.iter().map(|(v, c)| cite_json(node, *v, c, now)));
    }
    let ops = json!({ "stale": stale, "versions": versions, "citations": citations });
    phases.compute = started.elapsed();
    let started = Instant::now();
    db.query_typed(
        "select gnomon.proto_apply($1, $2)",
        &[(&tenant, Type::UUID), (&ops, Type::JSONB)],
    )
    .await
    .unwrap();
    phases.apply = started.elapsed();
}

pub async fn begin(db: &Client, claims: &str) {
    db.batch_execute("begin isolation level read committed; set local role gnomon_worker")
        .await
        .unwrap();
    db.query_typed(
        "select set_config('request.jwt.claims', $1, true)",
        &[(&claims, Type::TEXT)],
    )
    .await
    .unwrap();
}

pub fn claims(tenant: Uuid) -> String {
    let mut c = support::user(gnomon::TenantId(tenant), &[support::perf::SCOPE]);
    c.insert("role".into(), "gnomon_worker".into());
    Value::Object(c).to_string()
}

pub struct Write {
    pub id: Uuid,
    pub is_edge: bool,
    pub episode: Uuid,
    pub from: Option<jiff::Timestamp>,
    pub to: Option<jiff::Timestamp>,
    pub values: Value,
}

fn raw(t: jiff::Timestamp) -> At {
    t.as_microsecond() - 946_684_800_000_000
}

pub async fn write(db: &Client, tenant: Uuid, merge: Merge, w: &Write) -> Phases {
    let claims = claims(tenant);
    let function = if w.is_edge {
        "write_edge"
    } else {
        "write_node"
    };
    let sql = format!("select status from gnomon.{function}($1, $2, $3, $4, $5, $6, $7, $8, null)");
    let mut phases = Phases::default();
    let started = Instant::now();
    begin(db, &claims).await;
    let fp = w.from.map(|_| "instant");
    let tp = w.to.map(|_| "instant");
    db.query_typed(
        &sql,
        &[
            (&tenant, Type::UUID),
            (&w.id, Type::UUID),
            (&w.episode, Type::UUID),
            (&w.from, Type::TIMESTAMPTZ),
            (&fp, Type::TEXT),
            (&w.to, Type::TIMESTAMPTZ),
            (&tp, Type::TEXT),
            (&w.values, Type::JSONB),
        ],
    )
    .await
    .unwrap();
    if let Merge::Rust(taken) = merge {
        let window = (w.from.map_or(i64::MIN, raw), w.to.map_or(i64::MAX, raw));
        merge_now(db, tenant, &[w.id], window, taken, &mut phases).await;
    }
    db.batch_execute("commit").await.unwrap();
    phases.total = started.elapsed();
    phases
}

pub async fn retract(db: &Client, tenant: Uuid, merge: Merge, episode: Uuid) -> Phases {
    let claims = claims(tenant);
    let mut phases = Phases::default();
    let params: [(&(dyn ToSql + Sync), Type); 2] = [(&tenant, Type::UUID), (&episode, Type::UUID)];
    let started = Instant::now();
    begin(db, &claims).await;
    db.query_typed("select * from gnomon.retract_episode($1, $2)", &params)
        .await
        .unwrap();
    if let Merge::Rust(taken) = merge {
        let ids: Vec<Uuid> = db
            .query_typed(
                "select distinct versioned_id from gnomon.contribution
                 where tenant_id = $1 and episode_id = $2",
                &params,
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        merge_now(db, tenant, &ids, (i64::MIN, i64::MAX), taken, &mut phases).await;
    }
    db.batch_execute("commit").await.unwrap();
    phases.total = started.elapsed();
    phases
}

/// The replay of `gnomon.replay_versions` for every recomputed Node and Edge,
/// from the rows of one fetch.
async fn replay(
    db: &Client,
    tenant: Uuid,
    ids: &[Uuid],
    t0: &HashMap<Uuid, At>,
    taken: TakenIn,
    phases: &mut Phases,
) {
    let started = Instant::now();
    let nodes = fetch(db, tenant, ids, taken).await;
    phases.fetch = started.elapsed();
    let started = Instant::now();
    let (mut closes, mut versions, mut citations) = (vec![], vec![], vec![]);
    for (&id, node) in &nodes {
        let from = t0[&id];
        let mut steps: Vec<At> = node
            .rows
            .claims
            .iter()
            .map(|c| c.recorded)
            .chain(node.rows.retracted.iter().filter_map(|(e, &at)| {
                node.rows
                    .claims
                    .iter()
                    .any(|c| c.episode == *e)
                    .then_some(at)
            }))
            .filter(|&at| at >= from)
            .collect();
        steps.sort_unstable();
        steps.dedup();
        let existed: HashSet<Uuid> = node.versions.iter().map(|v| v.id).collect();
        let mut all: Vec<Held> = node.versions.clone();
        let mut cites: Vec<(Uuid, merge::Cite, At)> = vec![];
        let mut open: Vec<usize> = (0..all.len()).collect();
        for step in steps {
            let held: Vec<&Held> = open.iter().map(|&i| &all[i]).collect();
            let diff = step_diff(node, &held, step, (i64::MIN, i64::MAX));
            let stale: HashSet<Uuid> = diff.stale.into_iter().collect();
            open.retain(|&i| {
                if stale.contains(&all[i].id) {
                    all[i].recorded_to = step;
                    false
                } else {
                    true
                }
            });
            for v in diff.opened {
                open.push(all.len());
                all.push(v);
            }
            cites.extend(diff.cites.into_iter().map(|(v, c)| (v, c, step)));
        }
        for v in &all {
            if !existed.contains(&v.id) {
                versions.push(version_json(id, node, v));
            } else if v.recorded_to != i64::MAX {
                closes.push(json!({ "id": v.id, "recorded_to": stamp(v.recorded_to) }));
            }
        }
        citations.extend(cites.iter().map(|(v, c, at)| cite_json(node, *v, c, *at)));
    }
    let ops = json!({ "closes": closes, "versions": versions, "citations": citations });
    phases.compute = started.elapsed();
    let started = Instant::now();
    db.query_typed(
        "select gnomon.proto_apply_replay($1, $2)",
        &[(&tenant, Type::UUID), (&ops, Type::JSONB)],
    )
    .await
    .unwrap();
    phases.apply = started.elapsed();
}

pub async fn erase(db: &Client, tenant: Uuid, merge: Merge, episode: Uuid) -> Phases {
    let claims = claims(tenant);
    let mut phases = Phases::default();
    let params: [(&(dyn ToSql + Sync), Type); 2] = [(&tenant, Type::UUID), (&episode, Type::UUID)];
    // T0 of each Node and Edge is read from the rows the Erasure deletes, so
    // the prototype reads it before the clock starts. A real one would take it
    // from the plan `erase_episode` already builds.
    begin(db, &claims).await;
    let t0: HashMap<Uuid, At> = db
        .query_typed(
            "select versioned_id, min(recorded_at) from gnomon.contribution
             where tenant_id = $1 and episode_id = $2 group by 1",
            &params,
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get::<_, Raw>(1).0))
        .collect();
    db.batch_execute("commit").await.unwrap();
    let started = Instant::now();
    db.batch_execute("begin isolation level read committed; set local role gnomon_worker; set local statement_timeout = 0")
        .await
        .unwrap();
    db.query_typed(
        "select set_config('request.jwt.claims', $1, true)",
        &[(&claims, Type::TEXT)],
    )
    .await
    .unwrap();
    db.query_typed("select * from gnomon.erase_episode($1, $2)", &params)
        .await
        .unwrap();
    if let Merge::Rust(taken) = merge {
        let ids: Vec<Uuid> = t0.keys().copied().collect();
        replay(db, tenant, &ids, &t0, taken, &mut phases).await;
    }
    db.batch_execute("commit").await.unwrap();
    phases.total = started.elapsed();
    phases
}

/// The whole history of every Node and Edge, without the IDs and Recorded
/// times that differ between two runs.
pub async fn history(db: &Client) -> Vec<String> {
    db.query_typed(
        "with t as (
           select versioned_id, at, dense_rank() over (partition by versioned_id order by at) as n
           from (select versioned_id, recorded_from as at from gnomon.version
                 union select versioned_id, recorded_to from gnomon.version) x
         )
         select concat_ws(' ', v.versioned_id, v.valid_from, v.valid_from_precision, v.valid_to,
                  v.valid_to_precision, v.props, f.n,
                  case when v.recorded_to = 'infinity' then 'open' else u.n::text end,
                  (select string_agg(concat_ws(',', c.episode_id, c.property, c.place,
                            c.recorded_at = v.recorded_from), ';'
                          order by c.episode_id, c.property, c.place)
                   from gnomon.citation c
                   where c.tenant_id = v.tenant_id and c.version_id = v.id))
         from gnomon.version v
         join t f on f.versioned_id = v.versioned_id and f.at = v.recorded_from
         join t u on u.versioned_id = v.versioned_id and u.at = v.recorded_to
         order by 1",
        &[],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| r.get(0))
    .collect()
}
