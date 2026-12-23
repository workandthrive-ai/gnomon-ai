//! Seam 1, the oracle test for Erasure (ADR-0003, ADR-0007, ADR-0020,
//! ADR-0031). The oracle is the reference model of `crates/gnomon-model`,
//! which picks each property's winner from the Contributions in effect. It is
//! called in process (`mod oracle`).
//!
//! Each case of the first two properties writes random sequences from a few
//! Episodes, some batched in one transaction, to three Nodes in two Scopes,
//! joined by three Edges, two of which cross from one Scope to the other. It
//! then erases every Episode in turn, with up to three Erasures of a Node, an
//! Edge or a Scope among them. Before the first Erasure and after each, the
//! model is compared with As-of reads of every Node at every known-at instant
//! the sequence produced and at points across the Valid-time axis, with which
//! Edges exist, and with which transactions the Store accepted. The extended
//! cases add Ends of validity, Episode Retractions, changes of the Nodes' merge
//! rule and statements of a bound to the sequence. Each Contribution and bound
//! statement is merged under the rule recorded on it (ADR-0055), so an
//! Erasure's replay must give the Versions the writes gave, whatever rule the
//! Kind has when it runs. Before the first Erasure and after each, recomputing
//! the whole timeline of every Node and Edge that remains must change nothing.
//!
//! Each write states each bound as an instant or as its day. Precision is
//! outside the model, so on a case of writes alone `support/bounds.rs` gives
//! the precision of each returned Version's bounds, and so its `uncertain`
//! marker, from the Contributions that remain (#94). The no-residue check of
//! `support/erasure.rs` then reads every table past RLS: no row names an
//! Episode, Node, Edge or Version the Erasure removed, and the token and name
//! rows of each Version it recomputed are those its text as it stands gives.
//! The BM25 counts of every Scope must be those its token rows give.
//! The expected number of disagreements is zero, and proptest shrinks a
//! failing sequence to a short one.
//!
//! A third property compares the merge's compute step on the extended cases,
//! before any Erasure, with the Versions the model groups from the days of the
//! same window (#584). The generator appends the sequence of #576 to about 3
//! cases of 10 and each of the two sequences of #577 to about 2, and tests of
//! their own run those sequences. After each transaction and each Erasure, no
//! Contribution of a case may be left with no Valid time (#577).

#![allow(clippy::unwrap_used)]

mod support;

use gnomon::{
    AsOf, Bound, BoundSide, BoundStatement, EdgeId, EndOfValidity, EpisodeId, KindOf, MergeRule,
    NewEdge, NewEpisode, NewKind, NodeId, Patch, ROOT_EDGE_KIND, Scope, Store, TenantId, ValidTime,
};
use gnomon_model::{Rule, Side};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use support::TestDb;
use support::bounds::{self, DayBounds, day as at};
use support::erasure::{Residue, assert_no_residue, assert_search_counts_match_the_token_rows};
use tokio_postgres::types::Type;
use uuid::Uuid;

const SCOPES: [&str; 2] = ["support", "billing"];
/// The Kind of the Nodes. Each case sets its rule before it writes, and its
/// rule changes change it.
const KIND: &str = "person";

/// The Scope of each Node, by index.
const NODE_SCOPES: [usize; 3] = [0, 0, 1];

/// An Edge of the case: its Scope, its source Node and its target Node, each
/// by index.
#[derive(Debug, Clone, Copy)]
struct EdgeAt {
    scope: usize,
    source: usize,
    target: usize,
}

/// The first Edge crosses from support to billing's Node, the second from
/// billing to support's, and the third stays in support.
const EDGES: [EdgeAt; 3] = [
    EdgeAt {
        scope: 0,
        source: 0,
        target: 2,
    },
    EdgeAt {
        scope: 1,
        source: 2,
        target: 1,
    },
    EdgeAt {
        scope: 0,
        source: 0,
        target: 1,
    },
];

/// What the oracle needs of one Episode: its Scope, its Reference time in
/// whole days and its Authority.
#[derive(Debug, Clone, Copy)]
struct EpisodeTraits {
    scope: usize,
    reference_day: u32,
    authority: i32,
}

fn traits(scope: usize, reference_day: u32, authority: i32) -> EpisodeTraits {
    EpisodeTraits {
        scope,
        reference_day,
        authority,
    }
}

/// One write: the Node it writes and the Episode it cites, both by index, a
/// Valid time in whole days (`None` for an unknown bound), whether each bound
/// is stated as its day rather than as an instant, and a value or a null for
/// each property it states.
#[derive(Debug, Clone)]
struct Write {
    node: usize,
    episode: usize,
    from: Option<u32>,
    to: Option<u32>,
    from_day: bool,
    to_day: bool,
    name: Option<Option<&'static str>>,
    aliases: Option<Option<&'static str>>,
}

impl Write {
    fn values(&self) -> Map<String, Value> {
        let mut m = Map::new();
        if let Some(v) = self.name {
            m.insert("name".into(), v.map_or(Value::Null, |s| json!(s)));
        }
        if let Some(v) = self.aliases {
            m.insert("aliases".into(), v.map_or(Value::Null, |s| json!([s])));
        }
        m
    }

    fn bounds(&self) -> DayBounds {
        DayBounds {
            from: self.from,
            from_day: self.from_day,
            to: self.to,
            to_day: self.to_day,
        }
    }
}

/// One transaction of the sequence: a batch of writes, or, from the extended
/// generator alone, an End of validity of a Node at a whole day, an Episode
/// Retraction, a change of the Nodes' merge rule, or a statement that the
/// start or end of the Version of a Node that holds at `day` is `at`.
#[derive(Debug, Clone)]
enum Tx {
    Writes(Vec<Write>),
    EndOfValidity {
        node: usize,
        episode: usize,
        at: u32,
    },
    EpisodeRetraction(usize),
    SetRule(Rule),
    StateBound {
        node: usize,
        episode: usize,
        day: u32,
        side: Side,
        at: u32,
    },
}

impl Tx {
    fn writes(&self) -> &[Write] {
        match self {
            Tx::Writes(ws) => ws,
            Tx::EndOfValidity { .. }
            | Tx::EpisodeRetraction(_)
            | Tx::SetRule(_)
            | Tx::StateBound { .. } => &[],
        }
    }
}

/// One Erasure, of the Episode, Node, Edge or Scope of that index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Erasure {
    Episode(usize),
    Node(usize),
    Edge(usize),
    Scope(usize),
}

#[derive(Debug, Clone)]
struct Case {
    /// The Nodes' merge rule before the first transaction.
    rule: Rule,
    /// The first Episode of each Scope writes that Scope's Edges.
    episodes: Vec<EpisodeTraits>,
    /// Transactions of one to three writes each, and from the extended
    /// generator Ends of validity and Episode Retractions.
    sequence: Vec<Tx>,
    /// The Erasures, in the order they run: one of every Episode, and up to
    /// three of a Node, an Edge or a Scope.
    erasures: Vec<Erasure>,
}

/// What the Erasures so far have erased. It names the step in a
/// disagreement, skips an Erasure of an Episode already gone, and gives the
/// precision check the writes that remain.
#[derive(Debug, Default)]
struct Erased {
    episodes: Vec<usize>,
    nodes: Vec<usize>,
    edges: Vec<usize>,
    scopes: Vec<usize>,
}

impl Erased {
    fn is_episode_erased(&self, case: &Case, e: usize) -> bool {
        self.episodes.contains(&e) || self.scopes.contains(&case.episodes[e].scope)
    }
}

/// The first Episode of a Scope, which wrote that Scope's Edges.
fn first_episode(case: &Case, scope: usize) -> usize {
    case.episodes.iter().position(|e| e.scope == scope).unwrap()
}

fn case() -> impl Strategy<Value = Case> {
    (
        any::<bool>(),
        proptest::collection::vec((1..4u32, 0..3i32), 1..3),
        proptest::collection::vec((1..4u32, 0..3i32), 1..3),
    )
        .prop_flat_map(|(ranked, support, billing)| {
            let traits: Vec<EpisodeTraits> = support
                .into_iter()
                .map(|t| (0, t))
                .chain(billing.into_iter().map(|t| (1, t)))
                .map(|(scope, (reference_day, authority))| EpisodeTraits {
                    scope,
                    reference_day,
                    authority,
                })
                .collect();
            let n = traits.len();
            let value = |xs: &'static [&'static str]| {
                prop_oneof![
                    2 => Just(None),
                    1 => Just(Some(None)),
                    4 => proptest::sample::select(xs).prop_map(|s| Some(Some(s))),
                ]
            };
            let in_scope = traits.clone();
            let write = (
                0..NODE_SCOPES.len(),
                0..2usize,
                proptest::option::weighted(0.8, 1..25u32),
                proptest::option::weighted(0.8, 1..8u32),
                any::<(bool, bool)>(),
                value(&["a", "b", "c"]),
                value(&["x", "y"]),
            )
                .prop_filter_map(
                    "a write states something",
                    move |(node, slot, from, len, (from_day, to_day), name, aliases)| {
                        if name.is_none() && aliases.is_none() {
                            return None;
                        }
                        // An Episode of the Node's Scope.
                        let mine: Vec<usize> = (0..in_scope.len())
                            .filter(|&e| in_scope[e].scope == NODE_SCOPES[node])
                            .collect();
                        let e = mine[slot % mine.len()];
                        Some(Write {
                            node,
                            episode: e,
                            from,
                            to: len.map(|l| from.unwrap_or(1) + l),
                            from_day,
                            to_day,
                            name,
                            aliases,
                        })
                    },
                );
            // Every Episode is erased, in some order, among up to three
            // Erasures of a Node, an Edge or a Scope.
            let graph = prop_oneof![
                (0..NODE_SCOPES.len()).prop_map(Erasure::Node),
                (0..EDGES.len()).prop_map(Erasure::Edge),
                (0..SCOPES.len()).prop_map(Erasure::Scope),
            ];
            let erasures = proptest::collection::vec(graph, 0..4).prop_flat_map(move |graph| {
                Just(
                    (0..n)
                        .map(Erasure::Episode)
                        .chain(graph)
                        .collect::<Vec<_>>(),
                )
                .prop_shuffle()
            });
            (
                Just(ranked),
                Just(traits),
                proptest::collection::vec(proptest::collection::vec(write, 1..4), 1..6),
                erasures,
            )
        })
        .prop_map(|(ranked, episodes, sequence, erasures)| Case {
            rule: if ranked {
                Rule::Ranked
            } else {
                Rule::LatestWins
            },
            episodes,
            sequence: sequence.into_iter().map(Tx::Writes).collect(),
            erasures,
        })
}

/// The bounds of the writes to Node `node` in the first `txs` transactions
/// whose Episode remains, for the precision check. A Node that is gone has no
/// Version to check.
fn remaining(case: &Case, node: usize, txs: usize, erased: &Erased) -> Vec<DayBounds> {
    case.sequence[..txs]
        .iter()
        .flat_map(Tx::writes)
        .filter(|w| w.node == node && !erased.is_episode_erased(case, w.episode))
        .map(Write::bounds)
        .collect()
}

/// A database with the Nodes' Kind registered, and a Store whose worker may
/// register Kinds, set their rules and erase.
async fn setup() -> (TestDb, Store, TenantId) {
    let db = TestDb::migrated().await;
    db.grant_kind_registration("gnomon_worker").await;
    db.grant_erasure("gnomon_worker").await;
    let store = Store::connect(&db.login_url(), &support::connect_options())
        .await
        .unwrap();
    let tenant = support::tenant();
    let caller = store.as_worker(tenant, Scope::new(SCOPES[0]), None);
    caller
        .register_kind(&NewKind {
            tenant: Some(tenant),
            name: KIND.into(),
            of: KindOf::Node,
            parent: None,
            properties: json!({ "type": "object", "properties": {} }),
            search: vec![],
        })
        .await
        .unwrap();
    (db, store, tenant)
}

/// Cases of writes alone, checked against the model before every Erasure and
/// after each, with the precision check and the no-residue checks.
#[test]
fn as_of_reads_before_and_after_every_erasure_agree_with_the_model() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (db, store, tenant) = rt.block_on(setup());
    let mut runner = TestRunner::new(Config {
        cases: CASES,
        failure_persistence: None,
        ..Config::default()
    });
    let reads = std::cell::Cell::new(0);
    let counts = std::cell::Cell::new([0usize; 4]);
    let start = std::time::Instant::now();
    let result = runner.run(&case(), |case| {
        let (wrong, n, ran) = rt.block_on(check(&db, &store, tenant, &case));
        reads.set(reads.get() + n);
        let mut c = counts.get();
        for (total, more) in c.iter_mut().zip(ran) {
            *total += more;
        }
        counts.set(c);
        prop_assert!(wrong.is_empty(), "{:#?}", wrong);
        Ok(())
    });
    drop(db);
    result.unwrap();
    let [episodes, nodes, edges, scopes] = counts.get();
    println!(
        "{} Erasures ({episodes} of Episodes, {nodes} of Nodes, {edges} of Edges, {scopes} of \
         Scopes), {} reads before and after them, 0 disagreements",
        episodes + nodes + edges + scopes,
        reads.get()
    );
    oracle::report(start.elapsed());
}

/// The cases of `case()` with one to four Ends of validity, Episode
/// Retractions, rule changes and statements of a bound put among the
/// transactions. A write that cites an Episode already retracted is refused:
/// the model predicts which transactions the Store accepts. An End of
/// validity comes after at least one transaction and cites an Episode of its
/// Node's Scope. [`AIMED`] of them are aimed at a Version that exists (`aim`)
/// and cite an Episode not yet retracted, where there is one. The rest are
/// aimed where no Version is, so the Store refuses them (#340). A statement
/// of a bound is aimed at a Version that exists where there is one
/// (`aim_bound`) and cites an Episode of its Node's Scope not yet retracted,
/// where there is one. A rule change is either way round.
fn extended_case() -> impl Strategy<Value = Case> {
    case()
        .prop_flat_map(|case| {
            let n = case.episodes.len();
            let len = case.sequence.len();
            let statement = prop_oneof![
                3 => (1..=len, proptest::bool::weighted(AIMED), any::<(usize, usize)>())
                    .prop_map(|(i, aimed, (pick, episode))| {
                        (i, Statement::EndOfValidity { aimed, pick, episode })
                    }),
                1 => (0..=len, 0..n).prop_map(|(i, e)| (i, Statement::EpisodeRetraction(e))),
                2 => (0..=len, any::<bool>()).prop_map(|(i, ranked)| {
                    let rule = if ranked { Rule::Ranked } else { Rule::LatestWins };
                    (i, Statement::SetRule(rule))
                }),
                3 => (1..=len, any::<(usize, usize, bool)>(), 1..LAST_DAY)
                    .prop_map(|(i, (pick, episode, from), at)| {
                        let side = if from { Side::From } else { Side::To };
                        (i, Statement::StateBound { pick, episode, side, at })
                    }),
            ];
            (
                Just(case),
                proptest::collection::vec(statement, 1..5),
                proptest::option::weighted(APPENDED, appended()),
            )
        })
        .prop_map(|(mut case, mut statements, appended)| {
            // In the order of their places, so that each End of validity and
            // statement of a bound is aimed at the sequence before it,
            // statements included.
            statements.sort_by_key(|(i, _)| *i);
            for (k, (i, statement)) in statements.into_iter().enumerate() {
                let place = i + k;
                // An Episode of the Node's Scope, one not yet retracted where
                // `live` and there is one.
                let cite = |case: &Case, node: usize, live: bool, pick: usize| {
                    let retracted = |e: &usize| {
                        case.sequence[..place]
                            .iter()
                            .any(|tx| matches!(tx, Tx::EpisodeRetraction(r) if r == e))
                    };
                    let mine: Vec<usize> = (0..case.episodes.len())
                        .filter(|&e| case.episodes[e].scope == NODE_SCOPES[node])
                        .collect();
                    let unretracted: Vec<usize> =
                        mine.iter().copied().filter(|e| !retracted(e)).collect();
                    let from = if live && !unretracted.is_empty() {
                        unretracted
                    } else {
                        mine
                    };
                    from[pick % from.len()]
                };
                let tx = match statement {
                    Statement::EndOfValidity {
                        aimed,
                        pick,
                        episode,
                    } => {
                        let (node, at) = aim(&case, place, aimed, pick);
                        Tx::EndOfValidity {
                            node,
                            episode: cite(&case, node, aimed, episode),
                            at,
                        }
                    }
                    Statement::EpisodeRetraction(e) => Tx::EpisodeRetraction(e),
                    Statement::SetRule(rule) => Tx::SetRule(rule),
                    Statement::StateBound {
                        pick,
                        episode,
                        side,
                        at,
                    } => {
                        let (node, day, at) = aim_bound(&case, place, pick, side, at);
                        Tx::StateBound {
                            node,
                            episode: cite(&case, node, true, episode),
                            day,
                            side,
                            at,
                        }
                    }
                };
                case.sequence.insert(place, tx);
            }
            match appended {
                Some(Appended::Of576(shape)) => add_the_shape_of_576(&mut case, shape),
                Some(Appended::Released577(shape)) => add_the_release_of_577(&mut case, shape),
                Some(Appended::Restated577(shape)) => add_the_restatement_of_577(&mut case, shape),
                None => {}
            }
            case
        })
}

/// The share of extended cases that end with a sequence that builds a state
/// the generator does not reach by chance, in none of 2,048 cases. Of them,
/// 3 in 7 take the sequence of #576, and 2 in 7 each of the two of #577.
const APPENDED: f64 = 0.7;

/// The sequence added to the end of an extended case.
#[derive(Debug, Clone, Copy)]
enum Appended {
    /// So that the generator reaches the state `Shapes::state_576` counts. It
    /// needs two Contributions that meet, a statement of that bound that
    /// outranks another, and the other one stated after it.
    Of576(Shape),
    /// So that it reaches `Shapes::released_577`, a Retraction that releases a
    /// statement which would leave no Valid time.
    Released577(Shape577),
    /// So that it reaches `Shapes::restated_577`, bound statements alone that
    /// reorder a bound until a statement would leave no Valid time.
    Restated577(Shape577),
}

fn appended() -> impl Strategy<Value = Appended> {
    let shape_577 = || (0..NODE_SCOPES.len(), 1..10u32);
    prop_oneof![
        3 => shape_576().prop_map(Appended::Of576),
        2 => shape_577().prop_map(Appended::Released577),
        2 => shape_577().prop_map(Appended::Restated577),
    ]
}

/// What picks a sequence of #577 added to a case: its Node and the start of its
/// first value.
type Shape577 = (usize, u32);

/// What picks the sequence of #576 added to a case: its Node, the start of the
/// first value, the days from there to where the two values meet, the days the
/// second value lasts, and whether the last statement moves the meeting bound
/// earlier or later.
type Shape = (usize, u32, u32, u32, bool);

fn shape_576() -> impl Strategy<Value = Shape> {
    (
        0..NODE_SCOPES.len(),
        1..14u32,
        2..5u32,
        4..8u32,
        any::<bool>(),
    )
}

/// Adds the sequence of #576 to the end of a case, under ranked merge. Three
/// new Episodes of the Node's Scope have an Authority above the generated 0
/// to 2, so that their values win where they overlap what the case wrote and
/// their statements outrank it. A writer states "a" from `start` and "b" from
/// where they meet. A high Episode ends "a" at the meeting day, and a middle
/// Episode then states a new day for that boundary. Its group names the end of
/// "a", which the high one's statement is taken for, and the start of "b", so
/// it is held whole.
/// The Store and the model refuse a transaction that does not fit the case
/// before it, and the case is still a case.
fn add_the_shape_of_576(case: &mut Case, (node, start, gap, tail, earlier): Shape) {
    let scope = NODE_SCOPES[node];
    let first = case.episodes.len();
    case.episodes.extend([
        traits(scope, 1, 3),
        traits(scope, 1, 5),
        traits(scope, 1, 4),
    ]);
    let (writer, high, middle) = (first, first + 1, first + 2);
    let meet = start + gap;
    let write = |from, to, name| {
        Tx::Writes(vec![Write {
            node,
            episode: writer,
            from: Some(from),
            to: Some(to),
            from_day: false,
            to_day: false,
            name: Some(Some(name)),
            aliases: None,
        }])
    };
    // What the case wrote before may already end the Version at `start` where
    // a statement would state it, so each statement is aimed at the model's
    // reads at its place, as the generated ones are.
    let aimed = |case: &Case, episode, at| {
        let reads = reads_after(case, case.sequence.len());
        Tx::StateBound {
            node,
            episode,
            day: start,
            side: Side::To,
            at: changing(&reads, node, start, Side::To, at),
        }
    };
    case.sequence
        .extend([Tx::SetRule(Rule::Ranked), write(start, meet + 3, "a")]);
    let stated = aimed(case, high, meet);
    case.sequence
        .extend([stated, write(meet, meet + tail, "b")]);
    let stated = aimed(case, middle, if earlier { start + 1 } else { meet + 1 });
    case.sequence.push(stated);
    // Erasing the high Episode releases the group. It is the one Erasure the
    // sequence adds, because each reads every table and three of them took
    // the property past its time limit in a full run.
    case.erasures.push(Erasure::Episode(high));
}

/// A statement of a bound of the Version of `node` that holds at `day`, placed
/// at the end of the case and aimed at the model's reads there ([`changing`]).
fn aimed_statement(case: &Case, node: usize, episode: usize, day: u32, side: Side, at: u32) -> Tx {
    let reads = reads_after(case, case.sequence.len());
    Tx::StateBound {
        node,
        episode,
        day,
        side,
        at: changing(&reads, node, day, side, at),
    }
}

/// A write to Node `node` over `[from, to)`, of a name or an Alias.
fn appended_write(
    node: usize,
    episode: usize,
    from: u32,
    to: u32,
    name: Option<&'static str>,
    alias: Option<&'static str>,
) -> Tx {
    Tx::Writes(vec![Write {
        node,
        ..write_of(episode, from, Some(to), name, alias)
    }])
}

/// Adds the first sequence of #577 to the end of a case, under ranked merge,
/// with values no generated write states. L writes a name and H an Alias over
/// the same days. M, of lower Authority than H, ends the Version early, and is
/// held. N, above both, starts it after that end. Retracting H releases M's
/// statement, which would end L's name before it starts.
fn add_the_release_of_577(case: &mut Case, (node, start): Shape577) {
    let scope = NODE_SCOPES[node];
    let l = case.episodes.len();
    case.episodes
        .extend([3, 5, 4, 5].map(|authority| traits(scope, 1, authority)));
    let (h, m, n) = (l + 1, l + 2, l + 3);
    case.sequence.extend([
        Tx::SetRule(Rule::Ranked),
        appended_write(node, l, start, start + 12, Some("d"), None),
        appended_write(node, h, start, start + 12, None, Some("z")),
    ]);
    let stated = aimed_statement(case, node, m, start + 1, Side::To, start + 4);
    case.sequence.push(stated);
    let stated = aimed_statement(case, node, n, start + 6, Side::From, start + 8);
    case.sequence.extend([stated, Tx::EpisodeRetraction(h)]);
}

/// Adds the second sequence of #577 to the end of a case. L writes a name
/// under latest-wins. H, of the higher Authority, ends it early under ranked
/// merge, X moves the end later under latest-wins and Y states a start after
/// H's end. Z's ranked statement of the end then brings H's end back, before
/// Y's start. The Episodes' Reference time is after every generated one, so
/// that the name wins under latest-wins too.
fn add_the_restatement_of_577(case: &mut Case, (node, start): Shape577) {
    let scope = NODE_SCOPES[node];
    let l = case.episodes.len();
    case.episodes
        .extend([3, 5, 3, 3, 3].map(|authority| traits(scope, LAST_DAY, authority)));
    let (h, x, y, z) = (l + 1, l + 2, l + 3, l + 4);
    case.sequence.extend([
        Tx::SetRule(Rule::LatestWins),
        appended_write(node, l, start, start + 14, Some("d"), Some("z")),
        Tx::SetRule(Rule::Ranked),
    ]);
    let stated = aimed_statement(case, node, h, start + 1, Side::To, start + 4);
    case.sequence
        .extend([stated, Tx::SetRule(Rule::LatestWins)]);
    let stated = aimed_statement(case, node, x, start + 1, Side::To, start + 10);
    case.sequence.push(stated);
    let stated = aimed_statement(case, node, y, start + 1, Side::From, start + 6);
    case.sequence.extend([stated, Tx::SetRule(Rule::Ranked)]);
    let stated = aimed_statement(case, node, z, start + 7, Side::To, start + 12);
    case.sequence.push(stated);
}

/// A statement the extended generator puts among the transactions: an End of
/// validity, aimed or not, with the picks that choose its Node and day and
/// Episode, an Episode Retraction, a rule change, or a statement of a bound,
/// with the picks that choose its Version and Episode, its side and the day
/// it states.
#[derive(Debug, Clone)]
enum Statement {
    EndOfValidity {
        aimed: bool,
        pick: usize,
        episode: usize,
    },
    EpisodeRetraction(usize),
    SetRule(Rule),
    StateBound {
        pick: usize,
        episode: usize,
        side: Side,
        at: u32,
    },
}

/// The share of generated Ends of validity aimed at a Version. The other
/// fifth keeps the model's account of refused statements tested (#340).
const AIMED: f64 = 0.8;

/// A Node and a day, by index and in whole days.
type NodeDay = (usize, u32);

/// The Node and day of an End of validity placed after the first `place`
/// transactions of the case. The model reads every Node after them at every
/// day of the axis, and the Store accepts an End of validity of a Node at day
/// `d` only where one Version of it holds at `d - 1` and at `d`. When `aimed`
/// it picks such a Node and day, and otherwise one where none does, both by
/// `pick`. Where there is none of the kind wanted, it takes one of the other.
fn aim(case: &Case, place: usize, aimed: bool, pick: usize) -> NodeDay {
    let reads = reads_after(case, place);
    let (hit, miss): (Vec<NodeDay>, Vec<NodeDay>) = (0..NODE_SCOPES.len())
        .flat_map(|n| (1..=LAST_DAY).map(move |d| (n, d)))
        .partition(|&(n, d)| {
            let (before, here) = (&reads[n][d as usize - 1], &reads[n][d as usize]);
            here.is_some() && here == before
        });
    let candidates = match (aimed, hit.is_empty(), miss.is_empty()) {
        (true, false, _) | (false, _, true) => hit,
        _ => miss,
    };
    candidates[pick % candidates.len()]
}

/// The model's reads of every Node at every day after the first `place`
/// transactions of the case, `reads[node][day]`.
fn reads_after(case: &Case, place: usize) -> Vec<Vec<oracle::Read>> {
    let so_far = Case {
        rule: case.rule,
        episodes: case.episodes.clone(),
        sequence: case.sequence[..place].to_vec(),
        erasures: vec![],
    };
    oracle::reads(&so_far).swap_remove(place - 1)
}

/// The Node, day and stated day of a statement of a bound placed after the
/// first `place` transactions: a day where a Version of the Node holds,
/// picked by `pick`, or day 1 of Node 0 where none does, which the Store
/// refuses. Where `at` is the bound the Version has, it states the next day
/// instead, so that the statement changes the bound: the model does not see
/// precision, and the Store takes a statement of the same instant at another
/// precision as a refinement.
fn aim_bound(case: &Case, place: usize, pick: usize, side: Side, at: u32) -> (usize, u32, u32) {
    let reads = reads_after(case, place);
    let held: Vec<NodeDay> = (0..NODE_SCOPES.len())
        .flat_map(|n| (0..=LAST_DAY).map(move |d| (n, d)))
        .filter(|&(n, d)| reads[n][d as usize].is_some())
        .collect();
    let Some(&(node, day)) = held.get(pick % held.len().max(1)) else {
        return (0, 1, at);
    };
    (node, day, changing(&reads, node, day, side, at))
}

/// The day a statement of a bound states: `at`, or the next day where `at` is
/// the bound the Version of `node` that holds at `day` already has, which the
/// model's reads give. A statement of that same instant stores nothing in the
/// model, which does not see precision, but the Store takes one at another
/// precision as a refinement, and keeps it as the statement taken for the
/// bound, where a lower statement then loses (#576).
fn changing(reads: &[Vec<oracle::Read>], node: usize, day: u32, side: Side, at: u32) -> u32 {
    let read = |d: u32| &reads[node][d as usize];
    let here = read(day);
    let old = match side {
        Side::From => (1..=day).rev().find(|&d| read(d - 1) != here),
        Side::To => (day + 1..=LAST_DAY).find(|&d| read(d) != here),
    };
    if old == Some(at) { at + 1 } else { at }
}

/// The extended cases, checked against the model before every Erasure and
/// after each, with the no-residue checks. `GNOMON_ORACLE_CASES` sets their
/// number, by default [`CASES`].
#[test]
fn as_of_reads_with_ends_of_validity_and_episode_retractions_agree_with_the_model() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (db, store, tenant) = rt.block_on(setup());
    let long = long_run();
    let cases = long.unwrap_or(CASES);
    let mut runner = TestRunner::new(Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    });
    let start = std::time::Instant::now();
    let reads = std::cell::Cell::new(0);
    let result = runner.run(&extended_case(), |case| {
        let (wrong, n, _) = rt.block_on(check(&db, &store, tenant, &case));
        reads.set(reads.get() + n);
        prop_assert!(wrong.is_empty(), "{:#?}", wrong);
        Ok(())
    });
    drop(db);
    result.unwrap();
    println!("{} reads, 0 disagreements", reads.get());
    oracle::report(start.elapsed());
    // The generator aims most Ends of validity at a Version and keeps some
    // that the Store refuses (#340). A long run, with `GNOMON_ORACLE_CASES` set
    // to [`CASES`] or more, asserts that at least half were accepted and some
    // refused. A run of [`CASES`] draws about 45, a quarter of them refused,
    // and would fail by chance in about one run in ten thousand, so a default
    // run, as in CI, only prints the tally above.
    let (accepted, refused) = oracle::ends_of_validity();
    if long.is_some_and(|n| n >= CASES) {
        assert!(
            accepted >= refused && refused > 0,
            "Ends of validity accepted/refused: {accepted}/{refused}"
        );
    }
}

/// A Version the compute step gives, or a run of the model in its shape: its
/// Valid time as the database prints it, its values, and its Citations, each
/// as the property and the Episode's index.
#[derive(Debug, PartialEq)]
struct Candidate {
    from: String,
    to: String,
    values: Map<String, Value>,
    citations: BTreeSet<(String, usize)>,
}

/// A window of the Valid-time axis, in whole days, `None` for an open side.
type Window = (Option<u32>, Option<u32>);

/// The cases of `extended_case()` with three windows each, beside the whole
/// timeline.
fn windowed_case() -> impl Strategy<Value = (Case, Vec<Window>)> {
    let window = (
        proptest::option::weighted(0.8, 0..LAST_DAY),
        proptest::option::weighted(0.8, 1..12u32),
    )
        .prop_map(|(from, len)| (from, len.map(|l| from.unwrap_or(1) + l)));
    (extended_case(), proptest::collection::vec(window, 3))
}

/// A day of the axis as the database prints it, in a UTC session.
fn day_text(d: u32) -> String {
    at(f64::from(d))
        .strftime("%Y-%m-%d %H:%M:%S+00")
        .to_string()
}

/// What the compute step gives for Node `n` over `window` at the Recorded time
/// `known`, in order of Valid time.
async fn computed_versions(
    client: &tokio_postgres::Client,
    tenant: TenantId,
    written: &Written,
    n: usize,
    window: Window,
    known: jiff::Timestamp,
) -> Vec<Candidate> {
    let from = window.0.map_or("-infinity".into(), day_text);
    let to = window.1.map_or("infinity".into(), day_text);
    let rows = client
        .query_typed(
            "select c.valid_from::text, c.valid_to::text, c.props::text,
                    array(select x.property from unnest(c.citations) x
                          order by x.property, x.episode_id),
                    array(select x.episode_id from unnest(c.citations) x
                          order by x.property, x.episode_id)
             from unnest(gnomon.merge_candidates($1, $2, $3, false, $4::timestamptz,
                                                 $5::timestamptz, $6::timestamptz)) c
             order by c.valid_from, c.valid_to",
            &[
                (&tenant.0, Type::UUID),
                (&SCOPES[NODE_SCOPES[n]], Type::TEXT),
                (&written.nodes[n].0, Type::UUID),
                (&from, Type::TEXT),
                (&to, Type::TEXT),
                (&known.to_string(), Type::TEXT),
            ],
        )
        .await
        .unwrap();
    rows.iter()
        .map(|r| {
            let properties: Vec<String> = r.get(3);
            let episodes: Vec<Uuid> = r.get(4);
            let index = |id: Uuid| written.episodes.iter().position(|e| e.0 == id).unwrap();
            Candidate {
                from: r.get(0),
                to: r.get(1),
                values: serde_json::from_str(r.get(2)).unwrap(),
                citations: properties
                    .into_iter()
                    .zip(episodes.into_iter().map(index))
                    .collect(),
            }
        })
        .collect()
}

/// How often the cases of the property over the compute step reach the shapes
/// it is there for. Each count but `cases` and `comparisons` is of cases with
/// at least one comparison of that shape, as the model gives it.
#[derive(Debug, Default)]
struct Shapes {
    cases: usize,
    comparisons: usize,
    /// More than one Version.
    several: usize,
    /// Two Versions that meet, and two with days between them.
    meeting: usize,
    gap: usize,
    /// A Version that cites two Episodes for one property.
    corroborated: usize,
    /// A rule change in the sequence, and a bound statement stored.
    rule_change: usize,
    bound: usize,
    /// The state of #576, a group that states both sides of a boundary held
    /// for a bound one of its rows loses (it was taken in part before the
    /// fix).
    state_576: usize,
    /// The states of #577, a group held so that no Contribution is left with
    /// no Valid time (one was before the fix): first held after a Retraction,
    /// which released a statement, and after a statement of a bound.
    released_577: usize,
    restated_577: usize,
}

impl Shapes {
    /// Fails when a run of at least [`VERSION_CASES`] cases reaches a shape the
    /// property is there for in a smaller share of them than its floor, so that
    /// a change to the generator cannot leave the property vacuous. A run of
    /// 2,048 cases measured the shares 0.74, 0.54, 0.61, 0.12, 0.45 and 0.37
    /// of the first six below, before any sequence was appended. The generator
    /// aims at `state_576` in 30 of 100 cases and at each of the last two in
    /// 20. A run of 128 falls below the floor of `restated_577`, which about
    /// 17 in 100 cases reach, about once in 40,000 runs by chance, below any
    /// other less than about once in a million, and below that of
    /// `corroborated` only when no case at all reaches it.
    fn assert_reached(&self) {
        if self.cases < VERSION_CASES as usize {
            return;
        }
        let floors = [
            ("several", self.several, 0.35),
            ("meeting", self.meeting, 0.25),
            ("gap", self.gap, 0.3),
            ("corroborated", self.corroborated, 0.005),
            ("rule_change", self.rule_change, 0.2),
            ("bound", self.bound, 0.12),
            ("state_576", self.state_576, 0.05),
            ("released_577", self.released_577, 0.05),
            ("restated_577", self.restated_577, 0.05),
        ];
        for (shape, count, floor) in floors {
            #[allow(clippy::cast_precision_loss)]
            let share = count as f64 / self.cases as f64;
            assert!(share >= floor, "{shape}: {share:.2} of {self:#?}");
        }
    }
}

/// Writes the case and compares the compute step with the model for each Node,
/// at each Recorded time the sequence produced, over the whole timeline and
/// over each window. Returns the disagreements.
async fn compare_versions(
    db: &TestDb,
    store: &Store,
    tenant: TenantId,
    case: &Case,
    windows: &[Window],
    shapes: &mut Shapes,
) -> Vec<String> {
    let model = oracle::Versions::of(case);
    let written = write_case(db, store, tenant, case).await;
    let mut wrong = Vec::new();
    if written.accepted != model.accepted {
        wrong.push(format!(
            "the Store accepted {:?}, the model {:?}",
            written.accepted, model.accepted
        ));
    }
    let client = writer_session(db, tenant).await;
    let [mut several, mut meeting, mut gap, mut corroborated] = [false; 4];
    for (t, known) in written.instants.iter().enumerate() {
        let Some(known) = *known else { continue };
        for n in 0..NODE_SCOPES.len() {
            for &window in std::iter::once(&(None, None)).chain(windows) {
                let got = computed_versions(&client, tenant, &written, n, window, known).await;
                let want = model.over(t + 1, n, window);
                shapes.comparisons += 1;
                several |= want.len() > 1;
                meeting |= want.windows(2).any(|w| w[0].to == w[1].from);
                gap |= want.windows(2).any(|w| w[0].to != w[1].from);
                corroborated |= want.iter().any(|v| {
                    v.citations
                        .iter()
                        .zip(v.citations.iter().skip(1))
                        .any(|(a, b)| a.0 == b.0)
                });
                if got != want {
                    wrong.push(format!(
                        "Node {n}, after transaction {}, over {window:?}:\n  compute {got:?}\n  \
                         the model {want:?}",
                        t + 1
                    ));
                }
            }
        }
    }
    client.batch_execute("rollback").await.unwrap();
    shapes.cases += 1;
    shapes.several += usize::from(several);
    shapes.meeting += usize::from(meeting);
    shapes.gap += usize::from(gap);
    shapes.corroborated += usize::from(corroborated);
    shapes.rule_change += usize::from(case.sequence.iter().any(|tx| matches!(tx, Tx::SetRule(_))));
    shapes.bound += usize::from(model.stores_a_bound_statement());
    shapes.state_576 += usize::from(model.holds_a_group_for_a_lost_bound());
    if let Some(group) = model.takes_a_ranked_group_in_part() {
        wrong.push(format!(
            "the model takes the group of transaction {group} in part, which ADR-0008 forbids"
        ));
    }
    let (released, restated) = model.holds_for_an_empty_valid_time();
    shapes.released_577 += usize::from(released);
    shapes.restated_577 += usize::from(restated);
    if let Some(k) = model.leaves_a_valid_time_empty() {
        wrong.push(format!(
            "the model leaves a Contribution with no Valid time after transaction {k}, which \
             ADR-0008 forbids"
        ));
    }
    wrong.extend(written.emptied);
    wrong
}

/// The compute step, `gnomon.merge_candidates`, gives the Versions the model
/// gives: for each Node of an extended case, at every Recorded time the
/// sequence produced and over each window, it returns the Versions the model
/// groups from the days of that window, with the same Valid times, values and
/// Citations. It writes nothing and runs before any Erasure.
/// `GNOMON_ORACLE_CASES` sets the number of cases, by default
/// [`VERSION_CASES`].
#[test]
fn the_compute_step_gives_the_versions_the_model_gives_over_the_same_window() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (db, store, tenant) = rt.block_on(setup());
    let cases = long_run().unwrap_or(VERSION_CASES);
    let mut runner = TestRunner::new(Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    });
    let shapes = std::cell::RefCell::new(Shapes::default());
    let result = runner.run(&windowed_case(), |(case, windows)| {
        let wrong = rt.block_on(compare_versions(
            &db,
            &store,
            tenant,
            &case,
            &windows,
            &mut shapes.borrow_mut(),
        ));
        prop_assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        Ok(())
    });
    drop(db);
    result.unwrap();
    let shapes = shapes.into_inner();
    println!("{shapes:#?}");
    shapes.assert_reached();
}

/// A write to Node 0 over `[from, to)` in whole days, of a name or an Alias.
fn write_of(
    episode: usize,
    from: u32,
    to: Option<u32>,
    name: Option<&'static str>,
    alias: Option<&'static str>,
) -> Write {
    Write {
        node: 0,
        episode,
        from: Some(from),
        to,
        from_day: false,
        to_day: false,
        name: name.map(Some),
        aliases: alias.map(Some),
    }
}

/// The sequence of #576, under ranked merge. Episode 1 (Authority 5) ends
/// Episode 0's "gold" at day 10, Episode 2 writes "platinum" from day 10, and
/// Episode 3 (Authority 1) moves the boundary to day 12. Its statement loses
/// to Episode 1's on the end of "gold", so its group is held whole and
/// "platinum" starts at day 10 as it did: the two sides move together
/// (ADR-0008). Compute and the model both give "gold" to day 10 and
/// "platinum" from it, with no gap.
#[tokio::test]
async fn compute_and_the_model_agree_on_the_sequence_of_576() {
    let (db, store, tenant) = setup().await;
    let case = Case {
        rule: Rule::Ranked,
        episodes: vec![
            traits(0, 1, 0),
            traits(0, 1, 5),
            traits(0, 1, 0),
            traits(0, 1, 1),
            // The Scope of Node 2 and its Edges needs an Episode.
            traits(1, 1, 0),
        ],
        sequence: vec![
            Tx::Writes(vec![write_of(0, 2, Some(14), Some("gold"), None)]),
            Tx::StateBound {
                node: 0,
                episode: 1,
                day: 5,
                side: Side::To,
                at: 10,
            },
            Tx::Writes(vec![write_of(2, 10, None, Some("platinum"), None)]),
            Tx::StateBound {
                node: 0,
                episode: 3,
                day: 5,
                side: Side::To,
                at: 12,
            },
        ],
        erasures: vec![],
    };
    let mut shapes = Shapes::default();
    let windows = [(Some(1), Some(20)), (Some(11), None)];
    let wrong = compare_versions(&db, &store, tenant, &case, &windows, &mut shapes).await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(shapes.state_576, 1);
    let model = oracle::Versions::of(&case);
    assert_eq!(model.accepted, [true; 4]);
    let gold_then_platinum: Vec<_> = model
        .over(4, 0, (Some(1), Some(20)))
        .into_iter()
        .map(|v| (v.from, v.to))
        .collect();
    assert_eq!(
        gold_then_platinum,
        [(day_text(2), day_text(10)), (day_text(10), day_text(20))]
    );
}

/// The sequence of #576 under a rule change, where the rule that orders a bound
/// is chosen by the latest statement that is not held for Authority, and a
/// group held for a lost bound still counts for that choice (ADR-0055).
/// Episode 1 (Authority 5) ends "gold" at day 8 under ranked merge. Episode 2
/// (Authority 0) ends it at day 10 under latest-wins, and wins. Episode 3
/// writes "platinum" from day 10. Episode 4 (Authority 3) states day 12
/// under ranked merge, where "gold" ends and "platinum" starts. Its statement
/// is the latest that counts, so ranked merge orders the end of "gold": Episode
/// 1's day 8 is taken and Episode 4's group is held whole. "platinum" starts at
/// day 10. Were the held group left out of that choice, latest-wins would take
/// Episode 2's day 10, and Episode 1's statement would be the one held, and the
/// result would depend on where the resolution began. Compute and the model
/// give one result.
#[tokio::test]
async fn compute_and_the_model_agree_on_the_sequence_of_576_under_mixed_rules() {
    let (db, store, tenant) = setup().await;
    let state = |episode, at| Tx::StateBound {
        node: 0,
        episode,
        day: 5,
        side: Side::To,
        at,
    };
    let case = Case {
        rule: Rule::Ranked,
        episodes: vec![
            traits(0, 1, 0),
            traits(0, 1, 5),
            traits(0, 1, 0),
            traits(0, 1, 0),
            traits(0, 1, 3),
            // The Scope of Node 2 and its Edges needs an Episode.
            traits(1, 1, 0),
        ],
        sequence: vec![
            Tx::Writes(vec![write_of(0, 2, Some(20), Some("gold"), None)]),
            state(1, 8),
            Tx::SetRule(Rule::LatestWins),
            state(2, 10),
            Tx::Writes(vec![write_of(3, 10, None, Some("platinum"), None)]),
            Tx::SetRule(Rule::Ranked),
            state(4, 12),
        ],
        erasures: vec![],
    };
    let mut shapes = Shapes::default();
    let windows = [(Some(1), Some(30)), (Some(9), None)];
    let wrong = compare_versions(&db, &store, tenant, &case, &windows, &mut shapes).await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(shapes.state_576, 1);
    let model = oracle::Versions::of(&case);
    assert_eq!(model.accepted, [true; 7]);
    let versions: Vec<_> = model
        .over(7, 0, (Some(1), Some(30)))
        .into_iter()
        .map(|v| (v.from, v.to))
        .collect();
    assert_eq!(
        versions,
        [(day_text(2), day_text(8)), (day_text(10), day_text(30))]
    );
}

/// The first sequence of #577, under ranked merge. Episode 2 (Authority 2)
/// ends the Version of Episode 0's name and Episode 1's Alias at day 6, held
/// because Episode 1 (Authority 3) outranks it. Episode 3 (Authority 3) starts
/// it at day 8. Retracting Episode 1 releases the end, which would leave the
/// name's Contribution running from day 8 to day 6. Episode 3 outranks
/// Episode 2, so the end stays held (ADR-0008) and the name holds from day 8.
/// Compute and the model both give that.
#[tokio::test]
async fn compute_and_the_model_agree_on_the_sequence_of_577() {
    let (db, store, tenant) = setup().await;
    let case = Case {
        rule: Rule::Ranked,
        episodes: vec![
            traits(0, 1, 0),
            traits(0, 1, 3),
            traits(0, 1, 2),
            traits(0, 1, 3),
            // The Scope of Node 2 and its Edges needs an Episode.
            traits(1, 1, 0),
        ],
        sequence: vec![
            Tx::Writes(vec![write_of(0, 2, Some(14), Some("gold"), None)]),
            Tx::Writes(vec![write_of(1, 2, Some(14), None, Some("five"))]),
            Tx::StateBound {
                node: 0,
                episode: 2,
                day: 3,
                side: Side::To,
                at: 6,
            },
            Tx::StateBound {
                node: 0,
                episode: 3,
                day: 3,
                side: Side::From,
                at: 8,
            },
            Tx::EpisodeRetraction(1),
        ],
        erasures: vec![],
    };
    let mut shapes = Shapes::default();
    let windows = [(Some(1), Some(20)), (Some(7), None)];
    let wrong = compare_versions(&db, &store, tenant, &case, &windows, &mut shapes).await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!((shapes.released_577, shapes.restated_577), (1, 0));
    let model = oracle::Versions::of(&case);
    assert_eq!(model.accepted, [true; 5]);
    let versions: Vec<_> = model
        .over(5, 0, (None, None))
        .into_iter()
        .map(|v| (v.from, v.to))
        .collect();
    assert_eq!(versions, [(day_text(8), day_text(14))]);
}

/// The second sequence of #577, of bound statements alone. Episode 1
/// (Authority 5) ends "gold" at day 8 under ranked merge. Under latest-wins,
/// Episode 2 moves the end to day 15 and Episode 3 states a start of day 10.
/// Episode 4's ranked statement then orders the end by Authority, so day 8
/// comes back. Episode 1 outranks Episode 3, so the start is skipped and
/// "gold" holds from day 2 to day 8. Compute and the model both give that.
#[tokio::test]
async fn compute_and_the_model_agree_on_the_sequence_of_577_of_bound_statements_alone() {
    let (db, store, tenant) = setup().await;
    let state = |episode, day, side, at| Tx::StateBound {
        node: 0,
        episode,
        day,
        side,
        at,
    };
    let case = Case {
        rule: Rule::LatestWins,
        episodes: vec![
            traits(0, 1, 0),
            traits(0, 1, 5),
            traits(0, 1, 0),
            traits(0, 1, 0),
            traits(0, 1, 0),
            // The Scope of Node 2 and its Edges needs an Episode.
            traits(1, 1, 0),
        ],
        sequence: vec![
            Tx::Writes(vec![write_of(0, 2, Some(20), Some("gold"), None)]),
            Tx::SetRule(Rule::Ranked),
            state(1, 5, Side::To, 8),
            Tx::SetRule(Rule::LatestWins),
            state(2, 5, Side::To, 15),
            state(3, 5, Side::From, 10),
            Tx::SetRule(Rule::Ranked),
            state(4, 12, Side::To, 14),
        ],
        erasures: vec![],
    };
    let mut shapes = Shapes::default();
    let windows = [(Some(1), Some(30)), (Some(9), None)];
    let wrong = compare_versions(&db, &store, tenant, &case, &windows, &mut shapes).await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!((shapes.released_577, shapes.restated_577), (0, 1));
    let model = oracle::Versions::of(&case);
    assert_eq!(model.accepted, [true; 8]);
    let versions: Vec<_> = model
        .over(8, 0, (None, None))
        .into_iter()
        .map(|v| (v.from, v.to))
        .collect();
    assert_eq!(versions, [(day_text(2), day_text(8))]);
}

/// The reproduction of #335. Episode 0 states a name and Episode 1 an Alias
/// over the same days, so one Version holds both. Episode 0 ends it at day 5,
/// and its statement row names that Version. Erasing Episode 1 replays the
/// Node and deletes the Version, and the no-residue checks must find no
/// statement row naming it.
#[tokio::test]
async fn an_end_of_validity_names_no_version_an_erasure_deleted() {
    let (db, store, tenant) = setup().await;
    let write = |episode, name, aliases| Write {
        node: 0,
        episode,
        from: Some(1),
        to: Some(10),
        from_day: false,
        to_day: false,
        name,
        aliases,
    };
    let case = Case {
        rule: Rule::LatestWins,
        episodes: vec![traits(0, 1, 0), traits(0, 1, 0), traits(1, 1, 0)],
        sequence: vec![
            Tx::Writes(vec![write(0, Some(Some("a")), None)]),
            Tx::Writes(vec![write(1, None, Some(Some("x")))]),
            Tx::EndOfValidity {
                node: 0,
                episode: 0,
                at: 5,
            },
        ],
        erasures: vec![Erasure::Episode(1)],
    };
    let (wrong, _, ran) = check(&db, &store, tenant, &case).await;
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(ran, [1, 0, 0, 0]);
}

/// The case the random sequences shrank to with `PROPTEST_RNG_SEED=1`. Node
/// 2's Version of "a" from day 10 on is current when Episode 3 states a null
/// Alias before day 2, and that write leaves it open. Erasing Episode 3 once
/// deleted the Version's token and name rows and indexed it again nowhere, so
/// neither full-text Search nor Resolution found the Node.
#[tokio::test]
async fn erasing_an_episode_keeps_the_search_text_of_a_current_version_it_never_closed() {
    let (db, store, tenant) = setup().await;
    let case = Case {
        rule: Rule::LatestWins,
        episodes: vec![
            traits(0, 1, 2),
            traits(0, 1, 2),
            traits(1, 3, 0),
            traits(1, 3, 1),
        ],
        sequence: vec![
            Tx::Writes(vec![Write {
                node: 2,
                episode: 2,
                from: Some(10),
                to: None,
                from_day: false,
                to_day: false,
                name: Some(Some("a")),
                aliases: None,
            }]),
            Tx::Writes(vec![Write {
                node: 2,
                episode: 3,
                from: None,
                to: Some(2),
                from_day: false,
                to_day: false,
                name: None,
                aliases: Some(None),
            }]),
        ],
        erasures: vec![
            Erasure::Episode(3),
            Erasure::Episode(2),
            Erasure::Episode(1),
            Erasure::Episode(0),
        ],
    };
    let (wrong, _, ran) = check(&db, &store, tenant, &case).await;
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(ran, [4, 0, 0, 0]);
}

/// The case of issue #99, which the random sequences shrank to. One of its
/// Erasures adds texts to the net count of the Scope `support` and removes
/// words from it. The commit once proposed that net change as a new row of
/// the Scope's totals, which the row's check refused although the row exists.
#[tokio::test]
async fn an_erasure_that_adds_texts_and_removes_words_commits() {
    let (db, store, tenant) = setup().await;
    let write = |episode, from, to, name, aliases| Write {
        node: 1,
        episode,
        from,
        to,
        from_day: false,
        to_day: false,
        name,
        aliases: Some(Some(aliases)),
    };
    let case = Case {
        rule: Rule::LatestWins,
        episodes: vec![
            traits(0, 3, 1),
            traits(0, 3, 0),
            traits(1, 3, 0),
            traits(1, 2, 0),
        ],
        sequence: vec![
            Tx::Writes(vec![write(0, None, None, None, "y")]),
            Tx::Writes(vec![
                write(0, Some(6), Some(7), None, "x"),
                write(1, Some(1), None, Some(Some("a")), "x"),
            ]),
        ],
        erasures: vec![
            Erasure::Episode(1),
            Erasure::Episode(0),
            Erasure::Episode(3),
            Erasure::Episode(2),
        ],
    };
    let (wrong, _, ran) = check(&db, &store, tenant, &case).await;
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(ran, [4, 0, 0, 0]);
}

/// A user of both Scopes, who writes and reads every Node and Edge.
fn user_of_both_scopes(store: &Store, tenant: TenantId) -> gnomon::Caller<'_> {
    let claims = json!({
        "role": "authenticated",
        "app_metadata": { "tenant_id": tenant.0.to_string(), "scopes": SCOPES }
    });
    match claims {
        Value::Object(m) => store.as_user(m),
        _ => unreachable!(),
    }
}

/// Whether a Node or Edge row exists, read past RLS.
async fn exists(db: &TestDb, table: &str, id: Uuid) -> bool {
    db.admin()
        .await
        .query_typed(
            &format!("select from gnomon.{table} where id = $1"),
            &[(&id, Type::UUID)],
        )
        .await
        .unwrap()
        .len()
        == 1
}

/// The IDs of every Episode, Node, Edge and Version of the Tenant, read past
/// RLS, in that order.
async fn ids(db: &TestDb, tenant: TenantId) -> [Vec<Uuid>; 4] {
    let admin = db.admin().await;
    let mut out: [Vec<Uuid>; 4] = Default::default();
    for (i, table) in ["episode", "node", "edge", "version"].iter().enumerate() {
        out[i] = admin
            .query_typed(
                &format!("select id from gnomon.{table} where tenant_id = $1"),
                &[(&tenant.0, Type::UUID)],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
    }
    out
}

/// Checks that an Erasure left no residue. What it removed comes from the
/// rows before and after it, because the Erasure of a Node names no Edge of
/// a Scope its caller cannot see. The Versions it recomputed are those that
/// survive of the Nodes and Edges it reports recomputing.
async fn assert_erasure_left_no_residue(
    db: &TestDb,
    tenant: TenantId,
    before: &[Vec<Uuid>; 4],
    recomputed_of: &[Uuid],
) {
    let after = ids(db, tenant).await;
    let gone: Vec<Vec<Uuid>> = before
        .iter()
        .zip(&after)
        .map(|(b, a)| b.iter().filter(|id| !a.contains(id)).copied().collect())
        .collect();
    let admin = db.admin().await;
    let recomputed: Vec<Uuid> = admin
        .query_typed(
            "select id from gnomon.version
             where tenant_id = $1 and versioned_id = any($2) and id = any($3)",
            &[
                (&tenant.0, Type::UUID),
                (&recomputed_of, Type::UUID_ARRAY),
                (&before[3], Type::UUID_ARRAY),
            ],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_no_residue(
        &admin,
        &Residue {
            episodes: &gone[0],
            nodes: &gone[1],
            edges: &gone[2],
            versions: &gone[3],
            recomputed: &recomputed,
            markers: &[],
        },
    )
    .await;
}

/// What writing a case stored: the Episodes, Nodes and Edges by index, and
/// for each transaction whether the Store accepted it and its Recorded time,
/// where it has one.
struct Written {
    episodes: Vec<EpisodeId>,
    nodes: Vec<NodeId>,
    edges: Vec<EdgeId>,
    accepted: Vec<bool>,
    instants: Vec<Option<jiff::Timestamp>>,
    /// Each Contribution a transaction left with no Valid time.
    emptied: Vec<String>,
}

/// The Contributions of the case's Nodes that the Store leaves with no Valid
/// time, which is none (ADR-0008, #577), each as the merge reads its bounds
/// now, and `after` what. Only one that a bound statement names can be, since
/// a Contribution's own Valid time is not empty.
async fn emptied(
    admin: &tokio_postgres::Client,
    tenant: TenantId,
    nodes: &[NodeId],
    after: &str,
) -> Vec<String> {
    let nodes: Vec<Uuid> = nodes.iter().map(|n| n.0).collect();
    admin
        .query_typed(
            "select c.id, f.bound_at::text, t.bound_at::text
             from gnomon.contribution c
             cross join lateral gnomon.contribution_bound(c.tenant_id, c.id, 'from') f
             cross join lateral gnomon.contribution_bound(c.tenant_id, c.id, 'to') t
             where c.tenant_id = $1 and c.versioned_id = any($2) and f.bound_at >= t.bound_at
               and exists (select from gnomon.bound_statement b
                           where b.tenant_id = c.tenant_id and b.contribution_id = c.id)
               and not exists (select from gnomon.episode_retraction r
                               where r.tenant_id = c.tenant_id and r.episode_id = c.episode_id)",
            &[(&tenant.0, Type::UUID), (&nodes, Type::UUID_ARRAY)],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| {
            let (id, from, to): (i64, String, String) = (r.get(0), r.get(1), r.get(2));
            format!("after {after}: Contribution {id} is left [{from}, {to})")
        })
        .collect()
}

/// Writes the case's Episodes, its Nodes and Edges, and its transactions.
async fn write_case(db: &TestDb, store: &Store, tenant: TenantId, case: &Case) -> Written {
    let writer = user_of_both_scopes(store, tenant);
    let mut episodes: Vec<EpisodeId> = Vec::new();
    for (i, s) in case.episodes.iter().enumerate() {
        episodes.push(
            writer
                .record_episode(&NewEpisode {
                    tenant: Some(tenant),
                    scope: Scope::new(SCOPES[s.scope]),
                    content: format!("Episode {i}: {s:?}"),
                    reference_time: at(f64::from(s.reference_day)),
                    authority: Some(s.authority),
                })
                .await
                .unwrap(),
        );
    }
    let worker = store.as_worker(tenant, Scope::new(SCOPES[0]), None);
    let set_rule = |rule: Rule| {
        let rule = match rule {
            Rule::Ranked => MergeRule::Ranked,
            Rule::LatestWins => MergeRule::Recency,
        };
        worker.set_merge_rule(tenant, KIND, rule)
    };
    set_rule(case.rule).await.unwrap();
    // The Nodes start bare, so every value they hold is one a write states.
    let mut client = db.login().await;
    let tx = client.transaction().await.unwrap();
    tx.batch_execute("set local role authenticated")
        .await
        .unwrap();
    tx.query_typed(
        "select set_config('request.jwt.claims', $1, true)",
        &[(
            &json!({
                "role": "authenticated",
                "app_metadata": { "tenant_id": tenant.0.to_string(), "scopes": SCOPES }
            })
            .to_string(),
            Type::TEXT,
        )],
    )
    .await
    .unwrap();
    let mut nodes = Vec::new();
    for scope in NODE_SCOPES {
        let id: Uuid = tx
            .query_typed(
                "select gnomon.create_node($1, $2, $3)",
                &[
                    (&tenant.0, Type::UUID),
                    (&SCOPES[scope], Type::TEXT),
                    (&KIND, Type::TEXT),
                ],
            )
            .await
            .unwrap()[0]
            .get(0);
        nodes.push(NodeId(id));
    }
    tx.commit().await.unwrap();
    let mut edges: Vec<EdgeId> = Vec::new();
    for EdgeAt {
        scope,
        source,
        target,
    } in EDGES
    {
        edges.push(
            writer
                .create_edge(
                    &NewEdge {
                        tenant: Some(tenant),
                        scope: Scope::new(SCOPES[scope]),
                        kind: ROOT_EDGE_KIND.into(),
                        source: nodes[source],
                        target: nodes[target],
                    },
                    &Patch::new(
                        episodes[first_episode(case, scope)],
                        ValidTime::UNKNOWN,
                        Map::new(),
                    ),
                )
                .await
                .unwrap()
                .0,
        );
    }

    // Whether the Store accepted each transaction, and the Recorded time of
    // each it accepted that has one. A refusal is `InvalidWrite`.
    let mut accepted: Vec<bool> = Vec::new();
    let mut instants = Vec::new();
    let mut left_empty = Vec::new();
    let admin = db.admin().await;
    for (t, tx) in case.sequence.iter().enumerate() {
        let outcome = match tx {
            Tx::SetRule(rule) => {
                set_rule(*rule).await.unwrap();
                oracle::tally(tx, true);
                accepted.push(true);
                // A rule change changes no Version, and the reads after the
                // transaction before it cover it.
                instants.push(None);
                continue;
            }
            &Tx::StateBound {
                node,
                episode,
                day,
                side,
                at: d,
            } => {
                let version = writer
                    .read_node(tenant, nodes[node], AsOf::current(at(f64::from(day))))
                    .await
                    .unwrap();
                match version {
                    Some(v) => writer
                        .state_bound(
                            tenant,
                            nodes[node],
                            &BoundStatement {
                                episode: episodes[episode],
                                version: v.id,
                                side: match side {
                                    Side::From => BoundSide::Start,
                                    Side::To => BoundSide::End,
                                },
                                bound: Bound::At(at(f64::from(d))),
                            },
                        )
                        .await
                        .map(|o| o.recorded_at),
                    // No Version to name: the caller cannot state the bound.
                    None => Err(gnomon::Error::InvalidWrite("no Version holds".into())),
                }
            }
            Tx::Writes(ws) => {
                let batch: Vec<_> = ws
                    .iter()
                    .map(|w| {
                        (
                            nodes[w.node],
                            Patch::new(episodes[w.episode], w.bounds().valid_time(), w.values()),
                        )
                    })
                    .collect();
                writer
                    .write_nodes(tenant, &batch)
                    .await
                    .map(|o| o[0].recorded_at)
            }
            Tx::EndOfValidity {
                node,
                episode,
                at: d,
            } => writer
                .end_node_validity(
                    tenant,
                    nodes[*node],
                    &EndOfValidity {
                        episode: episodes[*episode],
                        at: Bound::At(at(f64::from(*d))),
                    },
                )
                .await
                .map(|o| o.recorded_at),
            Tx::EpisodeRetraction(e) => writer
                .retract_episode(tenant, episodes[*e])
                .await
                .map(|r| r.recorded_at),
        };
        oracle::tally(tx, outcome.is_ok());
        match outcome {
            Ok(i) => instants.push(Some(i)),
            Err(gnomon::Error::InvalidWrite(_)) => instants.push(None),
            Err(e) => panic!("{tx:?}: {e:?}"),
        }
        accepted.push(outcome.is_ok());
        // Only a bound statement or a Retraction releases or reorders one, so
        // only those can leave a Contribution with no Valid time.
        if matches!(tx, Tx::StateBound { .. } | Tx::EpisodeRetraction(_)) {
            let after = format!("transaction {}", t + 1);
            left_empty.extend(emptied(&admin, tenant, &nodes, &after).await);
        }
    }

    Written {
        episodes,
        nodes,
        edges,
        accepted,
        instants,
        emptied: left_empty,
    }
}

/// Writes the case, runs its Erasures in turn and compares the reads before
/// the first and after each with the model. After each Erasure it runs the
/// no-residue checks. Returns the disagreements, the number of reads made and
/// the number of Erasures of Episodes, Nodes, Edges and Scopes that ran.
async fn check(
    db: &TestDb,
    store: &Store,
    tenant: TenantId,
    case: &Case,
) -> (Vec<String>, usize, [usize; 4]) {
    let expected = oracle::expect(case);
    let writer = user_of_both_scopes(store, tenant);
    let Written {
        episodes,
        nodes,
        edges,
        accepted,
        instants,
        emptied: mut wrong,
    } = write_case(db, store, tenant, case).await;
    let admin = db.admin().await;

    // Precision is outside the model, and the precision check knows writes
    // alone.
    let writes_alone = case.sequence.iter().all(|tx| matches!(tx, Tx::Writes(_)));
    if accepted != expected.accepted {
        wrong.push(format!(
            "the Store accepted {accepted:?}, the model {:?}",
            expected.accepted
        ));
    }

    let mut reads = 0;
    let mut ran = [0usize; 4];
    let mut erased = Erased::default();
    // Step 0 reads before any Erasure, and step `s` after the first `s`.
    let steps = std::iter::once(None).chain(case.erasures.iter().copied().map(Some));
    for (step, erasure) in steps.enumerate() {
        if let Some(erasure) = erasure {
            // An Erasure of something already gone is skipped, as a caller
            // that found it gone would skip it.
            let before = ids(db, tenant).await;
            let mut recomputed_of = Vec::new();
            match erasure {
                Erasure::Episode(e) => {
                    if erased.is_episode_erased(case, e) {
                        continue;
                    }
                    let scope = Scope::new(SCOPES[case.episodes[e].scope]);
                    let done = store
                        .as_worker(tenant, scope, None)
                        .erase_episode(tenant, episodes[e])
                        .await
                        .unwrap();
                    recomputed_of.extend(done.recomputed_nodes.iter().map(|n| n.0));
                    recomputed_of.extend(done.recomputed_edges.iter().map(|k| k.0));
                    erased.episodes.push(e);
                    ran[0] += 1;
                }
                Erasure::Node(n) => {
                    if !exists(db, "node", nodes[n].0).await {
                        continue;
                    }
                    store
                        .as_worker(tenant, Scope::new(SCOPES[NODE_SCOPES[n]]), None)
                        .erase_node(tenant, nodes[n])
                        .await
                        .unwrap();
                    erased.nodes.push(n);
                    ran[1] += 1;
                }
                Erasure::Edge(k) => {
                    if !exists(db, "edge", edges[k].0).await {
                        continue;
                    }
                    store
                        .as_worker(tenant, Scope::new(SCOPES[EDGES[k].scope]), None)
                        .erase_edge(tenant, edges[k])
                        .await
                        .unwrap();
                    erased.edges.push(k);
                    ran[2] += 1;
                }
                Erasure::Scope(s) => {
                    if erased.scopes.contains(&s) {
                        continue;
                    }
                    let scope = Scope::new(SCOPES[s]);
                    store
                        .as_worker(tenant, scope.clone(), None)
                        .erase_scope(tenant, &scope)
                        .await
                        .unwrap();
                    erased.scopes.push(s);
                    ran[3] += 1;
                }
            }
            wrong.extend(emptied(&admin, tenant, &nodes, &format!("{erasure:?}")).await);
            assert_erasure_left_no_residue(db, tenant, &before, &recomputed_of).await;
            assert_search_counts_match_the_token_rows(&db.admin().await).await;
        }
        wrong.extend(whole_timeline_changes(db, tenant, &nodes, &edges, &erased).await);
        for (k, edge) in edges.iter().enumerate() {
            let got = exists(db, "edge", edge.0).await;
            if got != expected.steps[step].edges[k] {
                wrong.push(format!(
                    "{erased:?}: Edge {k} exists is {got}, the model {}",
                    expected.steps[step].edges[k]
                ));
            }
        }
        // Every known-at instant, and the current belief. A refused
        // transaction has none: a read at the one before it covers it.
        let known: Vec<(usize, AsOf)> = instants
            .iter()
            .enumerate()
            .filter_map(|(t, i)| i.map(|i| (t + 1, AsOf::at(at(0.0), i))))
            .chain([(case.sequence.len(), AsOf::current(at(0.0)))])
            .collect();
        for (txs, as_of) in known {
            let mut previous: Vec<Option<gnomon::NodeVersion>> = vec![None; nodes.len()];
            for day in 0..=LAST_DAY {
                let d = f64::from(day);
                let as_of = AsOf {
                    valid_at: at(d),
                    ..as_of
                };
                let read = writer.read_nodes(tenant, &nodes, as_of).await.unwrap();
                reads += 1;
                for (n, node) in nodes.iter().enumerate() {
                    let version = read.iter().find(|v| v.node == *node).cloned();
                    let got = version.as_ref().map(|v| v.values.clone());
                    let want = &expected.steps[step].reads[txs - 1][n][day as usize];
                    if got != *want {
                        wrong.push(format!(
                            "{erased:?}, Node {n}, after transaction {txs}, at day {d}: \
                             read {got:?}, the model {want:?}"
                        ));
                    }
                    if let (true, Some(v)) = (writes_alone, &version) {
                        let (valid_time, uncertain) =
                            bounds::expected(&remaining(case, n, txs, &erased), v.valid_time, d);
                        if (v.valid_time, v.uncertain) != (valid_time, uncertain) {
                            wrong.push(format!(
                                "{erased:?}, Node {n}, after transaction {txs}, at day {d}: \
                                 read {:?} uncertain {}, bounds {valid_time:?} uncertain \
                                 {uncertain}",
                                v.valid_time, v.uncertain
                            ));
                        }
                    }
                    if let (Some(p), Some(v)) = (&previous[n], &version)
                        && p.values == v.values
                        && p.id != v.id
                    {
                        wrong.push(format!(
                            "{erased:?}, Node {n}, after transaction {txs}: Versions {} \
                                 and {} meet at day {d} with equal values",
                            p.id, v.id
                        ));
                    }
                    previous[n] = version;
                }
            }
        }
    }
    (wrong, reads, ran)
}

/// A connection in a transaction as `gnomon_writer`, the role the write
/// functions run as, with the claims of a caller of both Scopes, and UTC for
/// the bounds as text.
async fn writer_session(db: &TestDb, tenant: TenantId) -> tokio_postgres::Client {
    let claims = json!({
        "role": "authenticated",
        "app_metadata": { "tenant_id": tenant.0.to_string(), "scopes": SCOPES }
    })
    .to_string();
    let client = db.admin().await;
    client
        .batch_execute("begin; set local role gnomon_writer; set local timezone = 'UTC'")
        .await
        .unwrap();
    client
        .query_typed(
            "select set_config('request.jwt.claims', $1, true)",
            &[(&claims, Type::TEXT)],
        )
        .await
        .unwrap();
    client
}

/// What recomputing the whole timeline of each Node and Edge that remains
/// would change (ADR-0055: it changes nothing). The merge runs as the role
/// the write functions run as, with a caller's claims, in a transaction that
/// is rolled back.
async fn whole_timeline_changes(
    db: &TestDb,
    tenant: TenantId,
    nodes: &[NodeId],
    edges: &[EdgeId],
    erased: &Erased,
) -> Vec<String> {
    let mut targets = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        if exists(db, "node", n.0).await {
            targets.push((format!("Node {i}"), n.0, false));
        }
    }
    for (i, e) in edges.iter().enumerate() {
        if exists(db, "edge", e.0).await {
            targets.push((format!("Edge {i}"), e.0, true));
        }
    }
    let admin = writer_session(db, tenant).await;
    let mut wrong = Vec::new();
    for (name, id, is_edge) in targets {
        let row = admin
            .query_typed(
                "select changed, opened from gnomon.recompute_versions($1, $2, $3, '-infinity', \
                 'infinity')",
                &[
                    (&tenant.0, Type::UUID),
                    (&id, Type::UUID),
                    (&is_edge, Type::BOOL),
                ],
            )
            .await
            .unwrap_or_else(|e| panic!("{erased:?}: recomputing {name}: {e:?}"));
        let (changed, opened): (bool, Vec<Uuid>) = (row[0].get(0), row[0].get(1));
        if changed {
            wrong.push(format!(
                "{erased:?}: recomputing the whole timeline of {name} changed its Versions, \
                 opening {opened:?}"
            ));
        }
    }
    admin.batch_execute("rollback").await.unwrap();
    wrong
}

/// The number of cases of each property test, and the default of
/// `GNOMON_ORACLE_CASES`. It keeps each property test well inside the eight
/// minutes `.config/nextest.toml` gives each test of this binary.
const CASES: u32 = 32;

/// The last day of the Valid-time axis the reads cover.
const LAST_DAY: u32 = 32;

/// The default number of cases of the property over the compute step. A case
/// writes one sequence and erases nothing, so it takes far less than a case of
/// the other two properties.
const VERSION_CASES: u32 = 128;

/// The number of cases `GNOMON_ORACLE_CASES` asks for, if it is set.
fn long_run() -> Option<u32> {
    std::env::var("GNOMON_ORACLE_CASES").ok().map(|v| {
        v.parse()
            .unwrap_or_else(|_| panic!("GNOMON_ORACLE_CASES is not a whole number: {v}"))
    })
}

/// The reference model of `crates/gnomon-model`, the test's only merge oracle
/// (ADR-0031), with the test's case as the model takes it and the model's
/// reads as the Store returns them.
mod oracle {
    use super::{
        Candidate, Case, EDGES, Erasure, LAST_DAY, NODE_SCOPES, Tx, Window, Write, day_text,
    };
    use gnomon_model::{self as model, Day, Outcome, Property};
    use serde_json::{Map, Value, json};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    /// Time spent in the model, in nanoseconds, and the number of runs.
    pub static NANOS: AtomicU64 = AtomicU64::new(0);
    pub static RUNS: AtomicU64 = AtomicU64::new(0);

    /// One read: the Version's values, or `None` where there is none.
    pub type Read = Option<Map<String, Value>>;

    pub struct Step {
        pub edges: Vec<bool>,
        /// `reads[k - 1][node][day]`, the read after `k` transactions.
        pub reads: Vec<Vec<Vec<Read>>>,
    }

    pub struct Expected {
        pub accepted: Vec<bool>,
        pub steps: Vec<Step>,
    }

    /// What the model stores of a case, for the Versions of its Nodes before
    /// any Erasure.
    pub struct Versions {
        case: model::Case,
        stored: model::Stored,
        pub accepted: Vec<bool>,
    }

    /// The end of the days the model groups where a window has no end. Every
    /// bound the generator states lies between day 1 and [`LAST_DAY`], so day 0
    /// reads as the unknown start does, and this day as the open end does.
    const END: u32 = LAST_DAY + 2;

    impl Versions {
        pub fn of(case: &Case) -> Versions {
            let case = input(case);
            let (accepted, stored) = model::elaborate(&case);
            Versions {
                case,
                stored,
                accepted,
            }
        }

        /// The Versions of Node `n` over `window` after `k` transactions.
        pub fn over(&self, k: usize, n: usize, window: Window) -> Vec<Candidate> {
            let days = Day::from(window.0.unwrap_or(0))..Day::from(window.1.unwrap_or(END));
            let none = model::Erased::default();
            let text = |d: Day| day_text(u32::try_from(d).unwrap());
            model::runs(&self.case, &self.stored, &none, k, n, days.clone())
                .into_iter()
                .map(|run| Candidate {
                    from: if window.0.is_none() && run.start == days.start {
                        "-infinity".into()
                    } else {
                        text(run.start)
                    },
                    to: if window.1.is_none() && run.stop == days.end {
                        "infinity".into()
                    } else {
                        text(run.stop)
                    },
                    values: read(&run.values).unwrap(),
                    citations: run
                        .citations
                        .into_iter()
                        .map(|(p, e)| (name(p).to_string(), e))
                        .collect(),
                })
                .collect()
        }

        pub fn stores_a_bound_statement(&self) -> bool {
            !self.stored.bounds.is_empty()
        }

        /// Whether a group that states both sides of a boundary, an end and a
        /// start, is held at the end of the sequence because a row of it is
        /// not the statement taken for its bound (#576), and not so that no
        /// Contribution is left with no Valid time (#577).
        pub fn holds_a_group_for_a_lost_bound(&self) -> bool {
            let (c, s) = (&self.case, &self.stored);
            let (none, k) = (model::Erased::default(), c.sequence.len());
            let empty = model::groups_held_for_an_empty_valid_time(c, s, &none, k);
            model::groups_held_for_a_bound(c, s, &none, k)
                .into_iter()
                .filter(|tx| !empty.contains(tx))
                .any(|tx| {
                    [model::Side::From, model::Side::To]
                        .iter()
                        .all(|&side| s.bounds.iter().any(|b| b.tx == tx && b.side == side))
                })
        }

        /// The transaction of a group recorded under ranked merge of which
        /// one row is the statement taken for its bound and another is not,
        /// for Contributions that count at the end of the sequence. A group
        /// is taken whole or held whole (ADR-0008, #576). A group recorded
        /// under latest-wins is never held, so it can lose a bound to a ranked
        /// statement of a later transaction and be taken in part.
        pub fn takes_a_ranked_group_in_part(&self) -> Option<usize> {
            let (c, s) = (&self.case, &self.stored);
            let (none, k) = (model::Erased::default(), c.sequence.len());
            (0..k).find(|&tx| {
                let taken: Vec<bool> = s
                    .bounds
                    .iter()
                    .filter(|b| {
                        b.tx == tx
                            && b.rule == model::Rule::Ranked
                            && model::counts(c, s, &none, k, &s.contributions[b.contribution])
                    })
                    .map(|b| model::taken(c, s, &none, k, b.contribution, b.side) == Some(*b))
                    .collect();
                taken.contains(&true) && taken.contains(&false)
            })
        }

        /// The first number of transactions after which a Contribution that
        /// counts is left a Valid time that holds no day, which none is
        /// (#577).
        pub fn leaves_a_valid_time_empty(&self) -> Option<usize> {
            let (c, s) = (&self.case, &self.stored);
            let none = model::Erased::default();
            (1..=c.sequence.len()).find(|&k| {
                (0..s.contributions.len()).any(|i| {
                    let v = model::valid(c, s, &none, k, i);
                    model::counts(c, s, &none, k, &s.contributions[i])
                        && matches!((v.start, v.stop), (Some(from), Some(to)) if from >= to)
                })
            })
        }

        /// Whether a group is first held for an empty Valid time after an
        /// Episode Retraction, and whether one is after a statement of a bound
        /// (#577).
        pub fn holds_for_an_empty_valid_time(&self) -> (bool, bool) {
            let (c, s) = (&self.case, &self.stored);
            let none = model::Erased::default();
            let (mut released, mut restated) = (false, false);
            let mut before: Vec<usize> = vec![];
            for k in 1..=c.sequence.len() {
                let held = model::groups_held_for_an_empty_valid_time(c, s, &none, k);
                if held.iter().any(|tx| !before.contains(tx)) {
                    match c.sequence[k - 1] {
                        model::Tx::RetractEpisode(_) => released = true,
                        model::Tx::StateBound { .. } => restated = true,
                        _ => {}
                    }
                }
                before = held;
            }
            (released, restated)
        }
    }

    /// A property's name as the Store has it.
    fn name(p: Property) -> &'static str {
        match p {
            Property::Name => "name",
            Property::Aliases => "aliases",
        }
    }

    /// A write as the model takes it: each value is its token, so an Alias is
    /// `x` where the Store takes `["x"]`.
    fn write(w: &Write) -> model::Write {
        model::Write {
            node: w.node,
            episode: w.episode,
            valid: model::ValidTime {
                start: w.from.map(Day::from),
                stop: w.to.map(Day::from),
            },
            values: [(Property::Name, w.name), (Property::Aliases, w.aliases)]
                .into_iter()
                .filter_map(|(p, v)| v.map(|v| (p, v)))
                .collect(),
        }
    }

    /// The case as the model takes it, without its Erasures.
    fn input(case: &Case) -> model::Case {
        model::Case {
            rule: case.rule,
            episodes: case
                .episodes
                .iter()
                .map(|e| model::Episode {
                    scope: e.scope,
                    reference: i64::from(e.reference_day),
                    authority: i64::from(e.authority),
                })
                .collect(),
            node_scopes: NODE_SCOPES.to_vec(),
            edges: EDGES
                .iter()
                .map(|e| model::EdgeAt {
                    scope: e.scope,
                    source: e.source,
                    target: e.target,
                })
                .collect(),
            sequence: case
                .sequence
                .iter()
                .map(|tx| match tx {
                    Tx::Writes(ws) => model::Tx::Writes(ws.iter().map(write).collect()),
                    &Tx::EndOfValidity { node, episode, at } => model::Tx::EndValidity {
                        node,
                        episode,
                        at: Day::from(at),
                    },
                    &Tx::EpisodeRetraction(e) => model::Tx::RetractEpisode(e),
                    &Tx::SetRule(rule) => model::Tx::SetRule(rule),
                    &Tx::StateBound {
                        node,
                        episode,
                        day,
                        side,
                        at,
                    } => model::Tx::StateBound {
                        node,
                        episode,
                        day: Day::from(day),
                        side,
                        at: Day::from(at),
                    },
                })
                .collect(),
        }
    }

    /// The whole case, with its Erasures, run through the model.
    pub fn outcome(case: &Case) -> Outcome {
        let erasures: Vec<model::Erasure> = case
            .erasures
            .iter()
            .map(|e| match *e {
                Erasure::Episode(n) => model::Erasure::Episode(n),
                Erasure::Node(n) => model::Erasure::Node(n),
                Erasure::Edge(n) => model::Erasure::Edge(n),
                Erasure::Scope(n) => model::Erasure::Scope(n),
            })
            .collect();
        model::run(&input(case), &erasures, LAST_DAY)
    }

    /// A read of the model as the Store returns it: an Alias token `x` is
    /// `["x"]`.
    fn read(r: &model::Read) -> Read {
        if r.is_empty() {
            return None;
        }
        Some(
            r.iter()
                .map(|&(p, v)| match p {
                    Property::Name => ("name".to_string(), json!(v)),
                    Property::Aliases => ("aliases".to_string(), json!([v])),
                })
                .collect(),
        )
    }

    fn expected(outcome: Outcome) -> Expected {
        Expected {
            accepted: outcome.accepted,
            steps: outcome
                .steps
                .into_iter()
                .map(|s| Step {
                    edges: s.edges,
                    reads: s
                        .reads
                        .iter()
                        .map(|k| k.iter().map(|n| n.iter().map(read).collect()).collect())
                        .collect(),
                })
                .collect(),
        }
    }

    /// What the model expects of the case.
    pub fn expect(case: &Case) -> Expected {
        let start = Instant::now();
        let expected = expected(outcome(case));
        NANOS.fetch_add(
            u64::try_from(start.elapsed().as_nanos()).unwrap(),
            Ordering::Relaxed,
        );
        RUNS.fetch_add(1, Ordering::Relaxed);
        expected
    }

    /// The model's reads of the case before any Erasure, `reads[k - 1][node]
    /// [day]` after `k` transactions, for the generator to aim at. These runs
    /// are left out of the time [`report`] gives per case.
    pub fn reads(case: &Case) -> Vec<Vec<Vec<Read>>> {
        expected(outcome(case)).steps.swap_remove(0).reads
    }

    /// Counts of transactions by kind and outcome: accepted and refused
    /// batches of writes, Ends of validity, Episode Retractions, rule changes
    /// and statements of a bound.
    pub static TALLY: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

    /// The places in [`TALLY`] of the accepted batches of writes, Ends of
    /// validity, Episode Retractions, rule changes and statements of a bound.
    /// The refused ones of each kind follow.
    const WRITES: usize = 0;
    const END_OF_VALIDITY: usize = 2;
    const EPISODE_RETRACTION: usize = 4;
    const RULE_CHANGE: usize = 6;
    const BOUND: usize = 8;

    pub fn tally(tx: &Tx, ok: bool) {
        let kind = match tx {
            Tx::Writes(_) => WRITES,
            Tx::EndOfValidity { .. } => END_OF_VALIDITY,
            Tx::EpisodeRetraction(_) => EPISODE_RETRACTION,
            Tx::SetRule(_) => RULE_CHANGE,
            Tx::StateBound { .. } => BOUND,
        };
        TALLY[kind + usize::from(!ok)].fetch_add(1, Ordering::Relaxed);
    }

    /// The transactions of one kind, by its place in [`TALLY`], that the Store
    /// accepted and refused so far.
    fn counted(kind: usize) -> (u64, u64) {
        let [accepted, refused] = [kind, kind + 1].map(|i| TALLY[i].load(Ordering::Relaxed));
        (accepted, refused)
    }

    /// The Ends of validity the Store accepted and refused so far.
    pub fn ends_of_validity() -> (u64, u64) {
        counted(END_OF_VALIDITY)
    }

    /// Prints the time spent in the model beside the time of the whole run.
    pub fn report(total: std::time::Duration) {
        let t = |kind: usize| {
            let (accepted, refused) = counted(kind);
            format!("{accepted}/{refused}")
        };
        println!(
            "Transactions accepted/refused: writes {}, Ends of validity {}, Episode Retractions \
             {}, rule changes {}, statements of a bound {}",
            t(WRITES),
            t(END_OF_VALIDITY),
            t(EPISODE_RETRACTION),
            t(RULE_CHANGE),
            t(BOUND)
        );
        let runs = RUNS.load(Ordering::Relaxed).max(1);
        let model = NANOS.load(Ordering::Relaxed);
        println!(
            "Model oracle: {runs} runs, {:.1} ms per case in the model, {:.1} ms per case in all \
             ({:.2}% in the model)",
            model as f64 / runs as f64 / 1e6,
            total.as_nanos() as f64 / runs as f64 / 1e6,
            100.0 * model as f64 / total.as_nanos() as f64
        );
    }
}

/// The shape of #576 that the generator adds to a case is aimed: where the case
/// already ends the Version it states at the day the first statement gives, that
/// statement states the next day, so that it changes the bound. A statement of
/// the bound the Version has stores nothing in the model, which does not see
/// precision, and a refinement in the Store, where it is the statement taken for
/// that bound and a lower group loses to it. Here an Alias written from day 6 by
/// day, before the shape's own writes, is such a case.
#[tokio::test]
async fn the_shape_of_576_states_a_bound_that_changes_where_the_case_already_ends_the_version() {
    let (db, store, tenant) = setup().await;
    let mut case = Case {
        rule: Rule::LatestWins,
        // The Scope of Node 2 and its Edges needs an Episode.
        episodes: vec![traits(0, 2, 2), traits(1, 1, 0)],
        sequence: vec![Tx::Writes(vec![Write {
            node: 0,
            episode: 0,
            from: Some(6),
            to: Some(11),
            from_day: true,
            to_day: false,
            name: None,
            aliases: Some(Some("y")),
        }])],
        erasures: vec![],
    };
    add_the_shape_of_576(&mut case, (0, 3, 3, 4, false));
    let Some(Tx::StateBound { at, .. }) = case
        .sequence
        .iter()
        .find(|tx| matches!(tx, Tx::StateBound { .. }))
    else {
        panic!("the shape adds a statement of a bound");
    };
    assert_eq!(*at, 7, "the Version at day 3 ends at day 6 already");
    let mut shapes = Shapes::default();
    let wrong = compare_versions(&db, &store, tenant, &case, &[(None, None)], &mut shapes).await;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
