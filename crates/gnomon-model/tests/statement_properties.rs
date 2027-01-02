//! The promises of ADR-0066 about the reference model of the new Store core, as
//! property tests. They need no database. A change to what one claims, as
//! against how it is checked, is called out in the pull request body, because a
//! wrong statement can still pass (CODING_STANDARDS.md).
//!
//! A case is a history that calls made, one after another, each worked out by
//! the model from what is believed when its turn comes. So it holds only what
//! the Store can hold. "The same reads" is the same [`Belief`] about every Node
//! and Edge, at every known-at where an answer can change, just before each, and
//! now. A [`Belief`] covers all of Valid time.
//!
//! What an Erasure leaves is taken from "Erasure and the queue" of #757, since
//! `src/statement/RULES.md` does not say it.
//!
//! `GNOMON_MODEL_CASES` sets how many cases each takes, by default [`CASES`].
//! nextest ends a test after 180 s, so run a long search with `cargo test`.

#![cfg(feature = "model")]
#![allow(clippy::unwrap_used)]

mod support;

use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::statement::{
    Belief, Body, Call, Corrected, Date, EdgeId, Episode, EpisodeId, History, Instant, NodeId,
    Period, Place, Precision, Property, PropertyName, Run, Side, Statement, StatementId, Value,
};
use gnomon_model::statement_model::{belief, call};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use support::{midnight, named};

/// The cases each property takes by default.
const CASES: u32 = 5_000;

/// A case has fewer writes than this.
const WRITES: usize = 20;

/// The Edges, and the two Nodes that each joins.
const EDGES: [(u128, [u128; 2]); 3] = [(1, [1, 2]), (2, [1, 2]), (3, [2, 3])];

/// What is written about and read. Nothing is said of the third Node.
const PLACES: [Place; 5] = [
    Place::Edge(EdgeId(1)),
    Place::Edge(EdgeId(2)),
    Place::Edge(EdgeId(3)),
    Place::Node(NodeId(1)),
    Place::Node(NodeId(2)),
];

// ---------------------------------------------------------------------------
// The generator.

#[derive(Clone, Debug)]
struct Source {
    reference: Instant,
    authority: i32,
    /// The write before which it arrived, if it then waited to be processed.
    /// Its first write takes that time.
    arrived: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Contribute,
    /// A change with no stated date, which starts at the Reference time.
    Undated,
    Correct,
    Retract,
    Move,
    End,
    Replace,
    AddAlias,
    RetractAlias,
    RetractEpisode,
}

/// What one write says, before it is fitted to what is believed then.
#[derive(Clone, Debug)]
struct Draw {
    kind: Kind,
    episode: usize,
    place: usize,
    /// `p` or `q`, or `Holds`.
    property: usize,
    value: usize,
    from: Option<Date>,
    to: Option<Date>,
    at: Instant,
    /// Chooses among what belief offers.
    pick: usize,
}

#[derive(Clone, Copy, Debug)]
enum Erasure {
    Episode(u128),
    Node(u128),
    Edge(u128),
}

#[derive(Clone, Debug)]
struct Drawn {
    sources: Vec<Source>,
    draws: Vec<Draw>,
    erasures: Vec<Erasure>,
}

fn instant() -> impl Strategy<Value = Instant> {
    (1..=6i8, prop_oneof![Just(1i8), Just(10), Just(20)]).prop_map(|(m, d)| midnight(m, d))
}

fn date() -> impl Strategy<Value = Date> {
    (
        instant(),
        prop_oneof![1 => Just(Precision::Month), 2 => Just(Precision::Day)],
    )
        .prop_map(|(at, precision)| Date {
            period: Period::containing(at, precision),
            from_reference: false,
        })
}

fn source(writes: usize) -> impl Strategy<Value = Source> {
    (
        instant(),
        prop_oneof![4 => Just(0), 1 => Just(1)],
        proptest::option::weighted(0.3, 0..writes),
    )
        .prop_map(|(reference, authority, arrived)| Source {
            reference,
            authority,
            arrived,
        })
}

fn draw() -> impl Strategy<Value = Draw> {
    let kind = prop_oneof![
        8 => Just(Kind::Contribute),
        1 => Just(Kind::Undated),
        4 => Just(Kind::Correct),
        1 => Just(Kind::Retract),
        2 => Just(Kind::Move),
        3 => Just(Kind::End),
        6 => Just(Kind::Replace),
        1 => Just(Kind::AddAlias),
        1 => Just(Kind::RetractAlias),
        1 => Just(Kind::RetractEpisode),
    ];
    let place =
        prop_oneof![4 => Just(0usize), 4 => Just(1), 1 => Just(2), 2 => Just(3), 1 => Just(4)];
    (
        (kind, 0..8usize, place, 0..3usize, 0..2usize),
        (
            proptest::option::weighted(0.8, date()),
            proptest::option::weighted(0.3, date()),
            instant(),
            0..8usize,
        ),
    )
        .prop_map(
            |((kind, episode, place, property, value), (from, to, at, pick))| Draw {
                kind,
                episode,
                place,
                property,
                value,
                from,
                to,
                at,
                pick,
            },
        )
}

fn erasure() -> impl Strategy<Value = Erasure> {
    prop_oneof![
        4 => (0..5u128).prop_map(Erasure::Episode),
        1 => (1..3u128).prop_map(Erasure::Node),
        2 => (1..4u128).prop_map(Erasure::Edge),
    ]
}

fn drawn() -> impl Strategy<Value = Drawn> {
    (
        proptest::collection::vec(source(WRITES), 2..6),
        proptest::collection::vec(draw(), 1..WRITES),
        proptest::collection::vec(erasure(), 2..4),
    )
        .prop_map(|(sources, draws, erasures)| Drawn {
            sources,
            draws,
            erasures,
        })
}

/// One write that the Store accepted.
struct Write {
    /// What was stored before it and after it.
    before: History,
    after: History,
    /// Its Recorded time, which is that of an Episode Retraction too.
    recorded: Instant,
}

/// The time of the write at this place in the sequence.
fn clock(write: usize) -> Instant {
    let hours = i64::try_from(write).unwrap() * 3_600_000_000;
    Instant::from_microsecond(midnight(12, 1).microsecond() + hours).unwrap()
}

impl Drawn {
    fn writes(&self) -> Vec<Write> {
        let mut history = History::default();
        for (id, source) in (0..).zip(&self.sources) {
            let episode = Episode {
                reference: source.reference,
                authority: source.authority,
                retracted: None,
            };
            history.episodes.insert(EpisodeId(id), episode);
        }
        let mut waiting: BTreeMap<usize, usize> = (0..)
            .zip(&self.sources)
            .filter_map(|(i, source)| Some((i, source.arrived?)))
            .collect();
        let mut writes = Vec::new();
        for (i, draw) in self.draws.iter().enumerate() {
            // A retracted Episode writes nothing more.
            let standing: Vec<usize> = (0..self.sources.len())
                .filter(|i| history.episodes[&EpisodeId(*i as u128)].retracted.is_none())
                .collect();
            if standing.is_empty() {
                break;
            }
            let source = standing[draw.episode % standing.len()];
            let episode = EpisodeId(source as u128);
            let before = history.clone();
            let now = clock(i + 1);
            if let Kind::RetractEpisode = draw.kind {
                history.episodes.get_mut(&episode).unwrap().retracted = Some(now);
                writes.push(Write {
                    before,
                    after: history.clone(),
                    recorded: now,
                });
                continue;
            }
            let Some(asked) = draw.call(&history, episode, self.sources[source].reference) else {
                continue;
            };
            let Ok(new) = call(&history, &asked) else {
                continue;
            };
            let recorded = waiting.remove(&source).map_or(now, |at| clock(at).min(now));
            for (position, new) in (0..).zip(new) {
                history.statements.push(Statement {
                    id: StatementId((i as u128) * 100 + u128::from(position)),
                    place: new.place,
                    episode,
                    recorded,
                    number: i as u64,
                    position,
                    body: new.body,
                });
            }
            writes.push(Write {
                before,
                after: history.clone(),
                recorded,
            });
        }
        writes
    }

    /// All that was stored in the end.
    fn history(&self) -> History {
        self.writes()
            .pop()
            .map_or_else(History::default, |write| write.after)
    }
}

/// What one property reads at an instant, and the run there.
fn read(belief: &Belief, property: &Property, at: Instant) -> Option<Value> {
    let covers = |from: Option<Period>, to: Option<Period>| {
        from.is_none_or(|from| from.start() <= at) && to.is_none_or(|to| at < to.start())
    };
    let runs = belief.properties.get(property)?;
    let run = runs.iter().find(|run| covers(run.from, run.to))?;
    Some(run.value.clone())
}

/// An instant of the run: this one if it is in it, or its first or last.
fn within(run: &Run, at: Instant) -> Instant {
    let from = run.from.map_or(at, |from| at.max(from.start()));
    run.to.map_or(from, |to| from.min(to.start().just_before()))
}

impl Draw {
    /// The call, of a caller who saw what is believed. There is none where
    /// belief offers nothing to make it about.
    fn call(&self, history: &History, episode: EpisodeId, reference: Instant) -> Option<Call> {
        let place = PLACES[self.place];
        let node = NodeId(1 + (self.place % 2) as u128);
        let now = |place: Place| belief(history, place, None);
        let edge = matches!(place, Place::Edge(_));
        let property = match self.property {
            0 => named("p"),
            1 => named("q"),
            _ if edge => Property::Holds,
            _ => named("p"),
        };
        let value = Value(["a", "b"][self.value].into());
        let name = match &property {
            Property::Named(name) => Some(name.clone()),
            Property::Holds => None,
        };
        let (from, to) = (self.from, self.to);
        let change = from.or(to).unwrap_or(Date {
            period: Period::containing(self.at, Precision::Day),
            from_reference: false,
        });
        // Mostly in a run of the property, and a caller who looks elsewhere.
        let run = || {
            let now = now(place);
            let runs = now.properties.get(&property)?;
            Some(runs[self.pick % runs.len()].clone())
        };
        let at = || match run() {
            Some(run) if self.pick < 6 => within(&run, self.at),
            _ => self.at,
        };
        Some(match self.kind {
            Kind::Contribute | Kind::Undated => {
                let undated = matches!(self.kind, Kind::Undated).then(|| Date {
                    period: Period::containing(reference, Precision::Day),
                    from_reference: true,
                });
                let (from, to) = undated.map_or((from, to), |from| (Some(from), None));
                Call::Contribute {
                    place,
                    episode,
                    values: name.map(|name| (name, value)).into_iter().collect(),
                    from,
                    to,
                }
            }
            Kind::Correct => {
                let at = at();
                let saw = read(&now(place), &property, at);
                let corrected = |name: PropertyName| (name, Corrected { saw, value });
                Call::Correct {
                    place,
                    episode,
                    at,
                    values: name.map(corrected).into_iter().collect(),
                    from,
                    to,
                }
            }
            Kind::Retract => {
                let at = at();
                let saw = read(&now(place), &property, at)?;
                Call::Retract {
                    place,
                    episode,
                    at,
                    saw: [(property, saw)].into(),
                }
            }
            Kind::Move => {
                let run = run()?;
                let (side, saw) = match (run.from, run.to) {
                    (Some(from), to) if to.is_none() || self.pick < 4 => (Side::From, from),
                    (_, to) => (Side::To, to?),
                };
                Call::MoveDate {
                    place,
                    episode,
                    at: within(&run, self.at),
                    property,
                    side,
                    saw,
                    to: change,
                }
            }
            Kind::End => Call::End {
                place,
                episode,
                properties: [property].into(),
                at: change,
            },
            Kind::Replace => {
                let older = self.place % 3;
                let newer = (older + 1 + self.pick % 2) % 3;
                let edge = |index: usize| EdgeId(EDGES[index].0);
                Call::Replace {
                    older: edge(older),
                    newer: edge(newer),
                    episode,
                }
            }
            Kind::AddAlias => Call::AddAlias {
                node,
                episode,
                name: ["Ada", "ada ", "Bea"][self.pick % 3].into(),
            },
            Kind::RetractAlias => Call::RetractAlias {
                node,
                episode,
                name: now(Place::Node(node)).aliases.first()?.clone(),
            },
            Kind::RetractEpisode => return None,
        })
    }
}

// ---------------------------------------------------------------------------
// Erasure.

/// What is stored after an Erasure.
fn erase(history: &History, erasure: Erasure) -> History {
    let mut left = history.clone();
    match erasure {
        Erasure::Episode(id) => {
            left.episodes.remove(&EpisodeId(id));
            left.statements.retain(|s| s.episode != EpisodeId(id));
        }
        Erasure::Node(id) => {
            let edges = EDGES.iter().filter(|(_, joins)| joins.contains(&id));
            let edges: BTreeSet<u128> = edges.map(|(edge, _)| *edge).collect();
            left.statements.retain(|s| match s.place {
                Place::Node(node) => node != NodeId(id),
                Place::Edge(edge) => !edges.contains(&edge.0),
            });
        }
        Erasure::Edge(id) => left
            .statements
            .retain(|s| s.place != Place::Edge(EdgeId(id))),
    }
    // A Node or an Edge goes when nothing says anything of it that could be
    // read, and a Node only when no Edge joins it. An Edge has to go first.
    let edges: BTreeSet<EdgeId> = EDGES.iter().map(|(edge, _)| EdgeId(*edge)).collect();
    let stated = |history: &History, place: Place| {
        history.statements.iter().any(|s| {
            s.place == place
                && matches!(
                    s.body,
                    Body::Contribution { .. } | Body::Alias { .. } | Body::Correction { .. }
                )
        })
    };
    let gone: BTreeSet<EdgeId> = edges
        .into_iter()
        .filter(|edge| !stated(&left, Place::Edge(*edge)))
        .collect();
    let joined = |node: NodeId| {
        EDGES
            .iter()
            .any(|(edge, joins)| !gone.contains(&EdgeId(*edge)) && joins.contains(&node.0))
    };
    let before = left.clone();
    left.statements.retain(|s| match s.place {
        Place::Edge(edge) => !gone.contains(&edge),
        Place::Node(node) => stated(&before, s.place) || joined(node),
    });
    left.statements
        .retain(|s| !matches!(&s.body, Body::Replacement { newer } if gone.contains(newer)));
    // No Statement that stays names one that went.
    let ids: BTreeSet<StatementId> = left.statements.iter().map(|s| s.id).collect();
    for statement in &mut left.statements {
        match &mut statement.body {
            Body::Correction { replaces, .. } => replaces.retain(|id| ids.contains(id)),
            Body::Retraction { targets } => targets.retain(|id| ids.contains(id)),
            Body::Bound { targets, .. } => targets.retain(|(id, _)| ids.contains(id)),
            _ => {}
        }
    }
    left
}

// ---------------------------------------------------------------------------
// The properties.

/// Every known-at at which an answer can change: the Recorded time of each
/// Statement and of each Episode Retraction.
fn changes(history: &History) -> BTreeSet<Instant> {
    let recorded = history.statements.iter().map(|s| s.recorded);
    let retracted = history.episodes.values().filter_map(|e| e.retracted);
    recorded.chain(retracted).collect()
}

/// Each of [`changes`], the instant before each, and now.
fn known_ats(history: &History) -> BTreeSet<Option<Instant>> {
    changes(history)
        .into_iter()
        .flat_map(|at| [Some(at.just_before()), Some(at)])
        .chain([None])
        .collect()
}

/// Asserts that two histories give the same reads at these known-ats.
fn same_reads(
    left: &History,
    right: &History,
    known_ats: impl IntoIterator<Item = Option<Instant>>,
) -> Result<(), TestCaseError> {
    for known_at in known_ats {
        for place in PLACES {
            prop_assert_eq!(
                belief(left, place, known_at),
                belief(right, place, known_at),
                "{:?} at {:?}, of {:#?} and {:#?}",
                place,
                known_at,
                left,
                right
            );
        }
    }
    Ok(())
}

/// Retract Episode reads as Erase Episode, at every known-at from the Episode
/// Retraction on, and now. Before it, a Retraction changes no read and an
/// Erasure can. Writes after the Retraction are in both histories.
fn retract_reads_as_erase(drawn: &Drawn) -> Result<(), TestCaseError> {
    let history = drawn.history();
    let end = clock(drawn.draws.len() + 1);
    for id in history.episodes.keys() {
        let mut retracted = history.clone();
        let episode = retracted.episodes.get_mut(id).unwrap();
        let from = *episode.retracted.get_or_insert(end);
        let erased = erase(&history, Erasure::Episode(id.0));
        let known_ats = known_ats(&retracted);
        let since = known_ats
            .into_iter()
            .filter(|at| at.is_none_or(|at| at >= from));
        same_reads(&retracted, &erased, since)?;
    }
    Ok(())
}

/// Erasures of Episodes, Nodes and Edges give the same reads in any order.
fn erasures_commute(drawn: &Drawn) -> Result<(), TestCaseError> {
    let history = drawn.history();
    let in_order = drawn
        .erasures
        .iter()
        .fold(history.clone(), |h, e| erase(&h, *e));
    for turn in 0..drawn.erasures.len() {
        for reverse in [false, true] {
            let mut erasures = drawn.erasures.clone();
            erasures.rotate_left(turn);
            if reverse {
                erasures.reverse();
            }
            let other = erasures.iter().fold(history.clone(), |h, e| erase(&h, *e));
            same_reads(&in_order, &other, known_ats(&history))?;
        }
    }
    Ok(())
}

/// A new write, or an Episode Retraction, never changes a read at a known-at
/// before its Recorded time. That of an Episode that waited to be processed is
/// when it arrived.
fn a_write_changes_no_earlier_read(drawn: &Drawn) -> Result<(), TestCaseError> {
    for write in drawn.writes() {
        let known_ats = known_ats(&write.after);
        let earlier = known_ats
            .into_iter()
            .filter(|at| at.is_some_and(|at| at < write.recorded));
        same_reads(&write.before, &write.after, earlier)?;
    }
    Ok(())
}

/// Belief changes at no known-at other than the Recorded time of a Statement or
/// of an Episode Retraction. So at any known-at it is what it was at the latest
/// of those, and before the first of them nothing is believed.
///
/// ADR-0066 promises that the history read agrees with a read at each known-at.
/// This is the part of it that is about belief. The read itself is #770.
fn belief_changes_only_when_something_is_recorded(drawn: &Drawn) -> Result<(), TestCaseError> {
    let history = drawn.history();
    let changes = changes(&history);
    let ends = [Instant::MIN, Instant::MAX];
    // Just before each change, just after it and a second later, when nothing was
    // recorded, and the Reference times, which are Valid time and change nothing
    // known.
    let after = |at: Instant, by| Instant::from_microsecond(at.microsecond() + by).unwrap();
    let between = changes
        .iter()
        .flat_map(|at| [-1, 1, 1_000_000].map(|by| after(*at, by)));
    let references = history.episodes.values().map(|e| e.reference);
    let probes: BTreeSet<Instant> = between.chain(references).chain(ends).collect();
    for place in PLACES {
        for probe in &probes {
            let latest = changes.range(..=*probe).next_back();
            let then = latest.map_or_else(Belief::default, |at| belief(&history, place, Some(*at)));
            prop_assert_eq!(
                belief(&history, place, Some(*probe)),
                then,
                "{:?} at {:?}, of {:#?}",
                place,
                probe,
                &history
            );
        }
        let last = belief(&history, place, Some(Instant::MAX));
        prop_assert_eq!(belief(&history, place, None), last);
    }
    Ok(())
}

#[track_caller]
fn holds(property: fn(&Drawn) -> Result<(), TestCaseError>) {
    let cases = std::env::var("GNOMON_MODEL_CASES").map_or(CASES, |cases| {
        cases.parse().expect("GNOMON_MODEL_CASES is a whole number")
    });
    let config = Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    };
    if let Err(e) = TestRunner::new(config).run(&drawn(), |drawn| property(&drawn)) {
        panic!("{e}");
    }
}

#[test]
fn retract_episode_reads_as_erase_episode_from_then_on() {
    holds(retract_reads_as_erase);
}

#[test]
fn erasures_give_the_same_reads_in_any_order() {
    holds(erasures_commute);
}

#[test]
fn a_new_write_never_changes_an_earlier_known_at_read() {
    holds(a_write_changes_no_earlier_read);
}

#[test]
fn belief_changes_at_no_known_at_but_a_recorded_time_or_a_retraction() {
    holds(belief_changes_only_when_something_is_recorded);
}

/// The properties would hold for want of anything to test them if the calls
/// were refused, or if no Replacement had an effect.
#[test]
fn the_generator_reaches_what_the_properties_are_about() {
    const SAMPLE: usize = 2_000;
    let config = Config {
        failure_persistence: None,
        ..Config::default()
    };
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[7; 32]);
    let mut runner = TestRunner::new_with_rng(config, rng);
    let mut reached: BTreeMap<&str, usize> = BTreeMap::new();
    for _ in 0..SAMPLE {
        let drawn = drawn().new_tree(&mut runner).unwrap().current();
        let writes = drawn.writes();
        let history = drawn.history();
        let now = |history: &History| PLACES.map(|place| belief(history, place, None));
        let without = |drop: fn(&Body) -> bool| {
            let mut history = history.clone();
            history.statements.retain(|s| !drop(&s.body));
            now(&history) != now(&drawn.history())
        };
        let erased = |erasure| now(&erase(&history, erasure)) != now(&history);
        let reaches = [
            (
                "a Replacement",
                without(|b| matches!(b, Body::Replacement { .. })),
            ),
            (
                "a Correction",
                without(|b| matches!(b, Body::Correction { .. })),
            ),
            (
                "a Retraction",
                without(|b| matches!(b, Body::Retraction { .. })),
            ),
            ("an End", without(|b| matches!(b, Body::End { .. }))),
            (
                "a Bound statement",
                without(|b| matches!(b, Body::Bound { .. })),
            ),
            (
                "an Alias",
                now(&history).iter().any(|b| !b.aliases.is_empty()),
            ),
            (
                "an Episode that waited",
                writes
                    .iter()
                    .zip(writes.iter().skip(1))
                    .any(|(one, next)| next.recorded < one.recorded),
            ),
            (
                "an Episode Retraction that changes belief",
                writes.iter().any(|w| {
                    w.before.statements.len() == w.after.statements.len()
                        && now(&w.before) != now(&w.after)
                }),
            ),
            (
                "an Erasure of an Episode that changes belief",
                (0..5).any(|id| erased(Erasure::Episode(id))),
            ),
            (
                "an Erasure of a newer Edge that changes the older one",
                (1..4).any(|id| {
                    let left = erase(&history, Erasure::Edge(id));
                    PLACES.iter().any(|place| {
                        *place != Place::Edge(EdgeId(id))
                            && belief(&left, *place, None) != belief(&history, *place, None)
                    })
                }),
            ),
        ];
        for (what, is_reached) in reaches {
            *reached.entry(what).or_default() += usize::from(is_reached);
        }
    }
    println!("{reached:#?}");
    for (what, count) in &reached {
        assert!(*count >= 100, "{what} in {count} of {SAMPLE} cases");
    }
}
