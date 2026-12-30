//! PROTOTYPE. Random histories over two Edges, held to what ADR-0007 asks of
//! Retract Episode and Erasure.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use gnomon_model::one_pass::{At, Op, Precision, Span, Statement, Version};
use gnomon_model::said::Log;
use gnomon_model::*;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{RngAlgorithm, TestRng, TestRunner};

const A: usize = 2;
const B: usize = 3;

/// What a write states. `Name` stands for the employer and `Aliases` for the
/// title: two properties, the first one required.
const NAMES: [&[(Property, Value)]; 5] = [
    &[(Property::Name, Some("works at"))],
    &[(Property::Name, Some("advises"))],
    &[(Property::Aliases, Some("director"))],
    &[
        (Property::Name, Some("works at")),
        (Property::Aliases, Some("director")),
    ],
    &[
        (Property::Name, Some("works at")),
        (Property::Aliases, Some("manager")),
    ],
];

/// The rules to run.
const MODES: [&str; 5] = [
    "#703 (marked repeats)",
    "#706",
    "#706, repeat dates for all properties together",
    "#706, Correction rejects whole statements",
    "#706, dates only from statements that took none",
];

fn new_log(mode: usize) -> Log {
    let mut log = Log::new();
    log.marked = mode == 0;
    log.whole_correction = mode == 0 || mode == 3;
    log.together = mode == 2;
    log.from_originals = mode == 4;
    log
}

/// Whether the two places are Edges, or Nodes, which have no Links.
fn nodes_only(c: &Case) -> bool {
    c.edges.is_empty()
}

fn node_world(episodes: Vec<Episode>) -> Case {
    Case {
        rule: Rule::Ranked,
        episodes,
        node_scopes: vec![0; 4],
        edges: vec![],
        edge_places: vec![],
        sequence: vec![],
    }
}

/// The days on which a place has a value but not the required one.
fn lacking(c: &Case, log: &Log, k: usize, place: usize) -> Vec<Day> {
    let belief = log.belief(c, &Erased::default(), k);
    (0..40)
        .filter(|&d| {
            let v = belief.values(c, place, d);
            v[0].is_none() && v[1].is_some()
        })
        .collect()
}

fn world(rule: Rule, episodes: Vec<Episode>) -> Case {
    let edge = EdgeAt {
        scope: 0,
        source: 0,
        target: 1,
    };
    Case {
        rule,
        episodes,
        node_scopes: vec![0, 0],
        edges: vec![edge, edge],
        edge_places: vec![0, 1],
        sequence: vec![],
    }
}

fn versions(c: &Case, log: &Log, er: &Erased, k: usize, place: usize) -> Vec<Version> {
    log.belief(c, er, k).versions(c, place)
}

fn both(c: &Case, log: &Log, er: &Erased, k: usize) -> [Vec<Version>; 2] {
    let belief = log.belief(c, er, k);
    [A, B].map(|place| belief.versions(c, place))
}

/// The values only, a day at a time, without precision.
fn values(c: &Case, log: &Log, er: &Erased, k: usize) -> Vec<[Value; 2]> {
    let belief = log.belief(c, er, k);
    [A, B]
        .into_iter()
        .flat_map(|p| (0..40).map(move |d| (p, d)))
        .map(|(p, d)| belief.values(c, p, d))
        .collect()
}

// ---------------------------------------------------------------------------
// Random histories.

const EPISODES: usize = 4;

#[derive(Debug, Clone)]
struct Pick {
    kind: u32,
    place: bool,
    episode: usize,
    /// Chooses the Version a statement is about, and that of the other Edge.
    aim: (usize, usize),
    span: Span,
    side: bool,
    value: usize,
}

#[derive(Debug, Clone)]
struct History {
    rule: Rule,
    episodes: Vec<Episode>,
    picks: Vec<Pick>,
}

fn precision() -> impl Strategy<Value = Precision> {
    prop_oneof![
        1 => Just(Precision::Month),
        1 => Just(Precision::Week),
        2 => Just(Precision::Day),
    ]
}

fn at() -> impl Strategy<Value = Option<At>> {
    proptest::option::weighted(
        0.7,
        (1..28i64, precision()).prop_map(|(d, p)| At::new(d, p)),
    )
}

fn history() -> impl Strategy<Value = History> {
    let pick = (
        0..20u32,
        any::<bool>(),
        0..EPISODES,
        any::<(usize, usize)>(),
        (at(), at()),
        any::<bool>(),
        0..NAMES.len(),
    )
        .prop_map(
            |(kind, place, episode, aim, (from, to), side, value)| Pick {
                kind,
                place,
                episode,
                aim,
                span: Span { from, to },
                side,
                value,
            },
        );
    (
        any::<bool>(),
        proptest::collection::vec((1..28i64, 0..3i64), EPISODES),
        proptest::collection::vec(pick, 3..11),
    )
        .prop_map(|(ranked, episodes, picks)| History {
            rule: if ranked {
                Rule::Ranked
            } else {
                Rule::LatestWins
            },
            episodes: episodes
                .into_iter()
                .map(|(reference, authority)| Episode {
                    scope: 0,
                    reference,
                    authority,
                })
                .collect(),
            picks,
        })
}

/// A day on which a place holds a Version, chosen by `pick`, if any.
fn a_held_day(c: &Case, log: &Log, t: usize, place: usize, pick: usize) -> Option<Day> {
    let held: Vec<Day> = versions(c, log, &Erased::default(), t, place)
        .into_iter()
        .map(|v| match (v.span.from, v.span.to) {
            (Some(from), _) => from.day,
            (None, Some(to)) => to.day - 1,
            (None, None) => 10,
        })
        .collect();
    held.get(pick % held.len().max(1)).copied()
}

/// The operation a pick makes after `t` transactions, and its name.
fn op(c: &Case, log: &Log, t: usize, p: &Pick) -> (&'static str, Op) {
    let (place, other) = if p.place { (A, B) } else { (B, A) };
    let episode = p.episode;
    let mut span = p.span;
    if span.is_empty() {
        span = Span {
            from: span.to,
            to: span.from,
        };
    }
    if span.is_empty() {
        span.to = None;
    }
    let value = NAMES[p.value];
    let statement = |values: Vec<(Property, Value)>| Statement {
        place,
        episode,
        span,
        values,
    };
    let write = ("write", Op::Write(vec![statement(value.to_vec())]));
    let here = a_held_day(c, log, t, place, p.aim.0);
    let there = a_held_day(c, log, t, other, p.aim.1);
    let at = span.from.or(span.to).unwrap_or(At::new(9, Precision::Day));
    let side = if p.side { Side::From } else { Side::To };
    match (p.kind, here, there) {
        (0..=3, _, Some(day)) if !nodes_only(c) => (
            "write that ends at the other Edge's start",
            Op::WriteUntil {
                statement: statement(value.to_vec()),
                other,
                day,
            },
        ),
        (4..=6, Some(day), _) => {
            let values = if p.side && !nodes_only(c) {
                vec![(Property::Holds, None)]
            } else {
                value.to_vec()
            };
            (
                "Correction",
                Op::Correct {
                    statement: statement(values),
                    day,
                },
            )
        }
        (7..=9, Some(day), _) => (
            "repeat",
            Op::Repeat {
                place,
                episode,
                day,
                span,
            },
        ),
        (10, Some(day), Some(other_day)) if !nodes_only(c) => (
            "end stated at the other Edge's start",
            Op::EndAtStart {
                place,
                episode,
                day,
                other,
                other_day,
            },
        ),
        (11..=12, Some(day), _) => (
            "bound statement",
            Op::StateBound {
                place,
                episode,
                day,
                side,
                at,
            },
        ),
        // One day into the Version, or on the day stated.
        (13..=14, Some(day), _) => {
            let at = if p.side {
                At::new(day + 1, Precision::Day)
            } else {
                at
            };
            ("End of validity", Op::End { place, episode, at })
        }
        (15, Some(day), _) => (
            "Retraction",
            Op::Retract {
                place,
                episode,
                day,
            },
        ),
        (16, _, _) if p.side => ("Episode Retraction", Op::RetractEpisode(episode)),
        _ => write,
    }
}

fn episode_of(op: &Op) -> usize {
    match *op {
        Op::Write(ref ws) => ws[0].episode,
        Op::WriteUntil { ref statement, .. } | Op::Correct { ref statement, .. } => {
            statement.episode
        }
        Op::End { episode, .. }
        | Op::Retract { episode, .. }
        | Op::RetractEpisode(episode)
        | Op::EraseEpisode(episode)
        | Op::StateBound { episode, .. }
        | Op::EndAtStart { episode, .. }
        | Op::Repeat { episode, .. } => episode,
        Op::SetRule(_) => usize::MAX,
    }
}

#[derive(Default)]
struct Seen {
    counts: BTreeMap<String, u32>,
    smallest: BTreeMap<String, String>,
}

impl Seen {
    fn add(&mut self, name: &str, example: impl FnOnce() -> String) {
        *self.counts.entry(name.into()).or_default() += 1;
        let text = example();
        if !text.is_empty() {
            let best = self
                .smallest
                .entry(name.into())
                .or_insert_with(|| text.clone());
            if text.len() < best.len() {
                *best = text;
            }
        }
    }
}

fn check(h: &History, c: &Case, mode: usize, seen: &mut Seen) -> Vec<Op> {
    let c = c.clone();
    let none = Erased::default();
    let mut log = new_log(mode);
    let mut ops = vec![];
    for (t, pick) in h.picks.iter().enumerate() {
        let (name, op) = op(&c, &log, t, pick);
        if log.store(&c, t, &op) {
            seen.add(name, String::new);
            required(&c, &log, t, name, &op, &ops, seen);
        }
        ops.push(op);
    }
    let len = ops.len();
    seen.add("histories", String::new);

    // A read as of an earlier Recorded time never changes.
    let mut growing = new_log(mode);
    for (t, op) in ops.iter().enumerate() {
        growing.store(&c, t, op);
        assert_eq!(
            both(&c, &growing, &none, t + 1),
            both(&c, &log, &none, t + 1),
            "past read at {t} changed: {ops:?}"
        );
    }

    // Retracting an Episode reads as erasing it, at every later write too.
    for e in 0..EPISODES {
        for r in 0..=len {
            let (mut retracted, mut erased) = (new_log(mode), new_log(mode));
            let mut t = 0;
            for (i, op) in ops.iter().map(Some).chain([None]).enumerate() {
                if i == r {
                    retracted.store(&c, t, &Op::RetractEpisode(e));
                    erased.store(&c, t, &Op::EraseEpisode(e));
                    t += 1;
                }
                let Some(op) = op else { break };
                if i >= r && episode_of(op) == e {
                    continue;
                }
                let a = retracted.store(&c, t, op);
                assert_eq!(a, erased.store(&c, t, op), "accepted: {e} at {r}: {ops:?}");
                t += 1;
                assert_eq!(
                    both(&c, &retracted, &none, t),
                    both(&c, &erased, &none, t),
                    "retract is not erase: {e} at {r}: {ops:?}"
                );
            }
        }

        // Erasing against a history the Episode was never part of.
        let mut never = new_log(mode);
        for (t, op) in ops.iter().enumerate() {
            // An Episode that says nothing keeps its transaction, so that
            // Recorded times stay aligned.
            if episode_of(op) != e {
                never.store(&c, t, op);
            }
        }
        let gone = none.erase_episode(e);
        if values(&c, &never, &none, len) != values(&c, &log, &gone, len) {
            seen.add("erased differs from never existed (values)", || {
                format!("erase {e}: {:?} {ops:?}", c.episodes)
            });
        }
        if both(&c, &never, &none, len) != both(&c, &log, &gone, len) {
            seen.add("erased differs from never existed (Versions)", String::new);
        }
        seen.add("Episodes erased", String::new);

        // No date stated only by the erased Episode remains.
        let belief = log.belief(&c, &gone, len);
        for h in &belief.held {
            for at in [h.stated.from, h.stated.to].into_iter().flatten() {
                let by = log.rows[h.row].episode;
                assert!(
                    by != e
                        || matches!(log.rows[h.row].body, gnomon_model::said::Body::Link { .. }),
                    "residue of {e}: {at:?} {ops:?}"
                );
            }
        }
    }
    ops
}

/// Whether an accepted write that states the required property leaves a day
/// without it that had it, or had nothing, before.
fn required(c: &Case, log: &Log, t: usize, name: &str, op: &Op, ops: &[Op], seen: &mut Seen) {
    let s = match op {
        Op::Write(ws) => &ws[0],
        Op::WriteUntil { statement, .. } | Op::Correct { statement, .. } => statement,
        Op::Repeat { place, .. } => {
            let here = log.belief(c, &Erased::default(), t).held;
            let _ = (place, here);
            return repeat_required(c, log, t, op, ops, seen);
        }
        _ => return,
    };
    if !s
        .values
        .iter()
        .any(|&(p, v)| p == Property::Name && v.is_some())
    {
        return;
    }
    count_required(c, log, t, name, s.place, ops, op, seen);
}

/// A repeat states what the Version holds; it counts if that has the required
/// property.
fn repeat_required(c: &Case, log: &Log, t: usize, op: &Op, ops: &[Op], seen: &mut Seen) {
    let &Op::Repeat { place, day, .. } = op else {
        return;
    };
    if log.belief(c, &Erased::default(), t).values(c, place, day)[0].is_none() {
        return;
    }
    count_required(c, log, t, "repeat", place, ops, op, seen);
}

#[allow(clippy::too_many_arguments)]
fn count_required(
    c: &Case,
    log: &Log,
    t: usize,
    name: &str,
    place: usize,
    ops: &[Op],
    op: &Op,
    seen: &mut Seen,
) {
    seen.add("required: writes that state it", String::new);
    let before = lacking(c, log, t, place);
    let after = lacking(c, log, t + 1, place);
    if after.iter().any(|d| !before.contains(d)) {
        seen.add("required: refused", String::new);
        seen.add(&format!("required: refused, {name}"), || {
            format!("{:?}\n  {ops:?}\n  then {op:?}", c.episodes)
        });
    }
}

/// How often the reads under another mode differ from #706, on the same
/// transactions.
fn compare(c: &Case, ops: &[Op], seen: &mut Seen) {
    let run = |mode: usize| {
        let mut log = new_log(mode);
        let accepted: Vec<bool> = ops
            .iter()
            .enumerate()
            .map(|(t, op)| log.store(c, t, op))
            .collect();
        let reads = values(c, &log, &Erased::default(), ops.len());
        (accepted, reads)
    };
    let new = run(1);
    for mode in [0, 2, 3, 4] {
        let other = run(mode);
        if other.1 != new.1 {
            seen.add(&format!("reads differ from: {}", MODES[mode]), || {
                format!("{:?}\n  {ops:?}", c.episodes)
            });
        }
    }
}

fn run_all(nodes: bool) {
    const THREADS: u32 = 16;
    let cases: u32 = std::env::var("GNOMON_MODEL_CASES").map_or(1_600, |v| v.parse().unwrap());
    for mode in 0..MODES.len() {
        let parts: Vec<_> = (0..THREADS)
            .map(|n| {
                std::thread::spawn(move || {
                    let mut seen = Seen::default();
                    let mut seed = [0u8; 32];
                    seed[0] = n as u8;
                    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &seed);
                    let mut runner = TestRunner::new_with_rng(Default::default(), rng);
                    let strategy = history();
                    for _ in 0..cases / THREADS {
                        let h = strategy.new_tree(&mut runner).unwrap().current();
                        let c = if nodes {
                            node_world(h.episodes.clone())
                        } else {
                            world(Rule::Ranked, h.episodes.clone())
                        };
                        let ops = check(&h, &c, mode, &mut seen);
                        if mode == 1 {
                            compare(&c, &ops, &mut seen);
                        }
                    }
                    seen
                })
            })
            .collect();
        let mut total = Seen::default();
        for part in parts {
            let seen = part.join().unwrap();
            for (name, n) in seen.counts {
                *total.counts.entry(name).or_default() += n;
            }
            for (name, text) in seen.smallest {
                let best = total.smallest.entry(name).or_insert_with(|| text.clone());
                if text.len() < best.len() {
                    *best = text;
                }
            }
        }
        println!(
            "\n=== {} ({}) ===",
            MODES[mode],
            if nodes { "Nodes" } else { "Edges" }
        );
        for (name, n) in &total.counts {
            println!("{n:>9}  {name}");
        }
        for (name, text) in &total.smallest {
            println!("\n{name}:\n{text}");
        }
    }
}

#[test]
fn random_histories_over_two_edges() {
    run_all(false);
}

#[test]
fn random_histories_over_two_nodes() {
    run_all(true);
}
