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
//! cases add writes to the Edges, repeats of an Edge's Version, Ends of
//! validity, Episode Retractions, changes of the merge rule of the Nodes' and
//! Edges' Kinds and statements of a bound to the sequence, and the reads cover
//! each Edge as they cover each Node. A repeat borrows the bounds it needs
//! from the Episodes that stated them (ADR-0058), so that Erasure and Retract
//! Episode read as they would had the Episode never existed. Each Contribution and bound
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

use std::ops::Range;

use gnomon::{
    AsOf, BorrowedBound, BorrowedBounds, Bound, BoundSide, BoundStatement, EdgeId, EndOfValidity,
    EpisodeId, KindOf, MergeRule, NewEdge, NewEpisode, NewKind, NodeId, Patch, Retraction, Scope,
    Store, TenantId, ValidTime,
};
use gnomon_model::{Rule, Side};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use support::TestDb;
use support::bounds::{self, DayBounds, day as at};
use support::erasure::{Residue, assert_no_residue, assert_search_counts_match_the_token_rows};
use tokio_postgres::Client;
use tokio_postgres::types::Type;
use uuid::Uuid;

const SCOPES: [&str; 2] = ["support", "billing"];
/// The Kind of the Nodes. Each case sets its rule before it writes, and its
/// rule changes change it.
const KIND: &str = "person";

/// The Scope of each Node, by index.
const NODE_SCOPES: [usize; 3] = [0, 0, 1];

/// The number of Nodes. The model holds each Edge's Versions as a place after
/// the Nodes, place `NODES + k` for Edge `k`, because the merge is the same.
/// Only an Edge's repeat borrows a bound, so a repeat in the cases is a repeat
/// of an Edge's Version. Ends of validity and Retractions borrow for both.
const NODES: usize = NODE_SCOPES.len();

/// An Edge of the case: its Scope, its source Node and its target Node, each
/// by index.
#[derive(Debug, Clone, Copy)]
struct EdgeAt {
    scope: usize,
    source: usize,
    target: usize,
}

/// The number of places the model reads: the Nodes, then the Edges.
const PLACES: usize = NODES + EDGES.len();

/// The Scope of place `p`, a Node or, from [`NODES`], an Edge.
fn place_scope(p: usize) -> usize {
    if p < NODES {
        NODE_SCOPES[p]
    } else {
        EDGES[p - NODES].scope
    }
}

/// The Kind of the Edges. It states a label and tags, which the model holds as
/// it holds a Node's name and Aliases, and it takes the rule the Nodes' Kind
/// takes.
const EDGE_KIND: &str = "relation";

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

/// One write: the Node or Edge it writes, as a place, and the Episode it
/// cites, both by index, a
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

/// The names of the properties the model calls the name and the Aliases, of a
/// Node and of an Edge. The Store reserves `name` and `aliases` for Nodes.
fn property_names(edge: bool) -> (&'static str, &'static str) {
    if edge {
        ("label", "tags")
    } else {
        ("name", "aliases")
    }
}

impl Write {
    fn values(&self) -> Map<String, Value> {
        let (name, aliases) = property_names(self.node >= NODES);
        let mut m = Map::new();
        if let Some(v) = self.name {
            m.insert(name.into(), v.map_or(Value::Null, |s| json!(s)));
        }
        if let Some(v) = self.aliases {
            m.insert(aliases.into(), v.map_or(Value::Null, |s| json!([s])));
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

/// One transaction of the sequence: a batch of writes, all to Nodes or all to
/// Edges, and the Edges' from the extended generator alone, or, from it alone,
/// an End of validity of a Node at a whole day, an Episode Retraction, a change
/// of the merge rule, a statement that the start or end of the Version of a
/// Node that holds at `day` is `at`, a repeat of the Version of an Edge, or a
/// Retraction of the Version of a Node or an Edge.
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
    /// A repeat of the Version of an Edge that holds at `day`, citing an
    /// Episode, that states `from` and `to` as its Valid time (`restate`).
    Restate {
        node: usize,
        episode: usize,
        day: u32,
        from: Option<u32>,
        to: Option<u32>,
    },
    /// A Retraction of the Version of a place that holds at `day`, citing an
    /// Episode.
    Retract {
        node: usize,
        episode: usize,
        day: u32,
    },
}

impl Tx {
    fn writes(&self) -> &[Write] {
        match self {
            Tx::Writes(ws) => ws,
            Tx::EndOfValidity { .. }
            | Tx::EpisodeRetraction(_)
            | Tx::SetRule(_)
            | Tx::StateBound { .. }
            | Tx::Restate { .. }
            | Tx::Retract { .. } => &[],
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

/// A write to one of the places `places`, a Node or an Edge, citing an
/// Episode of its Scope, that states a name or Aliases or both.
fn write_to(
    traits: Vec<EpisodeTraits>,
    places: std::ops::Range<usize>,
) -> impl Strategy<Value = Write> {
    let value = |xs: &'static [&'static str]| {
        prop_oneof![
            2 => Just(None),
            1 => Just(Some(None)),
            4 => proptest::sample::select(xs).prop_map(|s| Some(Some(s))),
        ]
    };
    (
        places,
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
                // An Episode of the place's Scope.
                let mine: Vec<usize> = (0..traits.len())
                    .filter(|&e| traits[e].scope == place_scope(node))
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
        )
}

fn case() -> impl Strategy<Value = Case> {
    case_of(1..3)
}

/// The cases of `case()` with a number of Episodes in `episodes` for each
/// Scope.
fn case_of(episodes: std::ops::Range<usize>) -> impl Strategy<Value = Case> {
    (
        any::<bool>(),
        proptest::collection::vec((1..4u32, 0..3i32), episodes.clone()),
        proptest::collection::vec((1..4u32, 0..3i32), episodes),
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
            let write = write_to(traits.clone(), 0..NODES);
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
    caller
        .register_kind(&NewKind {
            tenant: Some(tenant),
            name: EDGE_KIND.into(),
            of: KindOf::Edge {
                source: vec![KIND.into()],
                target: vec![KIND.into()],
            },
            parent: None,
            properties: json!({ "type": "object", "properties": {
                "label": { "type": "string" },
                "tags": { "type": "array", "items": { "type": "string" } },
            } }),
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

/// The cases of `case()` with one to five Ends of validity, Episode
/// Retractions, rule changes, statements of a bound, writes to an Edge,
/// repeats of an Edge's Version, Retractions of a Version and restatements of
/// a borrowed instant put among the transactions. A write that cites an
/// Episode already retracted is refused: the model predicts which transactions
/// the Store accepts. An End of
/// validity comes after at least one transaction and cites an Episode of its
/// Node's Scope. [`AIMED`] of them are aimed at a Version that exists (`aim`)
/// and cite an Episode not yet retracted, where there is one. The rest are
/// aimed where no Version is, so the Store refuses them (#340). A statement
/// of a bound is aimed at a Version that exists where there is one
/// (`aim_bound`) and cites an Episode of its Node's Scope not yet retracted,
/// where there is one. A rule change is either way round. A restatement of a
/// borrowed instant comes where a bound is borrowed before it, and cites an
/// Episode of that place's Scope not yet retracted, where there is one, so
/// the Episode supplies the bound (#626). Half of them are aimed at a bound
/// that one Episode borrowed for a value from another, and put a write and a
/// repeat of it before them where there is none. A Scope has up to three
/// Episodes, so the one that supplies the bound later can be a third.
fn extended_case() -> impl Strategy<Value = Case> {
    case_of(1..4)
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
                REPEAT_WEIGHT => (
                    1..=len,
                    proptest::option::weighted(0.7, write_to(case.episodes.clone(), NODES..PLACES)),
                    any::<(usize, usize)>(),
                    stated(),
                    stated(),
                )
                    .prop_map(|(i, write, (pick, episode), from, to)| {
                        (i, Statement::Restate { write, pick, episode, from, to })
                    }),
                EDGE_WRITE_WEIGHT => (1..=len, write_to(case.episodes.clone(), NODES..PLACES))
                    .prop_map(|(i, w)| (i, Statement::EdgeWrite(w))),
                RETRACTION_WEIGHT => (1..=len, any::<(usize, usize)>())
                    .prop_map(|(i, (pick, episode))| (i, Statement::Retract { pick, episode })),
                SUPPLY_WEIGHT => (
                    // Later than the others, so that a repeat is before it.
                    len..=len + 2,
                    any::<(usize, usize)>(),
                    any::<(bool, bool)>(),
                    1..8u32,
                    any::<bool>(),
                )
                    .prop_map(|(i, (pick, episode), (write, day), length, aimed)| {
                        (i, Statement::Supply { pick, episode, write, day, length, aimed })
                    }),
            ];
            (
                Just(case),
                proptest::collection::vec(statement, 1..STATEMENTS),
                proptest::option::weighted(APPENDED, appended()),
            )
        })
        .prop_map(|(mut case, mut statements, appended)| {
            // In the order of their places, so that each End of validity and
            // statement of a bound is aimed at the sequence before it,
            // statements included.
            statements.sort_by_key(|(i, _)| *i);
            // The transactions put in so far: a repeat can bring a write of its
            // own, so a statement does not always put in one.
            let mut inserted = 0;
            for (i, statement) in statements {
                // A restatement of a borrowed instant can be placed past the
                // end, which is the end.
                let mut place = (i + inserted).min(case.sequence.len());
                // An Episode of the place's Scope, one not yet retracted where
                // `live` and there is one, as the sequence stands before the
                // transaction at `place`.
                let cite = |case: &Case, place: usize, node: usize, live: bool, pick: usize| {
                    let retracted = |e: &usize| {
                        case.sequence[..place]
                            .iter()
                            .any(|tx| matches!(tx, Tx::EpisodeRetraction(r) if r == e))
                    };
                    let mine: Vec<usize> = (0..case.episodes.len())
                        .filter(|&e| case.episodes[e].scope == place_scope(node))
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
                            episode: cite(&case, place, node, aimed, episode),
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
                            episode: cite(&case, place, node, true, episode),
                            day,
                            side,
                            at,
                        }
                    }
                    Statement::EdgeWrite(w) => Tx::Writes(vec![w]),
                    Statement::Retract { pick, episode } => {
                        let (node, day) = aim_held(&case, place, pick, 0..PLACES);
                        Tx::Retract {
                            node,
                            episode: cite(&case, place, node, true, episode),
                            day,
                        }
                    }
                    Statement::Restate {
                        write,
                        pick,
                        episode,
                        from,
                        to,
                    } => {
                        if let Some(w) = write {
                            case.sequence.insert(place, Tx::Writes(vec![w]));
                            place += 1;
                            inserted += 1;
                        }
                        let (node, day) = aim_held(&case, place, pick, NODES..PLACES);
                        let (start, end) = held_bounds(&case, place, node, day);
                        let day_of = |s: Stated, held: Option<u32>| match s {
                            Stated::Nothing => None,
                            Stated::Held => held,
                            Stated::At(d) => Some(d),
                        };
                        Tx::Restate {
                            node,
                            episode: cite(&case, place, node, true, episode),
                            day,
                            from: day_of(from, start),
                            to: day_of(to, end),
                        }
                    }
                    Statement::Supply {
                        pick,
                        episode,
                        write,
                        day,
                        length,
                        aimed,
                    } => {
                        let borrowed_by = |case: &Case, place: usize| {
                            oracle::borrowed(&Case {
                                sequence: case.sequence[..place].to_vec(),
                                ..case.clone()
                            })
                        };
                        let mut borrowed = borrowed_by(&case, place);
                        if aimed {
                            // A read shows the later supplier where the
                            // borrower states a value and outlasts the other
                            // suppliers.
                            let shows = |b: &oracle::Borrowed| {
                                b.states_a_value && !b.suppliers.contains(&b.borrower)
                            };
                            if !borrowed.iter().any(shows) {
                                // One Episode writes an Edge and another
                                // repeats it with no date, where its Scope has
                                // two.
                                let node = NODES + pick % EDGES.len();
                                let writer = cite(&case, place, node, true, episode);
                                let from = 1 + length;
                                let write = Write {
                                    node,
                                    episode: writer,
                                    from: Some(from),
                                    to: Some(from + length),
                                    from_day: day,
                                    to_day: day,
                                    name: Some(Some("b")),
                                    aliases: None,
                                };
                                let repeat = Tx::Restate {
                                    node,
                                    episode: (0..case.episodes.len())
                                        .map(|k| cite(&case, place, node, true, k))
                                        .find(|&e| e != writer)
                                        .unwrap_or(writer),
                                    day: from,
                                    from: None,
                                    to: None,
                                };
                                case.sequence.insert(place, Tx::Writes(vec![write]));
                                case.sequence.insert(place + 1, repeat);
                                place += 2;
                                inserted += 2;
                                borrowed = borrowed_by(&case, place);
                            }
                            if borrowed.iter().any(shows) {
                                borrowed.retain(shows);
                            }
                        }
                        // Nothing is borrowed yet, so there is nothing to
                        // supply.
                        let Some(oracle::Borrowed {
                            place: node,
                            side,
                            at,
                            borrower,
                            suppliers,
                            ..
                        }) = borrowed.get(pick % borrowed.len().max(1)).cloned()
                        else {
                            continue;
                        };
                        // An Episode that does not supply it yet, and one
                        // that did not borrow it either where there is one.
                        let cited: Vec<usize> = (0..case.episodes.len())
                            .map(|k| cite(&case, place, node, true, episode.wrapping_add(k)))
                            .collect();
                        let others = || cited.iter().filter(|e| !suppliers.contains(e));
                        let episode = *others()
                            .find(|&&e| e != borrower)
                            .or_else(|| others().next())
                            .unwrap_or(&cited[0]);
                        if aimed {
                            // Of the Erasures, those of the Episodes that
                            // supplied it before come first, and those of the
                            // borrower and the later supplier last.
                            case.erasures.sort_by_key(|e| match e {
                                Erasure::Episode(e) if [borrower, episode].contains(e) => 2,
                                Erasure::Episode(e) if suppliers.contains(e) => 0,
                                _ => 1,
                            });
                        }
                        // A day whose Version has the instant as that bound,
                        // for a statement to name.
                        let has_it = (0..=LAST_DAY).find(|&d| {
                            let (start, end) = held_bounds(&case, place, node, d);
                            reads_after(&case, place)[node][d as usize].is_some()
                                && match side {
                                    Side::From => start == Some(at),
                                    Side::To => end == Some(at),
                                }
                        });
                        match has_it {
                            Some(day) if !write => Tx::StateBound {
                                node,
                                episode,
                                day,
                                side,
                                at,
                            },
                            _ => {
                                let (from, to) = supplying(side, at, length);
                                Tx::Writes(vec![Write {
                                    node,
                                    episode,
                                    from,
                                    to,
                                    from_day: day,
                                    to_day: day,
                                    name: Some(Some("a")),
                                    aliases: None,
                                }])
                            }
                        }
                    }
                };
                case.sequence.insert(place, tx);
                inserted += 1;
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

/// The Valid time of a write of `length` days that states day `at` as `side`.
/// The far bound stays on the axis, and is unknown where no day is left for it.
fn supplying(side: Side, at: u32, length: u32) -> (Option<u32>, Option<u32>) {
    match side {
        Side::From => (
            Some(at),
            Some((at + length).min(LAST_DAY)).filter(|&d| d > at),
        ),
        Side::To => (at.checked_sub(length).filter(|&d| d > 0), Some(at)),
    }
}

/// A statement the extended generator puts among the transactions: an End of
/// validity, aimed or not, with the picks that choose its Node and day and
/// Episode, an Episode Retraction, a rule change, a statement of a bound,
/// with the picks that choose its Version and Episode, its side and the day
/// it states, a write to an Edge, a repeat of an Edge's Version, a
/// Retraction of a Version, with the picks that choose its Version and
/// Episode, or a restatement of a borrowed instant.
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
    /// A write of one Edge, which gives the repeats a Version to repeat.
    EdgeWrite(Write),
    /// A repeat of the Version of an Edge that holds, aimed by `pick`, with
    /// what it states of each bound, after a write of an Edge that gives it a
    /// Version to repeat where it has one.
    Restate {
        write: Option<Write>,
        pick: usize,
        episode: usize,
        from: Stated,
        to: Stated,
    },
    /// A Retraction of the Version of a place that holds, aimed by `pick`.
    Retract {
        pick: usize,
        episode: usize,
    },
    /// An Episode states an instant that a bound is borrowed at, picked by
    /// `pick` (#626): by a statement of the bound where a Version has it, or
    /// else, and where `write`, by a write of `length` days that states it,
    /// with whole days where `day`. One that is `aimed` picks a bound a read
    /// can show, and the Episodes that supplied it before are erased first.
    Supply {
        pick: usize,
        episode: usize,
        write: bool,
        day: bool,
        length: u32,
        aimed: bool,
    },
}

/// What a repeat states of one bound of its Valid time.
#[derive(Debug, Clone, Copy)]
enum Stated {
    /// Nothing, so the bound is borrowed.
    Nothing,
    /// The bound the Version has, so the repeat's own bound is that.
    Held,
    /// A whole day, which the repeat states over the Version where it can.
    At(u32),
}

/// What a repeat states of a bound, by weight: nothing most often, the bound
/// the Version has next, and a day least.
fn stated() -> impl Strategy<Value = Stated> {
    prop_oneof![
        3 => Just(Stated::Nothing),
        3 => Just(Stated::Held),
        2 => (1..LAST_DAY).prop_map(Stated::At),
    ]
}

/// The weights of the statements of the extended generator that give the
/// Edges Versions, repeat them, retract a Version and state a borrowed instant
/// again, among the others' 3, 1, 2 and 3, and the number of statements a case
/// gets, from one to one fewer.
const SUPPLY_WEIGHT: u32 = 6;
const REPEAT_WEIGHT: u32 = 6;
const EDGE_WRITE_WEIGHT: u32 = 3;
const RETRACTION_WEIGHT: u32 = 4;
const STATEMENTS: usize = 6;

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

/// A place of `places` and a day where a Version of it holds values, by
/// `pick`, among the model's reads after the first `place` transactions, or
/// day 1 of the first of `places` where none does, which the Store refuses.
fn aim_held(case: &Case, place: usize, pick: usize, places: Range<usize>) -> NodeDay {
    let reads = reads_after(case, place);
    let first = places.start;
    let held: Vec<NodeDay> = places
        .flat_map(|n| (0..=LAST_DAY).map(move |d| (n, d)))
        .filter(|&(n, d)| reads[n][d as usize].is_some())
        .collect();
    held.get(pick % held.len().max(1))
        .copied()
        .unwrap_or((first, 1))
}

/// The start and the end, in whole days, of the Version of place `node` that
/// holds at `day` after the first `place` transactions, `None` where unknown
/// or open.
fn held_bounds(case: &Case, place: usize, node: usize, day: u32) -> (Option<u32>, Option<u32>) {
    let reads = reads_after(case, place);
    let read = |d: u32| &reads[node][d as usize];
    let here = read(day);
    (
        (1..=day).rev().find(|&d| read(d - 1) != here),
        (day + 1..=LAST_DAY).find(|&d| read(d) != here),
    )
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
    // refused. A run of [`CASES`] draws about 26, under a third of them
    // refused, and would fail by chance in about one run in a hundred, so a
    // default run, as in CI, only prints the tally above.
    let (accepted, refused) = oracle::ends_of_validity();
    // 100 cases drew 56 repeats accepted and 35 refused, and 40 cases that
    // store a borrowed bound in the model. Repeats the Store refuses are common,
    // so the run asserts that more are accepted than refused, and that one case
    // in ten borrows.
    //
    // 3,000 cases drawn on the model alone had 325 where a third Episode
    // supplies a borrowed bound later (#626), and in 288 of them a read
    // depended on it. A run asserts one case in 32. By chance a run of 150
    // falls short about 2 times in 10,000, and one of 32 about 3 times in 100.
    let (repeated, unrepeated) = oracle::repeats();
    let (retracted, unretracted) = oracle::retractions();
    if long.is_some_and(|n| n >= CASES) {
        assert!(
            accepted >= refused && refused > 0,
            "Ends of validity accepted/refused: {accepted}/{refused}"
        );
        assert!(
            repeated >= unrepeated,
            "repeats accepted/refused: {repeated}/{unrepeated}"
        );
        assert!(
            retracted >= unretracted,
            "Retractions accepted/refused: {retracted}/{unretracted}"
        );
        assert!(
            oracle::borrowing_cases() * 10 >= u64::from(cases),
            "{} of {cases} cases borrow a bound",
            oracle::borrowing_cases()
        );
        assert!(
            oracle::supplying_cases() * u64::from(CASES) >= u64::from(cases),
            "a third Episode supplies a borrowed bound later in {} of {cases} cases",
            oracle::supplying_cases()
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
    /// 2,048 cases measured the shares 0.85, 0.69, 0.68, 0.25, 0.43, 0.83 and
    /// 0.25 of the first seven below, before the sequences of #577 were
    /// appended. The generator aims at `state_576` in 30 of 100 cases and at
    /// each of the last two in 20. Twelve runs of 128 cases measured 0.22 to
    /// 0.33 for `state_576`, 0.15 to 0.23 for `released_577` and 0.12 to 0.20
    /// for `restated_577`, with means of 0.27, 0.18 and 0.15. At those means a
    /// run of 128 falls below the floor of `released_577` by chance about once
    /// in 150,000 runs, and below the other two less than once in 3,000,000.
    /// The floor of `restated_577` is lower than the others' because at 0.05 a
    /// run would fail about once in 4,000. None of the three states is reached
    /// without its appended sequence.
    fn assert_reached(&self) {
        if self.cases < VERSION_CASES as usize {
            return;
        }
        let floors = [
            ("several", self.several, 0.35),
            ("meeting", self.meeting, 0.25),
            ("gap", self.gap, 0.3),
            ("corroborated", self.corroborated, 0.005),
            ("rule_change", self.rule_change, 0.03),
            ("bound", self.bound, 0.12),
            ("state_576", self.state_576, 0.05),
            ("released_577", self.released_577, 0.05),
            ("restated_577", self.restated_577, 0.02),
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
    // The model reads the days after the axis as the open end.
    let days = stated_days(case);
    assert!(
        days.iter().all(|d| (1..=LAST_DAY).contains(d)),
        "a bound off the axis: {days:?}"
    );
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
            "the model takes the group {group:?} in part, which ADR-0008 forbids"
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

/// Every bound the case states, by day.
fn stated_days(case: &Case) -> Vec<u32> {
    let of = |tx: &Tx| match tx {
        Tx::Writes(writes) => writes.iter().flat_map(|w| [w.from, w.to]).collect(),
        Tx::EndOfValidity { at, .. } | Tx::StateBound { at, .. } => vec![Some(*at)],
        Tx::Restate { from, to, .. } => vec![*from, *to],
        Tx::EpisodeRetraction(_) | Tx::SetRule(_) | Tx::Retract { .. } => vec![],
    };
    case.sequence.iter().flat_map(of).flatten().collect()
}

/// The write of a later supplier stays on the axis, whichever instant it
/// states. One that ended after it made the comparison below fail in about one
/// case in 4,000, where neither the model nor the Store was wrong.
#[test]
fn a_later_suppliers_write_stays_on_the_axis() {
    for at in 1..=LAST_DAY {
        for length in 1..8 {
            for side in [Side::From, Side::To] {
                let (from, to) = supplying(side, at, length);
                let stated = match side {
                    Side::From => from,
                    Side::To => to,
                };
                assert_eq!(stated, Some(at));
                let days = [from, to].into_iter().flatten();
                assert!(days.clone().all(|d| (1..=LAST_DAY).contains(&d)));
                assert!(days.is_sorted_by(|a, b| a < b));
            }
        }
    }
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

/// The Edge the named repeats below use: the third, in the Scope of Episode 0,
/// whose Versions are the model's place after the Nodes and the first two Edges.
const REPEATED_EDGE: usize = NODES + 2;

/// A write to the third Edge over `[from, to)` in whole days, of a label or
/// tags.
fn edge_write_of(
    episode: usize,
    from: u32,
    to: Option<u32>,
    label: Option<&'static str>,
    tag: Option<&'static str>,
) -> Write {
    Write {
        node: REPEATED_EDGE,
        episode,
        from: Some(from),
        to,
        from_day: false,
        to_day: false,
        name: label.map(Some),
        aliases: tag.map(Some),
    }
}

/// A repeat of the third Edge's Version that holds at day 6, by `episode`,
/// that states `from` and `to`.
fn repeat_of(episode: usize, from: Option<u32>, to: Option<u32>) -> Tx {
    Tx::Restate {
        node: REPEATED_EDGE,
        episode,
        day: 6,
        from,
        to,
    }
}

/// The Episodes of the named repeats: three in the Scope of the Edge, the
/// first of which wrote it, and the one the other Scope needs.
fn repeating_episodes() -> Vec<EpisodeTraits> {
    vec![
        traits(0, 1, 0),
        traits(0, 3, 0),
        traits(0, 2, 0),
        traits(1, 1, 0),
    ]
}

/// What the Store holds of the third Edge, as the model reads it, at day
/// `day` before any Erasure (`step` 0) or after the first `step`, after `k`
/// transactions.
fn edge_read(case: &Case, step: usize, k: usize, day: usize) -> oracle::Read {
    oracle::expect(case).steps[step].reads[k - 1][REPEATED_EDGE][day].clone()
}

fn label(v: &str) -> oracle::Read {
    Some(Map::from_iter([("label".to_string(), json!(v))]))
}

/// The example of #621, and the first acceptance criterion of #630, in days.
/// Episode 0 states the Edge from day 5 and Episode 1 repeats it without a
/// date. While Episode 0 remains the start is day 5, and once it is erased the
/// start is unknown, not Episode 1's Reference time. The model and the Store
/// agree before the Erasure and after each.
#[tokio::test]
async fn a_repeat_borrows_the_start_from_the_episode_that_stated_it() {
    let (db, store, tenant) = setup().await;
    let case = Case {
        rule: Rule::LatestWins,
        episodes: repeating_episodes(),
        sequence: vec![
            Tx::Writes(vec![edge_write_of(0, 5, None, Some("a"), None)]),
            repeat_of(1, None, None),
        ],
        erasures: vec![Erasure::Episode(0), Erasure::Episode(1)],
    };
    assert_eq!(edge_read(&case, 0, 2, 4), None);
    assert_eq!(edge_read(&case, 0, 2, 5), label("a"));
    assert_eq!(edge_read(&case, 1, 2, 1), label("a"));
    assert_eq!(edge_read(&case, 1, 2, 31), label("a"));
    assert_eq!(edge_read(&case, 2, 2, 5), None);
    let (wrong, _, ran) = check(&db, &store, tenant, &case).await;
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(ran, [2, 0, 0, 0]);
}

/// #626: an Episode that states a borrowed instant supplies it. Episode 2
/// states, as day 5 again, the start Episode 1 borrowed, by a statement that
/// moves nothing or by a write, so the start stays day 5 with Episode 0 erased
/// and is unknown with both erased.
#[tokio::test]
async fn a_later_statement_of_a_borrowed_start_supplies_it() {
    let (db, store, tenant) = setup().await;
    let statement = Tx::StateBound {
        node: REPEATED_EDGE,
        episode: 2,
        day: 6,
        side: Side::From,
        at: 5,
    };
    let write = Tx::Writes(vec![edge_write_of(2, 5, None, Some("a"), None)]);
    for again in [statement, write] {
        let case = Case {
            rule: Rule::LatestWins,
            episodes: repeating_episodes(),
            sequence: vec![
                Tx::Writes(vec![edge_write_of(0, 5, None, Some("a"), None)]),
                repeat_of(1, None, None),
                again,
            ],
            erasures: vec![Erasure::Episode(0), Erasure::Episode(2)],
        };
        assert_eq!(edge_read(&case, 1, 3, 4), None);
        assert_eq!(edge_read(&case, 1, 3, 5), label("a"));
        assert_eq!(edge_read(&case, 2, 3, 1), label("a"));
        let (wrong, _, ran) = check(&db, &store, tenant, &case).await;
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert_eq!(ran, [2, 0, 0, 0]);
    }
}

/// The same for Retract Episode in place of Erasure: from its Recorded time on,
/// the start reads as unknown.
#[tokio::test]
async fn a_repeat_borrows_the_start_from_an_episode_that_is_then_retracted() {
    let (db, store, tenant) = setup().await;
    let case = Case {
        rule: Rule::LatestWins,
        episodes: repeating_episodes(),
        sequence: vec![
            Tx::Writes(vec![edge_write_of(0, 5, None, Some("a"), None)]),
            repeat_of(1, None, None),
            Tx::EpisodeRetraction(0),
        ],
        erasures: vec![Erasure::Episode(0), Erasure::Episode(1)],
    };
    assert_eq!(edge_read(&case, 0, 2, 1), None);
    assert_eq!(edge_read(&case, 0, 3, 1), label("a"));
    assert_eq!(edge_read(&case, 0, 3, 31), label("a"));
    let (wrong, _, _) = check(&db, &store, tenant, &case).await;
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A bound two Episodes stated stays while either remains, and goes with the
/// second.
#[tokio::test]
async fn a_bound_two_episodes_stated_stays_while_either_remains() {
    let (db, store, tenant) = setup().await;
    let case = Case {
        rule: Rule::LatestWins,
        episodes: repeating_episodes(),
        sequence: vec![
            Tx::Writes(vec![edge_write_of(0, 5, None, Some("a"), None)]),
            Tx::Writes(vec![edge_write_of(1, 5, None, None, Some("x"))]),
            repeat_of(2, None, None),
        ],
        erasures: vec![
            Erasure::Episode(0),
            Erasure::Episode(1),
            Erasure::Episode(2),
        ],
    };
    // Episode 1 states the start still, so the repeat starts at day 5.
    assert_eq!(edge_read(&case, 1, 3, 1), None);
    assert_eq!(edge_read(&case, 1, 3, 5).map(|m| m.len()), Some(2));
    // Nothing states it once Episode 1 is gone, and the repeat holds from
    // always.
    assert_eq!(edge_read(&case, 2, 3, 1).map(|m| m.len()), Some(2));
    let (wrong, _, _) = check(&db, &store, tenant, &case).await;
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A bound the repeating Episode stated itself is its own: it survives the
/// erasure of the Episode it matches.
#[tokio::test]
async fn a_bound_the_repeating_episode_stated_itself_survives_the_erasure_of_the_episode_it_matches()
 {
    let (db, store, tenant) = setup().await;
    let case = Case {
        rule: Rule::LatestWins,
        episodes: repeating_episodes(),
        sequence: vec![
            Tx::Writes(vec![edge_write_of(0, 5, Some(9), Some("a"), None)]),
            repeat_of(1, Some(5), None),
        ],
        erasures: vec![Erasure::Episode(0), Erasure::Episode(1)],
    };
    assert_eq!(edge_read(&case, 1, 2, 4), None);
    assert_eq!(edge_read(&case, 1, 2, 5), label("a"));
    // The end it did not state is borrowed, and goes with Episode 0.
    assert_eq!(edge_read(&case, 1, 2, 20), label("a"));
    let (wrong, _, _) = check(&db, &store, tenant, &case).await;
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The case the long run of #630 shrank to. Episode 0 states the Edge over
/// `[1, 7)` and repeats it with no dates. A second repeat states a start of day
/// 6 and an end of day 8. The start moves past day 1, so no value holds there
/// and the end is left, in the model, in the test and in the Pipeline's
/// `restate`. Stating it on the stretch before day 6 that holds no value would
/// be refused, and the whole write with it.
#[tokio::test]
async fn a_repeat_stops_when_its_start_leaves_no_version_at_its_day() {
    let (db, store, tenant) = setup().await;
    let case = Case {
        rule: Rule::LatestWins,
        episodes: repeating_episodes(),
        sequence: vec![
            Tx::Writes(vec![edge_write_of(0, 1, Some(7), None, Some("x"))]),
            Tx::Restate {
                node: REPEATED_EDGE,
                episode: 0,
                day: 1,
                from: None,
                to: None,
            },
            Tx::Restate {
                node: REPEATED_EDGE,
                episode: 0,
                day: 1,
                from: Some(6),
                to: Some(8),
            },
        ],
        erasures: vec![Erasure::Episode(0)],
    };
    let (wrong, _, ran) = check(&db, &store, tenant, &case).await;
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(ran[0], 1);
}

/// A finding of #630, shrunk from a long run. Under ranked merge, Episode 1 of
/// Authority 0 writes an Edge with no dates, then repeats it stating a start of
/// day 1 and an end of day 16. Episode 0 of Authority 1 wrote the Edge, so the
/// Edge has a Contribution of `holds` of Episode 0 over all time (ADR-0007).
/// Each statement names that Contribution too, since it has the unknown bound,
/// so it is held whole (#182) and the Edge reads unchanged. Once Episode 0 is
/// erased the statements take effect.
#[tokio::test]
async fn a_ranked_statement_over_an_unknown_bound_is_held_by_the_episode_that_wrote_the_edge() {
    let (db, store, tenant) = setup().await;
    let case = Case {
        rule: Rule::Ranked,
        episodes: vec![traits(0, 1, 1), traits(0, 3, 0), traits(1, 2, 0)],
        sequence: vec![
            Tx::Writes(vec![Write {
                node: REPEATED_EDGE,
                episode: 1,
                from: None,
                to: None,
                from_day: false,
                to_day: false,
                name: Some(Some("a")),
                aliases: None,
            }]),
            Tx::Restate {
                node: REPEATED_EDGE,
                episode: 1,
                day: 0,
                from: Some(1),
                to: Some(16),
            },
        ],
        erasures: vec![Erasure::Episode(0)],
    };
    assert_eq!(edge_read(&case, 0, 2, 0), label("a"));
    assert_eq!(edge_read(&case, 0, 2, 20), label("a"));
    assert_eq!(edge_read(&case, 1, 2, 0), None);
    assert_eq!(edge_read(&case, 1, 2, 1), label("a"));
    assert_eq!(edge_read(&case, 1, 2, 16), None);
    let (wrong, _, ran) = check(&db, &store, tenant, &case).await;
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert_eq!(ran[0], 1);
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

/// Whether a Node or Edge row exists, read past RLS on `admin`, a
/// connection of [`TestDb::admin`].
async fn exists(admin: &Client, table: &str, id: Uuid) -> bool {
    admin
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
/// RLS on `admin`, in that order.
async fn ids(admin: &Client, tenant: TenantId) -> [Vec<Uuid>; 4] {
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
    admin: &Client,
    tenant: TenantId,
    before: &[Vec<Uuid>; 4],
    recomputed_of: &[Uuid],
) {
    let after = ids(admin, tenant).await;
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
        admin,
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

/// The Contributions of the case's Nodes and Edges that the Store leaves with
/// no Valid time, which is none (ADR-0008, #577), each as the merge reads its
/// bounds now, and `after` what. Only one that a bound statement names can be,
/// since a Contribution's own Valid time is not empty.
async fn emptied(
    admin: &tokio_postgres::Client,
    tenant: TenantId,
    nodes: &[NodeId],
    edges: &[EdgeId],
    after: &str,
) -> Vec<String> {
    let versioned: Vec<Uuid> = nodes
        .iter()
        .map(|n| n.0)
        .chain(edges.iter().map(|e| e.0))
        .collect();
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
            &[(&tenant.0, Type::UUID), (&versioned, Type::UUID_ARRAY)],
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

/// The instant a bound of a read starts at, `None` where unknown.
fn start(b: Bound) -> Option<jiff::Timestamp> {
    match b {
        Bound::At(t) | Bound::Period { at: t, .. } => Some(t),
        _ => None,
    }
}

/// What a repeat of the Version of an Edge that holds at `day` writes, as
/// `restate` of the Pipeline (`crates/gnomon/src/pipeline/contradict.rs`)
/// writes a repeat, in one transaction. It states the Version's values over the
/// bounds the Episode stated that the Version has, as they are, and borrows the
/// Version's other bounds through `Transaction::write_edge_borrowing`: a bound
/// the Version leaves unknown is left unknown and borrows nothing. Then it
/// states, over the Version, each bound the Episode stated that the Version
/// does not have and can take, the starts before the ends. The Pipeline reads
/// the Version at the Episode's Reference time and the test at `day`, to aim.
/// An Edge Version that holds no value is no Version to repeat: the model
/// holds an Edge by its values alone.
///
/// A refusal of the Store rolls the whole transaction back and is an
/// `InvalidWrite`, as for any other write. Returns the Recorded time.
async fn restate(
    writer: &gnomon::Caller<'_>,
    tenant: TenantId,
    edge: EdgeId,
    episode: EpisodeId,
    day: jiff::Timestamp,
    (from, to): (Option<jiff::Timestamp>, Option<jiff::Timestamp>),
) -> Result<jiff::Timestamp, gnomon::Error> {
    let mut tx = writer.transaction(tenant).await?;
    let written = restate_in(&mut tx, edge, episode, day, (from, to)).await;
    match written {
        Ok(recorded_at) => {
            tx.commit().await?;
            Ok(recorded_at)
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}

async fn restate_in(
    tx: &mut gnomon::Transaction,
    edge: EdgeId,
    episode: EpisodeId,
    day: jiff::Timestamp,
    (from, to): (Option<jiff::Timestamp>, Option<jiff::Timestamp>),
) -> Result<jiff::Timestamp, gnomon::Error> {
    let as_of = AsOf::current(day);
    let held = match tx.read_edge(edge, as_of).await? {
        Some(v) if !v.values.is_empty() => v,
        _ => return Err(gnomon::Error::InvalidWrite("no Version holds".into())),
    };
    // A day the Episode states is the Version's bound where it is that day,
    // as the Version has it, and else an instant.
    let stated = |day: Option<jiff::Timestamp>, held: Bound| match day {
        Some(d) if start(held) == Some(d) => held,
        Some(d) => Bound::At(d),
        None => Bound::Unknown,
    };
    let (stated_from, stated_to) = (
        stated(from, held.valid_time.from),
        stated(to, held.valid_time.to),
    );
    // What the write states of one side: unknown where the Version's bound is,
    // the bound where the Episode stated it as it is, and else a borrow.
    let side = |side: BoundSide, held_bound: Bound, stated: Bound| {
        if start(held_bound).is_none() {
            (Bound::Unknown, None)
        } else if stated == held_bound {
            (held_bound, None)
        } else {
            let version = held.id;
            (Bound::Unknown, Some(BorrowedBound { version, side }))
        }
    };
    let (own_from, borrow_from) = side(BoundSide::Start, held.valid_time.from, stated_from);
    let (own_to, borrow_to) = side(BoundSide::End, held.valid_time.to, stated_to);
    let patch = Patch::new(
        episode,
        ValidTime {
            from: own_from,
            to: own_to,
        },
        held.values.clone(),
    );
    let written = if borrow_from.is_some() || borrow_to.is_some() {
        let borrow = BorrowedBounds {
            start: borrow_from,
            end: borrow_to,
        };
        tx.write_edge_borrowing(edge, &patch, &borrow).await?
    } else {
        tx.write_edge(edge, &patch).await?
    };
    for (side, bound) in [(BoundSide::Start, stated_from), (BoundSide::End, stated_to)] {
        let Some(stated) = start(bound) else {
            continue;
        };
        // A first statement can move the start past `day`. The Edge then
        // holds no value there, and the Version read is a stretch with no
        // value that the Episode did not repeat. The repeat stops, as the
        // Pipeline's `restate` and the model do (#630).
        let v = match tx.read_edge(edge, as_of).await? {
            Some(v) if !v.values.is_empty() => v,
            _ => break,
        };
        // A bound the Version cannot take is left, as an empty period is.
        let fits = match side {
            BoundSide::Start => start(v.valid_time.to).is_none_or(|e| stated < e),
            _ => start(v.valid_time.from).is_none_or(|f| f < stated),
        };
        if fits {
            tx.state_edge_bound(
                edge,
                &BoundStatement {
                    episode,
                    version: v.id,
                    side,
                    bound,
                },
            )
            .await?;
        }
    }
    Ok(written.recorded_at)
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
                    authority: Some(s.authority),
                    ..NewEpisode::new(
                        Scope::new(SCOPES[s.scope]),
                        format!("Episode {i}: {s:?}"),
                        at(f64::from(s.reference_day)),
                    )
                })
                .await
                .unwrap(),
        );
    }
    let worker = &store.as_worker(tenant, Scope::new(SCOPES[0]), None);
    let set_rule = |rule: Rule| {
        let rule = match rule {
            Rule::Ranked => MergeRule::Ranked,
            Rule::LatestWins => MergeRule::LatestWins,
        };
        async move {
            worker.set_merge_rule(tenant, KIND, rule).await?;
            worker.set_merge_rule(tenant, EDGE_KIND, rule).await
        }
    };
    // A case that starts ranked leaves both Kinds unset, so the database's
    // default is what is compared with the model (ADR-0034). The cases share a
    // database, so the settings an earlier one made are cleared first.
    db.admin()
        .await
        .execute_typed(
            "delete from gnomon.kind_merge where tenant_id = $1",
            &[(&tenant.0, Type::UUID)],
        )
        .await
        .unwrap();
    if case.rule != Rule::default() {
        set_rule(case.rule).await.unwrap();
    }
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
                        kind: EDGE_KIND.into(),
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
                let as_of = AsOf::current(at(f64::from(day)));
                // The Version to name, of the Node or Edge at that place.
                let version = if node < NODES {
                    let held = writer.read_node(tenant, nodes[node], as_of).await;
                    held.unwrap().map(|v| (v.id, v.valid_time))
                } else {
                    let held = writer.read_edge(tenant, edges[node - NODES], as_of).await;
                    held.unwrap().map(|v| (v.id, v.valid_time))
                };
                match version {
                    Some((version, valid_time)) => {
                        // Where the Version has the instant already, its own
                        // bound is stated, so that nothing moves in precision
                        // either, which the model does not see.
                        let held = match side {
                            Side::From => valid_time.from,
                            Side::To => valid_time.to,
                        };
                        let stated = at(f64::from(d));
                        let bound = if start(held) == Some(stated) {
                            held
                        } else {
                            Bound::At(stated)
                        };
                        let statement = BoundStatement {
                            episode: episodes[episode],
                            version,
                            side: match side {
                                Side::From => BoundSide::Start,
                                Side::To => BoundSide::End,
                            },
                            bound,
                        };
                        if node < NODES {
                            writer.state_bound(tenant, nodes[node], &statement).await
                        } else {
                            writer
                                .state_edge_bound(tenant, edges[node - NODES], &statement)
                                .await
                        }
                        .map(|o| o.recorded_at)
                    }
                    // No Version to name: the caller cannot state the bound.
                    None => Err(gnomon::Error::InvalidWrite("no Version holds".into())),
                }
            }
            // A batch writes Nodes alone or Edges alone.
            Tx::Writes(ws) if ws.iter().all(|w| w.node >= NODES) => {
                let batch: Vec<_> = ws
                    .iter()
                    .map(|w| {
                        (
                            edges[w.node - NODES],
                            Patch::new(episodes[w.episode], w.bounds().valid_time(), w.values()),
                        )
                    })
                    .collect();
                writer
                    .write_edges(tenant, &batch)
                    .await
                    .map(|o| o[0].recorded_at)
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
            &Tx::Restate {
                node,
                episode,
                day,
                from,
                to,
            } => {
                restate(
                    &writer,
                    tenant,
                    edges[node - NODES],
                    episodes[episode],
                    at(f64::from(day)),
                    (from.map(f64::from).map(at), to.map(f64::from).map(at)),
                )
                .await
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
            &Tx::Retract { node, episode, day } => {
                let as_of = AsOf::current(at(f64::from(day)));
                let episode = episodes[episode];
                // The Version that holds values at the day, as `restate`
                // takes it.
                let outcome = if node < NODES {
                    let held = writer
                        .read_node(tenant, nodes[node], as_of)
                        .await
                        .unwrap()
                        .filter(|v| !v.values.is_empty());
                    match held {
                        Some(v) => {
                            let retraction = Retraction {
                                episode,
                                version: v.id,
                            };
                            writer
                                .retract_node_version(tenant, nodes[node], &retraction)
                                .await
                        }
                        None => Err(gnomon::Error::InvalidWrite("no Version holds".into())),
                    }
                } else {
                    let edge = edges[node - NODES];
                    let held = writer
                        .read_edge(tenant, edge, as_of)
                        .await
                        .unwrap()
                        .filter(|v| !v.values.is_empty());
                    match held {
                        Some(v) => {
                            let retraction = Retraction {
                                episode,
                                version: v.id,
                            };
                            writer.retract_edge_version(tenant, edge, &retraction).await
                        }
                        None => Err(gnomon::Error::InvalidWrite("no Version holds".into())),
                    }
                };
                outcome.map(|o| o.recorded_at)
            }
        };
        oracle::tally(tx, outcome.is_ok());
        match outcome {
            Ok(i) => instants.push(Some(i)),
            Err(gnomon::Error::InvalidWrite(_)) => instants.push(None),
            Err(e) => panic!("{tx:?}: {e:?}"),
        }
        accepted.push(outcome.is_ok());
        let after = format!("transaction {}", t + 1);
        left_empty.extend(emptied(&admin, tenant, &nodes, &edges, &after).await);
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
    // The checks past RLS and the recomputations share one connection each
    // for the case. A new connection for each check took about 50 ms, and
    // with them and single-call reads the extended property took 300 s
    // alone on the 48-core machine and 430 s in CI, near the eight minutes
    // `.config/nextest.toml` gives it. With both shared, the same cases took
    // 107 s alone.
    let (admin, session) = (db.admin().await, db.admin().await);
    let Written {
        episodes,
        nodes,
        edges,
        accepted,
        instants,
        emptied: mut wrong,
    } = write_case(db, store, tenant, case).await;

    // Precision is outside the model, and the precision check knows writes
    // alone.
    let writes_alone = case.sequence.iter().all(|tx| matches!(tx, Tx::Writes(_)));
    let edge_writes = case
        .sequence
        .iter()
        .any(|tx| matches!(tx, Tx::Writes(ws) if ws.iter().any(|w| w.node >= NODES)));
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
            let before = ids(&admin, tenant).await;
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
                    if !exists(&admin, "node", nodes[n].0).await {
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
                    if !exists(&admin, "edge", edges[k].0).await {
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
            let after = format!("{erasure:?}");
            wrong.extend(emptied(&admin, tenant, &nodes, &edges, &after).await);
            assert_erasure_left_no_residue(&admin, tenant, &before, &recomputed_of).await;
            assert_search_counts_match_the_token_rows(&admin).await;
        }
        wrong.extend(
            whole_timeline_changes(&admin, &session, tenant, &nodes, &edges, &erased).await,
        );
        for (k, edge) in edges.iter().enumerate() {
            let got = exists(&admin, "edge", edge.0).await;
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
        // The step's reads share one transaction of the caller, the one
        // `Caller::read_nodes` and `Caller::read_edge` each open around the
        // same call. Nothing is written while it is open, so the reads see
        // what single calls would, without a BEGIN, the claims and a COMMIT
        // for each of the 130,000 or so of a default run.
        let mut tx = writer.transaction(tenant).await.unwrap();
        for (txs, as_of) in known {
            let mut previous: Vec<Option<gnomon::NodeVersion>> = vec![None; nodes.len()];
            for day in 0..=LAST_DAY {
                let d = f64::from(day);
                let as_of = AsOf {
                    valid_at: at(d),
                    ..as_of
                };
                let read = tx.read_nodes(&nodes, as_of).await.unwrap();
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
                // The Edges' Versions, which the model reads as places after
                // the Nodes, in a case that writes any. An Edge holds
                // whether or not a write stated a value, and the model holds
                // an Edge by its values alone.
                for (k, edge) in edges.iter().enumerate().filter(|_| edge_writes) {
                    let got = tx
                        .read_edge(*edge, as_of)
                        .await
                        .unwrap()
                        .map(|v| v.values)
                        .filter(|values| !values.is_empty());
                    reads += 1;
                    let want = &expected.steps[step].reads[txs - 1][NODES + k][day as usize];
                    if got != *want {
                        wrong.push(format!(
                            "{erased:?}, Edge {k}, after transaction {txs}, at day {d}: \
                             read {got:?}, the model {want:?}"
                        ));
                    }
                }
            }
        }
        tx.rollback().await.unwrap();
    }
    (wrong, reads, ran)
}

/// A connection in a transaction as `gnomon_writer`, the role the write
/// functions run as, with the claims of a caller of both Scopes, and UTC for
/// the bounds as text.
async fn writer_session(db: &TestDb, tenant: TenantId) -> Client {
    let client = db.admin().await;
    begin_as_writer(&client, tenant).await;
    client
}

/// Opens a transaction on `client` as [`writer_session`] does. A rollback
/// ends it, and with it the role and the claims.
async fn begin_as_writer(client: &Client, tenant: TenantId) {
    let claims = json!({
        "role": "authenticated",
        "app_metadata": { "tenant_id": tenant.0.to_string(), "scopes": SCOPES }
    })
    .to_string();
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
}

/// What recomputing the whole timeline of each Node and Edge that remains
/// would change (ADR-0055: it changes nothing). The merge runs as the role
/// the write functions run as, with a caller's claims, in a transaction on
/// `session` that is rolled back. `admin` reads which of them remain.
async fn whole_timeline_changes(
    admin: &Client,
    session: &Client,
    tenant: TenantId,
    nodes: &[NodeId],
    edges: &[EdgeId],
    erased: &Erased,
) -> Vec<String> {
    let mut targets = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        if exists(admin, "node", n.0).await {
            targets.push((format!("Node {i}"), n.0, false));
        }
    }
    for (i, e) in edges.iter().enumerate() {
        if exists(admin, "edge", e.0).await {
            targets.push((format!("Edge {i}"), e.0, true));
        }
    }
    begin_as_writer(session, tenant).await;
    let mut wrong = Vec::new();
    for (name, id, is_edge) in targets {
        let row = session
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
    session.batch_execute("rollback").await.unwrap();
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
        Candidate, Case, EDGES, Erasure, LAST_DAY, NODE_SCOPES, NODES, Tx, Window, Write, day_text,
        property_names,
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
                    values: read(&run.values, n >= NODES).unwrap(),
                    citations: run
                        .citations
                        .into_iter()
                        .map(|(p, e)| (name(p, n >= NODES).to_string(), e))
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
                .filter(|group| !empty.contains(group))
                .any(|group| {
                    [model::Side::From, model::Side::To].iter().all(|&side| {
                        s.bounds
                            .iter()
                            .any(|b| (b.tx, b.call) == group && !b.borrowed && b.side == side)
                    })
                })
        }

        /// The transaction and call of a group recorded under ranked merge of which
        /// one row is the statement taken for its bound and another is not,
        /// for Contributions that count at the end of the sequence. A group
        /// is taken whole or held whole (ADR-0008, #576). A group recorded
        /// under latest-wins is never held for a lost bound, so it can lose one
        /// to a ranked statement of a later transaction and be taken in part. A
        /// borrowed bound is in no group (ADR-0058).
        pub fn takes_a_ranked_group_in_part(&self) -> Option<model::Group> {
            let (c, s) = (&self.case, &self.stored);
            let (none, k) = (model::Erased::default(), c.sequence.len());
            let groups: std::collections::BTreeSet<model::Group> =
                s.bounds.iter().map(|b| (b.tx, b.call)).collect();
            groups.into_iter().find(|&group| {
                let taken: Vec<bool> = s
                    .bounds
                    .iter()
                    .filter(|b| {
                        (b.tx, b.call) == group
                            && !b.borrowed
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
            let mut before: Vec<model::Group> = vec![];
            for k in 1..=c.sequence.len() {
                let held = model::groups_held_for_an_empty_valid_time(c, s, &none, k);
                if held.iter().any(|group| !before.contains(group)) {
                    match c.sequence[k - 1] {
                        model::Tx::RetractEpisode(_) => released = true,
                        model::Tx::StateBound { .. } | model::Tx::Restate { .. } => restated = true,
                        _ => {}
                    }
                }
                before = held;
            }
            (released, restated)
        }
    }

    /// A property's name as the Store has it, for a Node or an Edge.
    fn name(p: Property, edge: bool) -> &'static str {
        let (name, aliases) = property_names(edge);
        match p {
            Property::Name => name,
            Property::Aliases => aliases,
            Property::Holds => "holds",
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
            edge_places: (0..EDGES.len()).collect(),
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
                    &Tx::Retract { node, episode, day } => model::Tx::Retract {
                        node,
                        episode,
                        day: Day::from(day),
                    },
                    &Tx::SetRule(rule) => model::Tx::SetRule(rule),
                    &Tx::Restate {
                        node,
                        episode,
                        day,
                        from,
                        to,
                    } => model::Tx::Restate {
                        node,
                        episode,
                        day: Day::from(day),
                        from: from.map(Day::from),
                        to: to.map(Day::from),
                    },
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
    /// `["x"]`. `edge` says whether the place is an Edge, whose properties
    /// have other names.
    fn read(r: &model::Read, edge: bool) -> Read {
        if r.is_empty() {
            return None;
        }
        Some(
            r.iter()
                .map(|&(p, v)| {
                    let value = match p {
                        Property::Name => json!(v),
                        Property::Aliases => json!([v]),
                        Property::Holds => json!(true),
                    };
                    (name(p, edge).to_string(), value)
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
                        .map(|k| {
                            k.iter()
                                .enumerate()
                                .map(|(p, days)| days.iter().map(|r| read(r, p >= NODES)).collect())
                                .collect()
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    /// What the model expects of the case.
    pub fn expect(case: &Case) -> Expected {
        let start = Instant::now();
        let versions = Versions::of(case);
        let stored = &versions.stored;
        let borrowed = || stored.bounds.iter().filter(|b| b.borrowed);
        let borrows = borrowed().next().is_some();
        BORROWING_CASES.fetch_add(u64::from(borrows), Ordering::Relaxed);
        // A write or a statement of a bound borrows nothing itself, so a
        // borrowed bound of one is its Episode's supply of an instant borrowed
        // before.
        let supplies = borrowed().any(|b| {
            let c = &stored.contributions[b.contribution];
            matches!(case.sequence[b.tx], Tx::Writes(_) | Tx::StateBound { .. })
                && c.value.is_some()
                && b.episode != c.episode
                && borrowed().any(|x| {
                    (x.contribution, x.side) == (b.contribution, b.side)
                        && x.tx < b.tx
                        && ![b.episode, c.episode].contains(&x.episode)
                })
        });
        SUPPLYING_CASES.fetch_add(u64::from(supplies), Ordering::Relaxed);
        let expected = expected(outcome(case));
        NANOS.fetch_add(
            u64::try_from(start.elapsed().as_nanos()).unwrap(),
            Ordering::Relaxed,
        );
        RUNS.fetch_add(1, Ordering::Relaxed);
        expected
    }

    /// An instant that an Episode's Contributions to a place borrow a bound
    /// at.
    #[derive(Clone)]
    pub struct Borrowed {
        pub place: usize,
        pub side: model::Side,
        pub at: u32,
        pub borrower: usize,
        /// Whether one of those Contributions states a value, and not a null.
        pub states_a_value: bool,
        pub suppliers: Vec<usize>,
    }

    /// The instants borrowed after the transactions of the case, for the
    /// generator to aim at.
    pub fn borrowed(case: &Case) -> Vec<Borrowed> {
        let stored = Versions::of(case).stored;
        let mut borrowed: Vec<Borrowed> = Vec::new();
        for b in stored.bounds.iter().filter(|b| b.borrowed) {
            let c = &stored.contributions[b.contribution];
            let at = u32::try_from(b.at).unwrap();
            let same = |x: &&mut Borrowed| {
                (x.place, x.side, x.at, x.borrower) == (c.node, b.side, at, c.episode)
            };
            match borrowed.iter_mut().find(same) {
                Some(x) => {
                    x.states_a_value |= c.value.is_some();
                    x.suppliers.push(b.episode);
                }
                None => borrowed.push(Borrowed {
                    place: c.node,
                    side: b.side,
                    at,
                    borrower: c.episode,
                    states_a_value: c.value.is_some(),
                    suppliers: vec![b.episode],
                }),
            }
        }
        borrowed
    }

    /// The model's reads of the case before any Erasure, `reads[k - 1][node]
    /// [day]` after `k` transactions, for the generator to aim at. These runs
    /// are left out of the time [`report`] gives per case.
    pub fn reads(case: &Case) -> Vec<Vec<Vec<Read>>> {
        expected(outcome(case)).steps.swap_remove(0).reads
    }

    /// Counts of transactions by kind and outcome: accepted and refused
    /// batches of writes, Ends of validity, Episode Retractions, rule changes,
    /// statements of a bound, repeats and Retractions of a Version.
    pub static TALLY: [AtomicU64; 14] = [const { AtomicU64::new(0) }; 14];

    /// The places in [`TALLY`] of the accepted batches of writes, Ends of
    /// validity, Episode Retractions, rule changes, statements of a bound,
    /// repeats and Retractions of a Version.
    /// The refused ones of each kind follow.
    const WRITES: usize = 0;
    const END_OF_VALIDITY: usize = 2;
    const EPISODE_RETRACTION: usize = 4;
    const RULE_CHANGE: usize = 6;
    const BOUND: usize = 8;
    const REPEAT: usize = 10;
    const RETRACTION: usize = 12;

    pub fn tally(tx: &Tx, ok: bool) {
        let kind = match tx {
            Tx::Writes(_) => WRITES,
            Tx::EndOfValidity { .. } => END_OF_VALIDITY,
            Tx::EpisodeRetraction(_) => EPISODE_RETRACTION,
            Tx::SetRule(_) => RULE_CHANGE,
            Tx::StateBound { .. } => BOUND,
            Tx::Restate { .. } => REPEAT,
            Tx::Retract { .. } => RETRACTION,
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

    /// The repeats the Store accepted and refused so far.
    pub fn repeats() -> (u64, u64) {
        counted(REPEAT)
    }

    /// The Retractions of a Version the Store accepted and refused so far.
    pub fn retractions() -> (u64, u64) {
        counted(RETRACTION)
    }

    /// The cases run so far whose model stores a borrowed bound.
    pub static BORROWING_CASES: AtomicU64 = AtomicU64::new(0);

    pub fn borrowing_cases() -> u64 {
        BORROWING_CASES.load(Ordering::Relaxed)
    }

    /// The cases run so far with the shape of #626: one Episode states a value
    /// and borrows a bound of it, a second supplied that bound, and a write or
    /// a statement of a third supplies it later.
    pub static SUPPLYING_CASES: AtomicU64 = AtomicU64::new(0);

    pub fn supplying_cases() -> u64 {
        SUPPLYING_CASES.load(Ordering::Relaxed)
    }

    /// Prints the time spent in the model beside the time of the whole run.
    pub fn report(total: std::time::Duration) {
        let t = |kind: usize| {
            let (accepted, refused) = counted(kind);
            format!("{accepted}/{refused}")
        };
        println!("Cases whose repeats borrow a bound: {}", borrowing_cases());
        println!(
            "Cases where a third Episode supplies a borrowed bound later: {}",
            supplying_cases()
        );
        println!(
            "Transactions accepted/refused: writes {}, Ends of validity {}, Episode Retractions \
             {}, rule changes {}, statements of a bound {}, repeats {}, Retractions of a Version \
             {}",
            t(WRITES),
            t(END_OF_VALIDITY),
            t(EPISODE_RETRACTION),
            t(RULE_CHANGE),
            t(BOUND),
            t(REPEAT),
            t(RETRACTION)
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
