//! No residue across the Pipeline's tables (#46, ADR-0003, ADR-0011, ADR-0013,
//! ADR-0025, ADR-0054). Random Episodes go through `add_episode` with a
//! scripted chat model and embedder, `maintain` writes the Sentences,
//! embeddings, Node Summaries and Community Summaries, and random Erasures
//! follow: of Episodes, Nodes and Edges, and at last of the Scope. After each
//! Erasure, and after the `maintain` that rebuilds what it deleted, an
//! independent check reads every table of the schema from the catalog, past
//! RLS (`support::erasure::assert_no_residue` and `assert_held_nowhere`):
//!
//! - no stage record, usage row, Sentence, search text, token row, name row,
//!   embedding, Summary, Community or failure record names what was erased or
//!   holds a value or a name only an erased Episode stated;
//! - no table but the Episodes' holds a value or a name that the graph held
//!   before an Erasure and no longer does, since Erase Node and Erase Edge
//!   keep the Episodes;
//! - every Sentence, Summary and Community that drew on something the Erasure
//!   removed is gone, and every other is still there;
//! - every Version has a Citation to an Episode that stated its name and its
//!   plan;
//! - no stage record or usage row holds text, only a short code and counts;
//! - the model and the embedder are never given what was erased after the
//!   Erasure, so what `maintain` rebuilds comes from what remains.
//!
//! In every case a name travels. The first Episode calls its account by a
//! name no other Episode states, and the second calls the same account by the
//! name the other Episodes use, for another company. The scripted model
//! judges the two one Node, so the second Episode's Sentence, the Summaries
//! around it and a Community hold a name that Episode never stated. The first
//! Episode is always among those erased, most often first.
//!
//! The suite runs on the same images as the Store's no-residue suite, because
//! it uses the same `TestDb` and `World`.

#![allow(clippy::unwrap_used)]

mod support;

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gnomon::embed::{EmbedError, EmbedFuture, Embedded, Embedder, InputKind};
use gnomon::model::{
    AttemptBudget, ModelClient, ModelFuture, ModelReply, ModelRequest, Models, ReplyUsage,
};
use gnomon::pipeline::{
    AddEpisode, CommunityOutcome, KindBrief, Ontology, Pipeline, SummaryOutcome, Timing,
};
use gnomon::{
    DerivedCitation, EdgeId, EpisodeId, Gap, NewSummary, NodeId, Scope, StageStatus, ValidTime,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use serde_json::{Value, json};
use support::erasure::{Residue, SCOPE, World, assert_held_nowhere, assert_no_residue, at};
use tokio_postgres::Client;
use tokio_postgres::types::{ToSql, Type};
use uuid::Uuid;

const DIM: usize = support::DEFAULT_DIMENSION as usize;
// Lower case, as the search tokens of a text that holds a name are, and none
// is part of another or of a hash, so finding one in a row means the name.
const ACCOUNTS: [&str; 4] = ["ann", "bob", "cyd", "dot"];
const COMPANIES: [&str; 3] = ["alpha", "beta", "gamma"];
/// What holds an Episode's own text, and so may still hold a value that a
/// surviving Episode states.
const KEPT_TEXT: &[&str] = &["episode", "passage", "passage_token"];

/// The value an Episode alone states, so no other row can hold it.
fn marker(n: usize) -> String {
    format!("zqmark{n:02}x")
}

/// The name of an account that Episode `n` alone states.
fn name_of_its_own(account: usize, n: usize) -> String {
    format!("zq{account}n{n:02}x")
}

/// Which account a name is for, whether every Episode states it or only one.
/// A company's name is for itself.
fn account_of(name: &str) -> &str {
    name.strip_prefix("zq")
        .and_then(|rest| rest.chars().next()?.to_digit(10))
        .map_or(name, |account| ACCOUNTS[account as usize])
}

/// An Episode of a case: an account owns a company and has a plan.
#[derive(Debug, Clone)]
struct Said {
    account: usize,
    company: usize,
    day: i8,
    /// Whether it calls its account by a name no other Episode states. Only
    /// the first Episode of an account does, so that name is the Node's.
    own_name: bool,
}

impl Said {
    /// The name the Episode `n` calls its account by.
    fn name(&self, n: usize) -> String {
        if self.own_name {
            name_of_its_own(self.account, n)
        } else {
            ACCOUNTS[self.account].to_owned()
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Erasure {
    /// The Episode at this index of the case.
    Episode(usize),
    /// A Node or an Edge of those left, counted round them in the order of
    /// their names.
    Node(usize),
    Edge(usize),
    Scope,
}

#[derive(Debug, Clone)]
struct Case {
    episodes: Vec<Said>,
    /// The Erasures, in order. One of what is already gone is skipped.
    erasures: Vec<Erasure>,
    /// The Node and the Edge erased after those, before the Scope is.
    node: usize,
    edge: usize,
    /// Whether `maintain` runs after every Erasure, or only once after those
    /// of `erasures`.
    maintain_each: bool,
}

fn said() -> impl Strategy<Value = Said> {
    (
        0..ACCOUNTS.len(),
        0..COMPANIES.len(),
        1..28i8,
        any::<bool>(),
    )
        .prop_map(|(account, company, day, own_name)| Said {
            account,
            company,
            day,
            own_name,
        })
}

fn erasure() -> impl Strategy<Value = Erasure> {
    prop_oneof![
        3 => (0..8usize).prop_map(Erasure::Episode),
        1 => (0..8usize).prop_map(Erasure::Node),
        1 => (0..8usize).prop_map(Erasure::Edge),
    ]
}

fn case() -> impl Strategy<Value = Case> {
    (
        said(),
        // How far on the second Episode's company is from the first's.
        (1..COMPANIES.len(), 1..28i8),
        prop::collection::vec(said(), 1..6),
        prop::collection::vec(erasure(), 0..4),
        // Where among the Erasures the first Episode's falls.
        prop_oneof![3 => Just(0), 1 => 1..4usize],
        (0..8usize, 0..8usize),
        any::<bool>(),
    )
        .prop_map(
            |(first, (step, day), rest, mut erasures, first_at, (node, edge), maintain_each)| {
                let first = Said {
                    own_name: true,
                    ..first
                };
                let second = Said {
                    company: (first.company + step) % COMPANIES.len(),
                    day,
                    own_name: false,
                    ..first
                };
                let mut episodes = vec![first, second];
                for mut said in rest {
                    said.own_name &= episodes.iter().all(|e| e.account != said.account);
                    episodes.push(said);
                }
                for erasure in &mut erasures {
                    if let Erasure::Episode(e) = erasure {
                        *e %= episodes.len();
                    }
                }
                erasures.insert(first_at.min(erasures.len()), Erasure::Episode(0));
                Case {
                    episodes,
                    erasures,
                    node,
                    edge,
                    maintain_each,
                }
            },
        )
}

fn usage(model: &str) -> Option<ReplyUsage> {
    Some(ReplyUsage {
        model: Some(model.to_owned()),
        input_tokens: 120,
        output_tokens: 30,
        cost_usd: Some(0.001),
    })
}

/// The text a request carries after its header, the header being the line
/// that names the data.
fn after<'a>(text: &'a str, header: &str) -> &'a str {
    text.split_once(header)
        .unwrap_or_else(|| panic!("no {header:?} in {text}"))
        .1
}

/// The Episode's content from a prompt: the line that is a JSON string.
fn content_of(text: &str) -> String {
    let line = text.lines().find(|l| l.starts_with('"')).unwrap();
    serde_json::from_str(line).unwrap()
}

/// What the scripted chat model gave and was given, in order.
#[derive(Default)]
struct Log {
    chat: Vec<String>,
    embedded: Vec<String>,
}

type Shared = Arc<Mutex<Log>>;

/// A chat model that reads an Episode written as `account|company|marker`
/// and answers every step of the Pipeline from it, and a Node Summary, a
/// Community Summary or a Sentence from what it is given, so those hold the
/// names it is given. It judges two names of one account one Node.
struct Chat {
    log: Shared,
    /// Erasures to run while calls are under way.
    meanwhile: Meanwhile,
}

/// What a call writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writes {
    Sentences,
    Summary,
    Community,
}

/// The Erasures to run while calls are under way, one a call: the first runs
/// during the next call that writes what it names.
type Meanwhile = Arc<Mutex<VecDeque<(Writes, Arc<World>, EpisodeId)>>>;

impl ModelClient for Chat {
    fn complete<'a>(&'a self, request: &'a ModelRequest) -> ModelFuture<'a> {
        let text = request.messages[0].text.clone();
        self.log.lock().unwrap().chat.push(text.clone());
        let has = |p: &str| request.schema["properties"].get(p).is_some();
        let reply = if has("mentions") {
            let content = content_of(&text);
            let parts: Vec<&str> = content.split('|').collect();
            json!({ "mentions": [
                { "name": parts[0], "kind": "account" },
                { "name": parts[1], "kind": "company" },
            ] })
        } else if has("nodes") {
            let content = content_of(&text);
            let plan = content.split('|').nth(2).unwrap().to_owned();
            let nodes: Vec<Value> = serde_json::from_str(after(&text, "The Nodes:\n")).unwrap();
            json!({ "nodes": nodes.iter()
                .map(|n| json!({ "index": n["index"], "values": { "plan": plan } }))
                .collect::<Vec<_>>() })
        } else if has("edges") {
            let nodes: Vec<Value> = serde_json::from_str(after(&text, "The Nodes:\n")).unwrap();
            let of = |kind: &str| nodes.iter().position(|n| n["kind"] == kind).unwrap();
            json!({ "edges": [{
                "source": of("account"), "target": of("company"), "kind": "owns",
                "valid_from": { "value": "", "precision": "unknown" },
                "valid_to": { "value": "", "precision": "unknown" }
            }] })
        } else if has("judgements") {
            let mentions: Vec<Value> =
                serde_json::from_str(after(&text, "The mentions:\n")).unwrap();
            let judgements: Vec<Value> = mentions
                .iter()
                .filter_map(|m| {
                    let account = account_of(m["name"].as_str().unwrap());
                    let same = m["candidates"].as_array().unwrap().iter().position(|c| {
                        std::iter::once(&c["name"])
                            .chain(c["aliases"].as_array().unwrap())
                            .filter_map(Value::as_str)
                            .any(|name| account_of(name) == account)
                    })?;
                    Some(json!({
                        "mention": m["mention"], "decision": "same", "candidate": same,
                        "confusable": []
                    }))
                })
                .collect();
            json!({ "judgements": judgements })
        } else if has("labels") {
            // Every second Episode ends what it contradicts. The second one
            // does not, so the two Edges of the name that travels both hold.
            let content = content_of(&text);
            let n: usize = content.split('|').nth(2).unwrap()[6..8].parse().unwrap();
            let pairs: Vec<Value> = serde_json::from_str(after(&text, "The pairs:\n")).unwrap();
            let label = if n > 0 && n.is_multiple_of(2) {
                "contradicts_and_ended"
            } else {
                "unrelated"
            };
            json!({ "labels": (0..pairs.len())
                .map(|i| json!({ "pair": i, "label": label }))
                .collect::<Vec<_>>() })
        } else if has("sentences") {
            let data: Value =
                serde_json::from_str(text.split_once('\n').unwrap().1).expect("JSON input");
            json!({ "sentences": data.as_array().unwrap().iter().map(|v| json!({
                "index": v["index"],
                "sentence": format!("{} {} {}", v["source"].as_str().unwrap(),
                    v["edge_kind"].as_str().unwrap(), v["target"].as_str().unwrap())
            })).collect::<Vec<_>>() })
        } else {
            let data: Value =
                serde_json::from_str(text.split_once('\n').unwrap().1).expect("JSON input");
            if data.get("node").is_some() {
                json!({ "summary": format!("Profile {} {}", data["node"], data["sentences"]) })
            } else {
                json!({ "summary": format!("Group {} {}", data["summaries"], data["sentences"]) })
            }
        };
        let mut reply = ModelReply::new(reply.to_string());
        reply.usage = usage("scripted-chat");
        let writes = if has("sentences") {
            Some(Writes::Sentences)
        } else if text.starts_with("The Node, ") {
            Some(Writes::Summary)
        } else if text.starts_with("The Community, ") {
            Some(Writes::Community)
        } else {
            None
        };
        let meanwhile = {
            let mut due = self.meanwhile.lock().unwrap();
            let next = due.front().is_some_and(|(of, ..)| writes == Some(*of));
            next.then(|| due.pop_front()).flatten()
        };
        // The reply was made from the input, so it holds what is erased now.
        Box::pin(async move {
            if let Some((_, w, episode)) = meanwhile {
                w.erase(episode).await;
            }
            Ok(reply)
        })
    }
}

/// An embedder that makes a vector from each text and reports usage.
struct Vectors {
    log: Shared,
}

impl Embedder for Vectors {
    fn max_batch(&self) -> usize {
        50
    }

    fn model_name(&self) -> String {
        "scripted-embedder".to_owned()
    }

    fn embed<'a>(&'a self, texts: &'a [String], _kind: InputKind) -> EmbedFuture<'a> {
        self.log.lock().unwrap().embedded.extend(texts.to_vec());
        Box::pin(async move {
            Ok::<_, EmbedError>(Embedded {
                vectors: texts
                    .iter()
                    .map(|t| {
                        let mut v = vec![0.0; DIM];
                        v[0] = 1.0;
                        v[1] = (t.len() % 17) as f32 / 17.0;
                        v[2] = t.bytes().map(u32::from).sum::<u32>() as f32 / 10_000.0;
                        v
                    })
                    .collect(),
                usage: usage("scripted-embedder"),
            })
        })
    }
}

fn pipeline(log: &Shared) -> Pipeline {
    pipeline_erasing(log, Meanwhile::default())
}

/// [`pipeline`], whose chat model runs the Erasure `meanwhile` holds.
fn pipeline_erasing(log: &Shared, meanwhile: Meanwhile) -> Pipeline {
    let chat = Arc::new(Chat {
        log: log.clone(),
        meanwhile,
    });
    let models = Models::new(chat.clone(), chat).with_budget(AttemptBudget {
        retries: 0,
        first_wait: Duration::ZERO,
        longest_wait: Duration::ZERO,
    });
    let ontology = Ontology {
        node_kinds: vec![
            KindBrief::new("account", "A customer's account"),
            KindBrief::new("company", "A registered company"),
        ],
        edge_kinds: vec![KindBrief::new("owns", "An account owns a company")],
    };
    Pipeline::new(models, ontology)
        .with_timing(Timing {
            stage_deadline: Duration::from_secs(20),
            lease_margin: Duration::from_secs(20),
            poll_interval: Duration::from_millis(20),
            max_attempts: 5,
            retry_for: Duration::ZERO,
            conflict_reruns: 3,
            conflict_backoff: Duration::from_millis(5),
        })
        .with_embedder(Arc::new(Vectors { log: log.clone() }))
}

// The reads below take one admin connection for a case, past RLS, since
// opening one for each read took as long as the reads.

async fn ids(admin: &Client, w: &World, table: &str) -> Vec<Uuid> {
    admin
        .query_typed(
            &format!("select id from gnomon.{table} where tenant_id = $1"),
            &[(&w.tenant.0, Type::UUID)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

async fn count(admin: &Client, sql: &str) -> i64 {
    admin.query_one(sql, &[]).await.unwrap().get(0)
}

/// A Sentence, Summary or Community, current or closed.
#[derive(Debug, Clone, PartialEq)]
struct Text {
    table: String,
    /// The Version of a Sentence, or the Summary's or Community's own ID.
    id: Uuid,
    content: String,
    /// The Nodes whose names or texts its writer was given.
    nodes: Vec<Uuid>,
    /// The Edge of a Sentence's Version.
    edge: Option<Uuid>,
    cites: Vec<Uuid>,
}

/// What an Erasure is checked against, read past RLS on each side of it.
struct Graph {
    texts: Vec<Text>,
    /// The names each Node holds in any Version.
    names: HashSet<(Uuid, String)>,
    /// Every name, Alias and plan any Node Version holds.
    values: HashSet<String>,
    /// Each Edge and the Nodes it joins.
    edges: Vec<(Uuid, Uuid, Uuid)>,
}

async fn graph(admin: &Client, w: &World) -> Graph {
    let tenant: [(&(dyn ToSql + Sync), Type); 1] = [(&w.tenant.0, Type::UUID)];
    let texts = admin
        .query_typed(
            "select 'sentence', v.id, s.sentence, array[e.source_id, e.target_id], e.id,
                    '{}'::uuid[]
             from gnomon.sentence s
             join gnomon.version v on v.tenant_id = s.tenant_id and v.id = s.version_id
             join gnomon.edge e on e.tenant_id = v.tenant_id and e.id = v.edge_id
             where s.tenant_id = $1
             union all
             select 'summary', x.id, x.content, array[x.node_id], null,
                    array(select c.episode_id from gnomon.summary_citation c
                          where c.tenant_id = x.tenant_id and c.summary_id = x.id)
             from gnomon.summary x where x.tenant_id = $1
             union all
             select 'community', x.id, x.content,
                    array(select m.node_id from gnomon.community_member m
                          where m.tenant_id = x.tenant_id and m.community_id = x.id), null,
                    array(select c.episode_id from gnomon.community_citation c
                          where c.tenant_id = x.tenant_id and c.community_id = x.id)
             from gnomon.community x where x.tenant_id = $1",
            &tenant,
        )
        .await
        .unwrap()
        .iter()
        .map(|r| Text {
            table: r.get(0),
            id: r.get(1),
            content: r.get(2),
            nodes: r.get(3),
            edge: r.get(4),
            cites: r.get(5),
        })
        .collect();
    let mut names = HashSet::new();
    let mut values = HashSet::new();
    for r in admin
        .query_typed(
            "select v.node_id, x.property, x.value from gnomon.version v
             cross join lateral (
               select 'name', v.props ->> 'name'
               union all
               select 'plan', v.props ->> 'plan'
               union all
               select 'aliases', a from jsonb_array_elements_text(v.props -> 'aliases') a
             ) x(property, value)
             where v.tenant_id = $1 and v.node_id is not null and x.value is not null",
            &tenant,
        )
        .await
        .unwrap()
    {
        let value: String = r.get(2);
        if r.get::<_, &str>(1) == "name" {
            names.insert((r.get(0), value.clone()));
        }
        values.insert(value);
    }
    let edges = admin
        .query_typed(
            "select id, source_id, target_id from gnomon.edge where tenant_id = $1",
            &tenant,
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect();
    Graph {
        texts,
        names,
        values,
        edges,
    }
}

/// The Nodes, or the Edges, in the order of their names, which a case's
/// writes settle and their IDs do not.
async fn by_name(admin: &Client, w: &World, sql: &str) -> Vec<Uuid> {
    admin
        .query_typed(
            &format!(
                "with label as (
                   select n.id, coalesce(min(coalesce(v.props ->> 'name',
                                                      v.props ->> 'aliases')), '') as name
                   from gnomon.node n
                   left join gnomon.version v on v.tenant_id = n.tenant_id and v.node_id = n.id
                   where n.tenant_id = $1
                   group by n.id)
                 {sql}"
            ),
            &[(&w.tenant.0, Type::UUID)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

const NODES: &str = "select id from label order by name, id";

const EDGES: &str = "select e.id from gnomon.edge e
     join label s on s.id = e.source_id join label t on t.id = e.target_id
     order by s.name, t.name, e.id";

/// How many texts of each sort.
#[derive(Default, Clone, Copy)]
struct Texts {
    sentences: usize,
    summaries: usize,
    communities: usize,
}

impl Texts {
    fn count(&mut self, text: &Text) {
        match text.table.as_str() {
            "sentence" => self.sentences += 1,
            "summary" => self.summaries += 1,
            _ => self.communities += 1,
        }
    }

    fn add(&mut self, other: Texts) {
        self.sentences += other.sentences;
        self.summaries += other.summaries;
        self.communities += other.communities;
    }
}

/// What one Erasure removed, as the graph on each side of it shows.
struct Removed<'a> {
    episodes: &'a [Uuid],
    nodes: &'a [Uuid],
    edges: &'a [Uuid],
    /// The surviving Edges it recomputed.
    recomputed_edges: &'a [Uuid],
}

/// Checks an Erasure against ADR-0054: each text of `before` that drew on
/// something it removed is gone, and each other is still there. Returns how
/// many were left, how many removed, and how many of those held `name`, a
/// name only an erased Episode stated, with nothing but the loss of that name
/// to reach them.
fn assert_reach(
    before: &Graph,
    after: &Graph,
    removed: &Removed<'_>,
    name: Option<&str>,
) -> (Texts, usize, Texts) {
    // The Nodes that are gone or lost a name, their neighbours, and the ends
    // of the Edges the Erasure erased.
    let lost: HashSet<Uuid> = before
        .names
        .difference(&after.names)
        .map(|(node, _)| *node)
        .chain(removed.nodes.iter().copied())
        .collect();
    let mut reached = lost.clone();
    let mut ends: HashSet<Uuid> = HashSet::new();
    for (edge, source, target) in &before.edges {
        if removed.edges.contains(edge) {
            ends.extend([*source, *target]);
        }
        if lost.contains(source) {
            reached.insert(*target);
        }
        if lost.contains(target) {
            reached.insert(*source);
        }
    }
    reached.extend(&ends);

    let mut kept = Texts::default();
    let mut gone = 0;
    let mut travelled = Texts::default();
    for text in &before.texts {
        // A Sentence goes with its Edge, or with a name of one of its ends.
        // A recomputed Edge loses the Sentences of some Versions only. A
        // Summary or a Community goes with a reached Node, or with an Episode
        // it cites. `by_an_edge` is whether it would go with no name lost.
        let (must_go, may_go, by_an_edge) = match text.edge {
            Some(edge) => {
                let erased = removed.edges.contains(&edge);
                let recomputed = removed.recomputed_edges.contains(&edge);
                let lost_a_name = text.nodes.iter().any(|n| lost.contains(n));
                (erased || lost_a_name, recomputed, erased || recomputed)
            }
            None => {
                let cited = text.cites.iter().any(|e| removed.episodes.contains(e));
                (
                    cited || text.nodes.iter().any(|n| reached.contains(n)),
                    false,
                    cited || text.nodes.iter().any(|n| ends.contains(n)),
                )
            }
        };
        let left = after
            .texts
            .iter()
            .find(|t| t.table == text.table && t.id == text.id);
        if must_go {
            assert!(
                left.is_none(),
                "the Erasure left a {} that drew on what it removed: {}",
                text.table,
                text.content
            );
        } else if !may_go {
            assert_eq!(
                left,
                Some(text),
                "the Erasure removed or changed a {} that drew on nothing it removed",
                text.table
            );
            kept.count(text);
        }
        if left.is_none() {
            gone += 1;
        }
        if !by_an_edge && name.is_some_and(|name| text.content.contains(name)) {
            travelled.count(text);
        }
    }
    (kept, gone, travelled)
}

/// How many Erasures of each sort removed a generated text.
#[derive(Default, Clone, Copy)]
struct Erasures {
    episode: usize,
    node: usize,
    edge: usize,
    scope: usize,
}

/// What the tests of a case saw in the tables, to show the case reached them.
#[derive(Default, Clone, Copy)]
struct Reached {
    erasures: Erasures,
    summaries: i64,
    community_summaries: i64,
    sentences: i64,
    embeddings: i64,
    usage_rows: i64,
    stage_records: i64,
    /// Texts that held the first Episode's name before any Erasure, away
    /// from that Episode's own Edge and Summaries.
    carried: Texts,
    /// Texts the Erasures had to leave.
    kept: Texts,
    /// Texts that held a name only an erased Episode stated, and that only
    /// the loss of the name reaches.
    travelled: Texts,
}

/// Checks that hold at any time, whether or not an Erasure just ran.
async fn assert_invariants(admin: &Client) {
    // Every Version has a Citation to an Episode that stated its name and its
    // plan: the Episode's content holds the value.
    for property in ["name", "plan"] {
        let uncited: Vec<String> = admin
            .query_typed(
                &format!(
                    "select v.id::text from gnomon.version v
                     where v.props ->> '{property}' is not null
                       and not exists (
                         select from gnomon.citation c
                         join gnomon.episode e
                           on e.tenant_id = c.tenant_id and e.id = c.episode_id
                         where c.tenant_id = v.tenant_id and c.version_id = v.id
                           and strpos(e.content, v.props ->> '{property}') > 0)"
                ),
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert!(
            uncited.is_empty(),
            "Versions with a {property} no Episode that cites them stated: {uncited:?}"
        );
    }
    // Every Version has some Citation at all, an Edge Version and a bare
    // one included.
    let bare = count(
        admin,
        "select count(*) from gnomon.version v
         where not exists (select from gnomon.citation c
                           where c.tenant_id = v.tenant_id and c.version_id = v.id)",
    )
    .await;
    assert_eq!(bare, 0, "Versions with no Citation");

    // No stage record holds text. Its columns are a stage name, a status,
    // counts, times and an error code, and a usage row is a model name and
    // counts.
    let wide: i64 = admin
        .query_one(
            "select count(*) from gnomon.stage_record
             where stage !~ '^[a-z][a-z0-9_]{0,62}$'
                or coalesce(last_error_code, 'a') !~ '^[a-z][a-z0-9_.]{0,62}$'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(wide, 0);
    let text_columns: Vec<String> = admin
        .query_typed(
            "select c.relname || '.' || a.attname
             from pg_attribute a
             join pg_class c on c.oid = a.attrelid
             join pg_namespace n on n.oid = c.relnamespace
             where n.nspname = 'gnomon' and c.relname in ('stage_record', 'stage_usage')
               and a.attnum > 0 and not a.attisdropped
               and a.atttypid in ('text'::regtype, 'varchar'::regtype, 'jsonb'::regtype,
                                  'json'::regtype)
             order by 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        text_columns,
        [
            "stage_record.last_error_code",
            "stage_record.scope",
            "stage_record.stage",
            "stage_usage.model",
            "stage_usage.scope",
            "stage_usage.stage"
        ],
        "a text column the shape checks of the stage tables do not cover"
    );
    let models: Vec<String> = admin
        .query_typed("select distinct model from gnomon.stage_usage", &[])
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert!(
        models
            .iter()
            .all(|m| m == "scripted-chat" || m == "scripted-embedder"),
        "{models:?}"
    );
}

/// One case: write, derive, erase, derive again, checking after each step.
async fn run(case: &Case) -> Reached {
    let w = World::new().await;
    let admin = w.db.admin().await;
    let log: Shared = Arc::default();
    let pipeline = pipeline(&log);
    let scope = Scope::new(SCOPE);
    let now = at(2025, 1, 1);

    let mut episodes: Vec<EpisodeId> = Vec::new();
    for (i, said) in case.episodes.iter().enumerate() {
        let mut request = AddEpisode::new(
            scope.clone(),
            format!("{}|{}|{}", said.name(i), COMPANIES[said.company], marker(i)),
            at(2024, 1, said.day),
        );
        request.tenant = Some(w.tenant);
        let result = pipeline.add_episode(&w.caller(), request).await.unwrap();
        assert!(result.is_complete(), "{:?}", result.stages);
        episodes.push(result.episode);
    }
    let first = pipeline
        .maintain(&w.caller(), w.tenant, &scope, now)
        .await
        .unwrap();
    assert!(first.failures.is_empty(), "{:?}", first.failures);
    assert_invariants(&admin).await;
    let mut reached = Reached {
        summaries: count(&admin, "select count(*) from gnomon.summary").await,
        community_summaries: count(&admin, "select count(*) from gnomon.community").await,
        sentences: count(
            &admin,
            "select count(*) from gnomon.search_text t
             join gnomon.version v on v.tenant_id = t.tenant_id and v.id = t.version_id
             where v.edge_id is not null",
        )
        .await,
        embeddings: count(&admin, "select count(*) from gnomon.embedding").await,
        usage_rows: count(&admin, "select count(*) from gnomon.stage_usage").await,
        stage_records: count(&admin, "select count(*) from gnomon.stage_record").await,
        ..Reached::default()
    };
    // Where the first Episode's name has travelled: into the Sentences of
    // other Episodes' Edges, into Summaries that do not cite it, and into
    // Communities.
    let travelling = case.episodes[0].name(0);
    let with_company = COMPANIES[case.episodes[1].company];
    for text in graph(&admin, &w).await.texts {
        let elsewhere = match text.table.as_str() {
            "sentence" => text.content.contains(with_company),
            "summary" => !text.cites.contains(&episodes[0].0),
            _ => true,
        };
        if elsewhere && text.content.contains(&travelling) {
            reached.carried.count(&text);
        }
    }

    // The Episodes erased so far, and what the graph has stopped holding.
    let mut erased: Vec<usize> = Vec::new();
    let mut dropped: HashSet<String> = HashSet::new();
    let mut rebuilt_after_those = false;
    let erasures = case.erasures.iter().copied().chain([
        Erasure::Node(case.node),
        Erasure::Edge(case.edge),
        Erasure::Scope,
    ]);
    for (step, erasure) in erasures.enumerate() {
        let before = [
            ids(&admin, &w, "episode").await,
            ids(&admin, &w, "node").await,
            ids(&admin, &w, "edge").await,
            ids(&admin, &w, "version").await,
        ];
        let graph_before = graph(&admin, &w).await;
        let mut recomputed_of: Vec<Uuid> = Vec::new();
        let mut recomputed_edges: Vec<Uuid> = Vec::new();
        let mut name = None;
        let removed_a_text = match erasure {
            Erasure::Episode(e) => {
                if !before[0].contains(&episodes[e].0) {
                    continue;
                }
                let done = w.erase(episodes[e]).await;
                recomputed_edges = done.recomputed_edges.iter().map(|k| k.0).collect();
                recomputed_of = done.recomputed_nodes.iter().map(|n| n.0).collect();
                recomputed_of.extend(&recomputed_edges);
                name = case.episodes[e].own_name.then(|| case.episodes[e].name(e));
                &mut reached.erasures.episode
            }
            Erasure::Node(k) => {
                let nodes = by_name(&admin, &w, NODES).await;
                if nodes.is_empty() {
                    continue;
                }
                w.erase_node(NodeId(nodes[k % nodes.len()])).await;
                &mut reached.erasures.node
            }
            Erasure::Edge(k) => {
                let edges = by_name(&admin, &w, EDGES).await;
                if edges.is_empty() {
                    continue;
                }
                w.erase_edge(EdgeId(edges[k % edges.len()])).await;
                &mut reached.erasures.edge
            }
            Erasure::Scope => {
                w.erase_scope(SCOPE).await;
                &mut reached.erasures.scope
            }
        };
        let after = [
            ids(&admin, &w, "episode").await,
            ids(&admin, &w, "node").await,
            ids(&admin, &w, "edge").await,
            ids(&admin, &w, "version").await,
        ];
        let gone: Vec<Vec<Uuid>> = before
            .iter()
            .zip(&after)
            .map(|(b, a)| b.iter().filter(|id| !a.contains(id)).copied().collect())
            .collect();
        let recomputed: Vec<Uuid> = admin
            .query_typed(
                "select id from gnomon.version
                 where tenant_id = $1 and versioned_id = any($2) and id = any($3)",
                &[
                    (&w.tenant.0, Type::UUID),
                    (&recomputed_of, Type::UUID_ARRAY),
                    (&before[3], Type::UUID_ARRAY),
                ],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        let graph_after = graph(&admin, &w).await;
        let (kept, texts_gone, travelled) = assert_reach(
            &graph_before,
            &graph_after,
            &Removed {
                episodes: &gone[0],
                nodes: &gone[1],
                edges: &gone[2],
                recomputed_edges: &recomputed_edges,
            },
            name.as_deref(),
        );
        *removed_a_text += usize::from(texts_gone > 0);
        reached.kept.add(kept);
        reached.travelled.add(travelled);

        // What only the erased Episodes stated: their values, and the names
        // that were theirs alone.
        erased.extend((0..episodes.len()).filter(|&i| gone[0].contains(&episodes[i].0)));
        let stated: Vec<String> = erased
            .iter()
            .flat_map(|&i| {
                let said = &case.episodes[i];
                [Some(marker(i)), said.own_name.then(|| said.name(i))]
            })
            .flatten()
            .collect();
        dropped.extend(graph_before.values.difference(&graph_after.values).cloned());
        let mut absent: Vec<&str> = stated.iter().chain(&dropped).map(String::as_str).collect();
        absent.sort_unstable();
        absent.dedup();
        // The embedded texts that held any of these, whose full vectors must
        // go too.
        let embedded = log.lock().unwrap().embedded.clone();
        let holding = |values: &[String]| -> Vec<&str> {
            embedded
                .iter()
                .filter(|text| values.iter().any(|v| text.contains(v)))
                .map(String::as_str)
                .collect()
        };
        let mut markers: Vec<&str> = stated.iter().map(String::as_str).collect();
        markers.extend(holding(&stated));
        let residue = Residue {
            episodes: &gone[0],
            nodes: &gone[1],
            edges: &gone[2],
            versions: &gone[3],
            recomputed: &recomputed,
            markers: &markers,
        };
        let dropped_values: Vec<String> = dropped.iter().cloned().collect();
        let mut unheld: Vec<&str> = dropped_values.iter().map(String::as_str).collect();
        unheld.extend(holding(&dropped_values));
        assert_no_residue(&admin, &residue).await;
        assert_held_nowhere(&admin, &unheld, KEPT_TEXT).await;
        assert_invariants(&admin).await;

        // What maintain rebuilds comes from what remains: from here on
        // neither model is given an erased value.
        let calls = {
            let log = log.lock().unwrap();
            (log.chat.len(), log.embedded.len())
        };
        // The one that is due after `erasures` waits past a skipped one.
        let past_those = step + 1 >= case.erasures.len();
        if case.maintain_each || (past_those && !rebuilt_after_those) {
            rebuilt_after_those |= past_those;
            let report = pipeline
                .maintain(&w.caller(), w.tenant, &scope, now)
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            // A recomputed Version may have its Sentence and embedding
            // written again now, from the Episodes that remain.
            let rebuilt = Residue {
                recomputed: &[],
                ..residue
            };
            assert_no_residue(&admin, &rebuilt).await;
            assert_held_nowhere(&admin, &unheld, KEPT_TEXT).await;
            assert_invariants(&admin).await;
            {
                let log = log.lock().unwrap();
                for given in log.chat[calls.0..].iter().chain(&log.embedded[calls.1..]) {
                    for value in &absent {
                        assert!(
                            !given.contains(value),
                            "maintain gave a model the erased value {value}: {given}"
                        );
                    }
                }
            }
            // A second run finds nothing to do.
            let again = pipeline
                .maintain(&w.caller(), w.tenant, &scope, now)
                .await
                .unwrap();
            assert!(again.is_empty(), "{again:?}");
        }
    }
    reached
}

/// The second Episode's Sentence holds the name only the first states. The
/// first is erased while the model writes that Sentence, so the reply holds a
/// name no query may show any longer (ADR-0054).
#[tokio::test]
async fn a_sentence_the_model_wrote_while_its_name_was_erased_is_read_and_written_again() {
    for path in ["stage", "maintain"] {
        let w = Arc::new(World::new().await);
        let admin = w.db.admin().await;
        let log: Shared = Arc::default();
        let meanwhile = Meanwhile::default();
        let pipeline = pipeline_erasing(&log, meanwhile.clone());
        let caller = w.caller();
        let scope = Scope::new(SCOPE);
        let name = name_of_its_own(0, 0);
        let episode = |company: usize, account: &str, n: usize| {
            let mut request = AddEpisode::new(
                scope.clone(),
                format!("{account}|{}|{}", COMPANIES[company], marker(n)),
                at(2024, 1, 1),
            );
            request.tenant = Some(w.tenant);
            request
        };
        let naming = pipeline
            .add_episode(&caller, episode(0, &name, 0))
            .await
            .unwrap();
        assert!(naming.is_complete(), "{:?}", naming.stages);
        // The second Episode's graph is written, and its Sentence is not.
        let mut queued = episode(1, ACCOUNTS[0], 1);
        queued.wait = false;
        let stated = pipeline.add_episode(&caller, queued).await.unwrap().episode;
        let run_one = || pipeline.run_queue(&caller, w.tenant, Duration::from_secs(60), 1);
        // Its Passage's stage, and then its graph stage.
        for _ in 0..2 {
            assert_eq!(run_one().await.unwrap().succeeded, 1);
        }
        let before = log.lock().unwrap().chat.len();

        let due = (Writes::Sentences, w.clone(), naming.episode);
        meanwhile.lock().unwrap().push_back(due);
        if path == "stage" {
            let report = run_one().await.unwrap();
            assert_eq!((report.stages, report.succeeded), (1, 1), "{report:?}");
            let records = w.stage_records_of(SCOPE, stated).await;
            let sentences = records.iter().find(|r| r.stage == "sentences").unwrap();
            assert_eq!(sentences.status, StageStatus::Succeeded);
        } else {
            let report = pipeline
                .maintain(&caller, w.tenant, &scope, at(2025, 1, 1))
                .await
                .unwrap();
            assert!(report.failures.is_empty(), "{:?}", report.failures);
        }
        assert!(
            meanwhile.lock().unwrap().is_empty(),
            "{path}: nothing erased"
        );

        let sentences: Vec<String> = admin
            .query("select sentence from gnomon.sentence", &[])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(sentences.len(), 1, "{path}: {sentences:?}");
        assert!(
            !sentences[0].contains(&name),
            "{path}: a Sentence holds the erased name {name}: {}",
            sentences[0]
        );
        // The model was called again, with what the Store held by then.
        let asked: Vec<String> = log.lock().unwrap().chat[before..]
            .iter()
            .filter(|text| text.starts_with("The Edge Versions"))
            .cloned()
            .collect();
        assert_eq!(asked.len(), 2, "{path}: {asked:?}");
        if path == "stage" {
            let records = w.stage_records_of(SCOPE, stated).await;
            let record = records.iter().find(|r| r.stage == "sentences").unwrap();
            assert_eq!(record.usage[0].calls, 2, "both calls are counted");
        }
        assert!(asked[0].contains(&name), "{path}: {}", asked[0]);
        assert!(!asked[1].contains(&name), "{path}: {}", asked[1]);

        let erased = [name.as_str(), &marker(0)];
        assert_held_nowhere(&admin, &erased, &[]).await;
        assert_no_residue(
            &admin,
            &Residue {
                episodes: &[naming.episode.0],
                nodes: &[],
                edges: &[],
                versions: &[],
                recomputed: &[],
                markers: &erased,
            },
        )
        .await;
    }
}

/// The Summaries or the Communities the Store holds, past RLS.
async fn prose(admin: &Client, writes: Writes) -> Vec<String> {
    let table = match writes {
        Writes::Summary => "summary",
        Writes::Community => "community",
        Writes::Sentences => panic!("not prose of a Node or a Community"),
    };
    admin
        .query(
            &format!("select content from gnomon.{table} order by 1"),
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

/// The inputs of the calls for `writes` since `before`.
fn asked(log: &Shared, before: usize, writes: Writes) -> Vec<String> {
    let header = match writes {
        Writes::Summary => "The Node, ",
        Writes::Community => "The Community, ",
        Writes::Sentences => "The Edge Versions",
    };
    log.lock().unwrap().chat[before..]
        .iter()
        .filter(|text| text.starts_with(header))
        .cloned()
        .collect()
}

/// A Node whose name only the returned Episode states and whose plan another
/// does, so the Node outlives the Erasure of the first.
async fn node_named_apart(w: &World, name: &str) -> EpisodeId {
    let named = w.episode(at(2024, 1, 1), None).await;
    let planned = w.episode(at(2024, 1, 2), None).await;
    let node = w
        .node(
            "account",
            named,
            ValidTime::UNKNOWN,
            json!({ "name": name }),
        )
        .await;
    w.write(node, planned, ValidTime::UNKNOWN, json!({ "plan": "pro" }))
        .await;
    named
}

/// Three Nodes joined by the Sentences of another Episode, and a fourth that
/// only the returned Episode states, joined to one of them.
async fn group_named_apart(w: &World, name: &str) -> EpisodeId {
    let kept = w.episode(at(2024, 1, 1), None).await;
    let named = w.episode(at(2024, 1, 2), None).await;
    let account = w
        .node(
            "account",
            kept,
            ValidTime::UNKNOWN,
            json!({ "name": "ann" }),
        )
        .await;
    for (company, said_by) in [("alpha", kept), ("beta", kept), (name, named)] {
        let node = w
            .node(
                "company",
                said_by,
                ValidTime::UNKNOWN,
                json!({ "name": company }),
            )
            .await;
        let edge = w
            .edge(
                account,
                node,
                said_by,
                ValidTime::UNKNOWN,
                json!({ "share": 1 }),
            )
            .await;
        let version = w.current_edge_version(edge, at(2025, 1, 1)).await;
        w.store_sentence(version, &format!("ann owns {company}"))
            .await;
    }
    named
}

/// A Node's or a Community's Summary holds a name, and the Episode that alone
/// states it is erased while the model writes it (ADR-0054). The reply is
/// dropped, and the model is asked again with what the Store holds by then.
#[tokio::test]
async fn a_summary_the_model_wrote_while_its_name_was_erased_is_read_and_written_again() {
    for writes in [Writes::Summary, Writes::Community] {
        for path in ["stage", "maintain"] {
            let what = format!("{writes:?}, {path}");
            let w = Arc::new(World::new().await);
            let admin = w.db.admin().await;
            let log: Shared = Arc::default();
            let meanwhile = Meanwhile::default();
            let pipeline = pipeline_erasing(&log, meanwhile.clone());
            let caller = w.caller();
            let scope = Scope::new(SCOPE);
            let name = name_of_its_own(0, 0);
            let named = if writes == Writes::Summary {
                node_named_apart(&w, &name).await
            } else {
                group_named_apart(&w, &name).await
            };

            meanwhile
                .lock()
                .unwrap()
                .push_back((writes, w.clone(), named));
            let now = at(2025, 1, 1);
            if path == "maintain" {
                let report = pipeline
                    .maintain(&caller, w.tenant, &scope, now)
                    .await
                    .unwrap();
                assert!(report.failures.is_empty(), "{what}: {:?}", report.failures);
                let outcomes: Vec<bool> = if writes == Writes::Summary {
                    report
                        .summaries
                        .nodes
                        .iter()
                        .map(|(_, o)| matches!(o, SummaryOutcome::Written(_)))
                        .collect()
                } else {
                    report
                        .communities
                        .communities
                        .iter()
                        .map(|c| matches!(c.outcome, CommunityOutcome::Written(_)))
                        .collect()
                };
                assert_eq!(outcomes, [true], "{what}: {report:?}");
            } else if writes == Writes::Summary {
                let refresh = pipeline
                    .refresh_summaries(&caller, w.tenant, &scope, &[], now)
                    .await
                    .unwrap();
                assert!(
                    matches!(refresh.nodes[..], [(_, SummaryOutcome::Written(_))]),
                    "{what}: {refresh:?}"
                );
            } else {
                let refresh = pipeline
                    .refresh_communities(&caller, w.tenant, &scope, now)
                    .await
                    .unwrap();
                assert!(
                    matches!(
                        &refresh.communities[..],
                        [c] if matches!(c.outcome, CommunityOutcome::Written(_))
                    ),
                    "{what}: {refresh:?}"
                );
            }
            assert!(
                meanwhile.lock().unwrap().is_empty(),
                "{what}: nothing erased"
            );

            let stored = prose(&admin, writes).await;
            assert_eq!(stored.len(), 1, "{what}: {stored:?}");
            assert!(
                !stored[0].contains(&name),
                "{what}: a text holds the erased name {name}: {}",
                stored[0]
            );
            // The first call held the name, and the second was made from what
            // the Store held after the Erasure.
            let asked = asked(&log, 0, writes);
            let naming: Vec<bool> = asked.iter().map(|a| a.contains(&name)).collect();
            assert_eq!(naming, [true, false], "{what}: {asked:?}");

            let erased = [name.as_str()];
            assert_held_nowhere(&admin, &erased, &[]).await;
            assert_no_residue(
                &admin,
                &Residue {
                    episodes: &[named.0],
                    nodes: &[],
                    edges: &[],
                    versions: &[],
                    recomputed: &[],
                    markers: &erased,
                },
            )
            .await;
        }
    }
}

/// An account that owns two companies, in the Sentences of one Episode. Only
/// the returned Episode states the second company's name, so the account's
/// Summary and the Community hold it and cite nothing of that Episode. It
/// returns the account.
async fn name_in_a_neighbours_sentence(w: &World, name: &str) -> (EpisodeId, NodeId) {
    let kept = w.episode(at(2024, 1, 1), None).await;
    let named = w.episode(at(2024, 1, 2), None).await;
    let account = w
        .node(
            "account",
            kept,
            ValidTime::UNKNOWN,
            json!({ "name": "ann" }),
        )
        .await;
    for (company, said_by) in [("alpha", kept), (name, named)] {
        let node = w
            .node(
                "company",
                said_by,
                ValidTime::UNKNOWN,
                json!({ "name": company }),
            )
            .await;
        let edge = w
            .edge(
                account,
                node,
                kept,
                ValidTime::UNKNOWN,
                json!({ "share": 1 }),
            )
            .await;
        let version = w.current_edge_version(edge, at(2025, 1, 1)).await;
        w.store_sentence(version, &format!("ann owns {company}"))
            .await;
    }
    (named, account)
}

/// The same, where no Citation can refuse the write: the text the model made
/// cites nothing the Erasure removes, so only the erasure count keeps the
/// name out (ADR-0054). The Erasure removes the Sentence that held it, so the
/// text waits for that Sentence to be written again.
#[tokio::test]
async fn a_name_erased_during_a_call_stays_out_of_a_text_that_does_not_cite_its_episode() {
    for writes in [Writes::Summary, Writes::Community] {
        for path in ["stage", "maintain"] {
            let what = format!("{writes:?}, {path}");
            let w = Arc::new(World::new().await);
            let admin = w.db.admin().await;
            let log: Shared = Arc::default();
            let meanwhile = Meanwhile::default();
            let pipeline = pipeline_erasing(&log, meanwhile.clone());
            let caller = w.caller();
            let scope = Scope::new(SCOPE);
            let name = name_of_its_own(0, 0);
            let (named, account) = name_in_a_neighbours_sentence(&w, &name).await;

            meanwhile
                .lock()
                .unwrap()
                .push_back((writes, w.clone(), named));
            let now = at(2025, 1, 1);
            if path == "maintain" {
                pipeline
                    .maintain(&caller, w.tenant, &scope, now)
                    .await
                    .unwrap();
            } else if writes == Writes::Summary {
                pipeline
                    .refresh_summaries(&caller, w.tenant, &scope, &[account], now)
                    .await
                    .unwrap();
            } else {
                pipeline
                    .refresh_communities(&caller, w.tenant, &scope, now)
                    .await
                    .unwrap();
            }
            assert!(
                meanwhile.lock().unwrap().is_empty(),
                "{what}: nothing erased"
            );
            assert!(
                asked(&log, 0, writes)[0].contains(&name),
                "{what}: the call did not hold the name"
            );

            let stored = prose(&admin, writes).await;
            assert!(
                stored.iter().all(|text| !text.contains(&name)),
                "{what}: a text holds the erased name {name}: {stored:?}"
            );
            assert_held_nowhere(&admin, &[name.as_str()], &[]).await;
        }
    }
}

/// The refresh stops where it reads the erasure count while an Erasure runs
/// and commits. A refresh that read its inputs first would hold the erased
/// name with a count that has already moved, and the Store would take the
/// text (ADR-0054).
#[tokio::test]
async fn a_refresh_reads_the_erasure_count_before_its_inputs() {
    for writes in [Writes::Summary, Writes::Community] {
        let w = World::new().await;
        let admin = w.db.admin().await;
        let log: Shared = Arc::default();
        let pipeline = pipeline_erasing(&log, Meanwhile::default());
        let caller = w.caller();
        let scope = Scope::new(SCOPE);
        let name = name_of_its_own(0, 0);
        let (named, account) = name_in_a_neighbours_sentence(&w, &name).await;
        // Only the account has no Summary, so the refresh reads it first.
        for gap in nodes_without_a_summary(&w).await {
            if gap != account {
                let summary = NewSummary {
                    scope: scope.clone(),
                    node: gap,
                    content: "A company.".into(),
                    as_of_valid: at(2025, 1, 1),
                    citations: vec![DerivedCitation::of(named)],
                };
                w.write_summary(&caller, &summary).await.unwrap();
            }
        }

        let holder = w.db.admin().await;
        holder
            .batch_execute(
                "begin; lock table gnomon.erasure_count in access exclusive mode;
                 set local role gnomon_worker",
            )
            .await
            .unwrap();
        let now = at(2025, 1, 1);
        let mut refreshing = Box::pin(async {
            if writes == Writes::Summary {
                let refreshed = pipeline.refresh_summaries(&caller, w.tenant, &scope, &[], now);
                refreshed.await.map(drop)
            } else {
                let refreshed = pipeline.refresh_communities(&caller, w.tenant, &scope, now);
                refreshed.await.map(drop)
            }
        });
        tokio::select! {
            done = &mut refreshing => panic!("{writes:?}: the refresh did not wait: {done:?}"),
            () = w.until_waiting(1) => {}
        }
        holder
            .batch_execute(&format!(
                "select set_config('request.jwt.claims', '{}', true);
                 select gnomon.erase_episode('{}', '{}');
                 commit",
                w.claims(),
                w.tenant.0,
                named.0
            ))
            .await
            .unwrap();
        refreshing.await.unwrap();

        let stored = prose(&admin, writes).await;
        let asked = asked(&log, 0, writes);
        assert!(
            asked.iter().chain(&stored).all(|t| !t.contains(&name)),
            "{writes:?}: read before the count: {asked:?} {stored:?}"
        );
        assert_held_nowhere(&admin, &[name.as_str()], &[]).await;
    }
}

/// The Nodes of the Scope with no Summary.
async fn nodes_without_a_summary(w: &World) -> Vec<NodeId> {
    let gaps = w
        .caller()
        .list_gaps(w.tenant, &Scope::new(SCOPE), None, 100)
        .await
        .unwrap()
        .gaps;
    gaps.into_iter()
        .filter_map(|g| match g {
            Gap::Summary { node } => Some(node),
            _ => None,
        })
        .collect()
}

/// Every reading of a run is outdated by an Erasure, so after as many as a
/// conflict runs a transaction again, the text is left for the next run.
#[tokio::test]
async fn a_summary_every_reading_of_which_an_erasure_outdates_is_left_for_the_next_run() {
    for writes in [Writes::Summary, Writes::Community] {
        let w = Arc::new(World::new().await);
        let admin = w.db.admin().await;
        let log: Shared = Arc::default();
        let meanwhile = Meanwhile::default();
        let pipeline = pipeline_erasing(&log, meanwhile.clone());
        let caller = w.caller();
        let scope = Scope::new(SCOPE);
        if writes == Writes::Summary {
            node_named_apart(&w, "ann").await;
        } else {
            group_named_apart(&w, "gamma").await;
        }
        // One Erasure for the first call and one for each rerun, each of an
        // Episode that states nothing the texts are written from.
        for _ in 0..4 {
            let unrelated = w.episode(at(2024, 3, 1), None).await;
            meanwhile
                .lock()
                .unwrap()
                .push_back((writes, w.clone(), unrelated));
        }
        let now = at(2025, 1, 1);
        let report = pipeline
            .maintain(&caller, w.tenant, &scope, now)
            .await
            .unwrap();

        assert!(meanwhile.lock().unwrap().is_empty(), "{writes:?}");
        assert!(
            report.failures.is_empty(),
            "{writes:?}: {:?}",
            report.failures
        );
        assert!(!report.is_empty(), "{writes:?}: work is left");
        if writes == Writes::Summary {
            assert!(
                matches!(
                    report.summaries.nodes[..],
                    [(_, SummaryOutcome::ErasureCountMoved)]
                ),
                "{report:?}"
            );
        } else {
            assert!(
                matches!(
                    &report.communities.communities[..],
                    [c] if c.outcome == CommunityOutcome::ErasureCountMoved
                ),
                "{report:?}"
            );
            assert_eq!(report.communities.ended, []);
        }
        assert_eq!(
            prose(&admin, writes).await,
            Vec::<String>::new(),
            "{writes:?}"
        );
        assert_eq!(asked(&log, 0, writes).len(), 4, "{writes:?}");

        let report = pipeline
            .maintain(&caller, w.tenant, &scope, now)
            .await
            .unwrap();
        assert!(
            !prose(&admin, writes).await.is_empty(),
            "{writes:?}: {report:?}"
        );
    }
}

#[test]
fn after_random_episodes_and_erasures_no_table_the_pipeline_wrote_holds_what_was_erased() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut runner = TestRunner::new(Config {
        cases: 12,
        max_shrink_iters: 6,
        failure_persistence: None,
        ..Config::default()
    });
    let total = std::cell::Cell::new(Reached::default());
    let result = runner.run(&case(), |case| {
        let r = rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(120), run(&case)).await })
            .unwrap_or_else(|_| panic!("timed out: {case:?}"));
        let mut t = total.get();
        t.erasures.episode += r.erasures.episode;
        t.erasures.node += r.erasures.node;
        t.erasures.edge += r.erasures.edge;
        t.erasures.scope += r.erasures.scope;
        t.summaries += r.summaries;
        t.community_summaries += r.community_summaries;
        t.sentences += r.sentences;
        t.embeddings += r.embeddings;
        t.usage_rows += r.usage_rows;
        t.stage_records += r.stage_records;
        t.carried.add(r.carried);
        t.kept.add(r.kept);
        t.travelled.add(r.travelled);
        total.set(t);
        Ok(())
    });
    result.unwrap();
    let t = total.get();
    println!(
        "{} Episode, {} Node, {} Edge and {} Scope Erasures removed a text; before them {} \
         Summaries, {} Communities, {} Sentences, {} embeddings, {} usage rows and {} stage \
         records were checked",
        t.erasures.episode,
        t.erasures.node,
        t.erasures.edge,
        t.erasures.scope,
        t.summaries,
        t.community_summaries,
        t.sentences,
        t.embeddings,
        t.usage_rows,
        t.stage_records
    );
    println!(
        "A name travelled into {} Sentences, {} Summaries and {} Communities",
        t.carried.sentences, t.carried.summaries, t.carried.communities
    );
    println!(
        "They had to leave {} Sentences, {} Summaries and {} Communities, and a lost name alone \
         reached {} Sentences, {} Summaries and {} Communities that held it",
        t.kept.sentences,
        t.kept.summaries,
        t.kept.communities,
        t.travelled.sentences,
        t.travelled.summaries,
        t.travelled.communities
    );
    // The cases reached every table the Erasures are checked against.
    assert!(t.erasures.episode > 0, "no Erase Episode removed a text");
    assert!(t.erasures.node > 0, "no Erase Node removed a text");
    assert!(t.erasures.edge > 0, "no Erase Edge removed a text");
    assert!(t.erasures.scope > 0, "no Erase Scope removed a text");
    assert!(t.summaries > 0, "no case wrote a Node Summary");
    assert!(t.community_summaries > 0, "no case wrote a Community");
    assert!(t.sentences > 0, "no case wrote a Sentence");
    assert!(t.embeddings > 0, "no case wrote an embedding");
    assert!(t.usage_rows > 0, "no case wrote a usage row");
    assert!(t.stage_records > 0, "no case wrote a stage record");
    // A name travelled, into texts only its loss reaches among them, and
    // texts that drew on nothing erased were there to be left.
    assert!(t.carried.sentences > 0, "no name travelled into a Sentence");
    assert!(t.carried.summaries > 0, "no name travelled into a Summary");
    assert!(
        t.carried.communities > 0,
        "no name travelled into a Community"
    );
    assert!(
        t.travelled.sentences > 0,
        "no lost name alone reached a Sentence"
    );
    assert!(
        t.travelled.summaries > 0,
        "no lost name alone reached a Summary"
    );
    assert!(t.kept.sentences > 0, "no case had a Sentence to leave");
    assert!(t.kept.summaries > 0, "no case had a Summary to leave");
}
