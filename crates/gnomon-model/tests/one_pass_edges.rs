//! PROTOTYPE. What the reference model does not cover: two Edges that take
//! bounds from each other, Corrections, and the precision of a bound.
//!
//! The random histories are held to two statements of ADR-0058 that do not
//! come from the one pass: while every Episode stands, reads are those of a
//! Store that copied each instant, and a bound taken from another Episode
//! holds while any of the suppliers that ADR would record stands.

#![allow(clippy::unwrap_used)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::one_pass::{At, Body, Log, Op, Precision, Span, Statement, Version, empty};
use gnomon_model::*;
use proptest::prelude::*;
use proptest::test_runner::{TestCaseError, TestRunner};

mod generator;
use generator::config;

/// The two Edges.
const A: usize = 2;
const B: usize = 3;

const NAMES: [(Property, Value); 2] = [
    (Property::Name, Some("works at")),
    (Property::Name, Some("advises")),
];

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
    log.versions(c, &log.state(c, er, k), place)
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
        proptest::collection::vec((1..5i64, 0..3i64), EPISODES),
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
    let statement = |values| Statement {
        place,
        episode,
        span,
        values,
    };
    let write = ("write", Op::Write(vec![statement(vec![value])]));
    let here = a_held_day(c, log, t, place, p.aim.0);
    let there = a_held_day(c, log, t, other, p.aim.1);
    let at = span.from.or(span.to).unwrap_or(At::new(9, Precision::Day));
    let side = if p.side { Side::From } else { Side::To };
    match (p.kind, here, there) {
        (0..=3, _, Some(day)) => (
            "write that ends at the other Edge's start",
            Op::WriteUntil {
                statement: statement(vec![value]),
                other,
                day,
            },
        ),
        (4..=6, Some(day), _) => {
            let values = if p.side {
                vec![(Property::Holds, None)]
            } else {
                vec![value]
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
        (10, Some(day), Some(other_day)) => (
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

/// The names of the accepted operations, every operation, the log, and the log
/// of a Store that copies each instant.
type Played = (Vec<&'static str>, Vec<Op>, Log, Log);

/// Runs a history, and as a Store that copies each instant would.
fn play(c: &Case, h: &History) -> Result<Played, TestCaseError> {
    let (mut log, mut copy) = (empty(c, false), empty(c, true));
    let (mut names, mut ops) = (vec![], vec![]);
    for (t, pick) in h.picks.iter().enumerate() {
        let (name, op) = op(c, &log, t, pick);
        let ok = log.store(c, t, &op);
        let copied = copy.store(c, t, &op);
        if !names.contains(&"Episode Retraction") {
            prop_assert_eq!(ok, copied, "{} is accepted as a copy is", name);
        }
        if ok {
            names.push(name);
        }
        ops.push(op);
    }
    Ok((names, ops, log, copy))
}

/// The Episode an operation cites.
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

fn subsets() -> impl Iterator<Item = Erased> {
    (0..1usize << EPISODES).map(|set| Erased {
        episodes: (0..EPISODES).filter(|e| set & (1 << e) != 0).collect(),
        ..Erased::default()
    })
}

fn check(h: &History, seen: &mut BTreeMap<&'static str, u32>) -> Result<(), TestCaseError> {
    let c = world(h.rule, h.episodes.clone());
    let (names, ops, log, copy) = play(&c, h)?;
    let len = h.picks.len();
    let mut see: BTreeSet<&'static str> = names.iter().copied().collect();
    let none = Erased::default();

    // While every Episode stands, the reads are a copy's, to the precision.
    if !names.contains(&"Episode Retraction") {
        for k in 1..=len {
            for place in [A, B] {
                let ours = versions(&c, &log, &none, k, place);
                let theirs = versions(&c, &copy, &none, k, place);
                prop_assert_eq!(ours, theirs, "k={}", k);
            }
        }
    }

    // A read as of an earlier Recorded time never changes, whatever is stored
    // or retracted later. Only an Erasure changes one.
    let mut growing = empty(&c, false);
    let mut then = vec![];
    for (t, op) in ops.iter().enumerate() {
        growing.store(&c, t, op);
        then.push([A, B].map(|place| versions(&c, &growing, &none, t + 1, place)));
    }
    for (t, then) in then.into_iter().enumerate() {
        let now = [A, B].map(|place| versions(&c, &log, &none, t + 1, place));
        prop_assert_eq!(then, now, "as of {}", t);
    }

    for er in subsets() {
        let standing = log.standing(&c, &er, len);
        let state = log.state(&c, &er, len);
        for (i, row) in log.rows.iter().enumerate().filter(|&(i, _)| standing[i]) {
            if matches!(row.body, Body::Claim { .. }) {
                prop_assert!(state.0[i].is_some(), "row {i} has no Valid time, {er:?}");
            }
            for bound in row.bounds() {
                let Some(taken) = &bound.taken else { continue };
                see.insert("a bound is taken");
                if taken.places.len() > 1 {
                    see.insert("a taken bound may come from both Edges");
                }
                if bound.own.is_some() {
                    see.insert("a taken bound covers a wider one of its own");
                }
                let holds = log.holds(&standing, len, taken).is_some();
                let supplied = taken
                    .suppliers
                    .iter()
                    .any(|&e| log.episode_stands(&c, &er, len, e));
                prop_assert!(!taken.suppliers.is_empty(), "row {i} took from nobody");
                prop_assert!(
                    holds || !supplied,
                    "row {i} lost its bound, {er:?}: {taken:?}"
                );
                if !holds {
                    see.insert("a taken bound no longer holds");
                }
                if holds && !supplied {
                    let states = |later: bool| {
                        log.rows.iter().zip(&standing).any(|(r, &s)| {
                            s && taken.places.contains(&r.place)
                                && (r.tx > row.tx) == later
                                && r.bounds()
                                    .any(|b| b.own.is_some_and(|o| o.day == taken.at.day))
                        })
                    };
                    see.insert(if states(true) {
                        "held by a later statement of the instant alone"
                    } else {
                        "held by an earlier statement that was no supplier"
                    });
                }
            }
        }

        // Every bound shown is one a standing Episode states of that Edge or
        // of one it took a bound from, in that precision or a finer one.
        for place in [A, B] {
            let mut places = BTreeSet::from([place]);
            for (row, _) in log
                .rows
                .iter()
                .zip(&standing)
                .filter(|(r, s)| **s && r.place == place)
            {
                for taken in row.bounds().filter_map(|b| b.taken.as_ref()) {
                    places.extend(&taken.places);
                }
            }
            for v in log.versions(&c, &state, place) {
                for at in [v.span.from, v.span.to].into_iter().flatten() {
                    let stated = log.stated(&standing, &places, at.day);
                    prop_assert!(
                        stated.is_some_and(|p| p >= at.precision),
                        "{at:?} of place {place} is residue, {er:?}"
                    );
                }
            }
        }
    }

    // Retracting an Episode anywhere in the history leaves what erasing it
    // there does, at every later write too (ADR-0007), and erasing Episodes
    // one by one, in either order, leaves what erasing them at once does.
    for e in 0..EPISODES {
        for r in 0..=len {
            let (mut retracted, mut erased) = (empty(&c, false), empty(&c, false));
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
                prop_assert_eq!(
                    a,
                    erased.store(&c, t, op),
                    "episode {} at {}: {:?}",
                    e,
                    r,
                    op
                );
                t += 1;
                if i < r {
                    continue;
                }
                see.insert("a write follows an Erasure or a Retract Episode");
                for place in [A, B] {
                    prop_assert_eq!(
                        versions(&c, &retracted, &none, t, place),
                        versions(&c, &erased, &none, t, place),
                        "episode {} at {}, after {:?}",
                        e,
                        r,
                        op
                    );
                }
            }
        }
        for f in 0..EPISODES {
            let mut one_by_one = log.clone();
            one_by_one.store(&c, len, &Op::EraseEpisode(e));
            one_by_one.store(&c, len, &Op::EraseEpisode(f));
            let both = none.erase_episode(e).erase_episode(f);
            for k in 1..=len {
                for place in [A, B] {
                    prop_assert_eq!(
                        versions(&c, &one_by_one, &none, k, place),
                        versions(&c, &log, &both, k, place),
                        "{} then {}, k={}",
                        e,
                        f,
                        k
                    );
                }
            }
        }
    }
    for name in see {
        *seen.entry(name).or_default() += 1;
    }
    *seen.entry("histories").or_default() += 1;
    Ok(())
}

/// The random histories, over threads. Each shape they are there for must turn
/// up, so that nothing holds for want of a case.
#[test]
fn random_histories_over_two_edges() {
    const THREADS: u32 = 8;
    let cases = std::env::var("GNOMON_MODEL_CASES").map_or(16_000, |v| v.parse().unwrap());
    let parts: Vec<_> = (0..THREADS)
        .map(|_| {
            std::thread::spawn(move || {
                let seen = RefCell::new(BTreeMap::new());
                let result = TestRunner::new(config(cases / THREADS))
                    .run(&history(), |h| check(&h, &mut seen.borrow_mut()));
                (result.map_err(|e| e.to_string()), seen.into_inner())
            })
        })
        .collect();
    let mut total: BTreeMap<&str, u32> = BTreeMap::new();
    let mut failed = vec![];
    for part in parts {
        let (result, seen) = part.join().unwrap();
        failed.extend(result.err());
        for (name, n) in seen {
            *total.entry(name).or_default() += n;
        }
    }
    failed.sort_by_key(String::len);
    assert!(
        failed.is_empty(),
        "{} threads failed\n{}",
        failed.len(),
        failed[0]
    );
    for (name, n) in &total {
        println!("{n:>8}  {name}");
    }
    for name in [
        "write that ends at the other Edge's start",
        "Correction",
        "repeat",
        "end stated at the other Edge's start",
        "a taken bound may come from both Edges",
        "a taken bound covers a wider one of its own",
        "a taken bound no longer holds",
    ] {
        assert!(
            total.get(name).is_some_and(|&n| n * 200 > cases),
            "{name} is rare"
        );
    }
}

// ---------------------------------------------------------------------------
// Cases by hand, with what the Store's tests pin.

fn day(d: Day) -> Option<At> {
    Some(At::new(d, Precision::Day))
}

fn week(d: Day) -> Option<At> {
    Some(At::new(d, Precision::Week))
}

fn month(d: Day) -> Option<At> {
    Some(At::new(d, Precision::Month))
}

fn says(place: usize, episode: usize, from: Option<At>, to: Option<At>) -> Statement {
    Statement {
        place,
        episode,
        span: Span { from, to },
        values: vec![NAMES[0]],
    }
}

fn write(place: usize, episode: usize, from: Option<At>, to: Option<At>) -> Op {
    Op::Write(vec![says(place, episode, from, to)])
}

fn repeat(place: usize, episode: usize, day: Day) -> Op {
    Op::Repeat {
        place,
        episode,
        day,
        span: Span::default(),
    }
}

fn state(place: usize, episode: usize, day: Day, side: Side, at: Option<At>) -> Op {
    Op::StateBound {
        place,
        episode,
        day,
        side,
        at: at.unwrap(),
    }
}

/// Six Episodes of equal Authority, each dated later than the one before.
fn plain() -> Case {
    let episode = |reference| Episode {
        scope: 0,
        reference,
        authority: 0,
    };
    world(Rule::Ranked, (0..6).map(episode).collect())
}

fn stored(c: &Case, ops: &[Op]) -> Log {
    let mut log = empty(c, false);
    for (t, op) in ops.iter().enumerate() {
        assert!(log.store(c, t, op), "{t}: {op:?}");
    }
    log
}

/// The Valid times a place holds once `erased` are gone.
fn spans(ops: &[Op], place: usize, erased: &[usize]) -> Vec<(Option<At>, Option<At>)> {
    let c = plain();
    let er = Erased {
        episodes: erased.to_vec(),
        ..Erased::default()
    };
    versions(&c, &stored(&c, ops), &er, ops.len(), place)
        .into_iter()
        .map(|v| (v.span.from, v.span.to))
        .collect()
}

/// Edge A from day 24, as Episode 1 states, and the older Edge B from 16, as
/// Episode 2 states, which ends where A starts.
fn an_older_edge(stated_end: Option<At>) -> Vec<Op> {
    vec![
        write(A, 1, day(24), None),
        Op::WriteUntil {
            statement: says(B, 2, day(16), stated_end),
            other: A,
            day: 25,
        },
    ]
}

#[test]
fn an_older_edge_ends_at_the_start_of_another_while_an_episode_states_it() {
    let ops = an_older_edge(None);
    assert_eq!(spans(&ops, B, &[]), [(day(16), day(24))]);
    assert_eq!(spans(&ops, B, &[1]), [(day(16), None)]);
    assert_eq!(spans(&ops, B, &[2]), []);
}

#[test]
fn a_repeat_of_the_older_edge_keeps_both_bounds_while_they_are_stated() {
    let mut ops = an_older_edge(None);
    ops.push(repeat(B, 3, 20));
    assert_eq!(spans(&ops, B, &[]), [(day(16), day(24))]);
    assert_eq!(spans(&ops, B, &[2]), [(None, day(24))]);
    assert_eq!(spans(&ops, B, &[1]), [(day(16), None)]);
    assert_eq!(spans(&ops, B, &[1, 2]), [(None, None)]);
}

/// The Store differs: it does not count Episode 3 (ADR-0058).
#[test]
fn a_later_episode_that_states_the_start_keeps_the_older_edges_end() {
    let mut ops = an_older_edge(None);
    ops.push(write(A, 3, day(24), None));
    assert_eq!(spans(&ops, B, &[1]), [(day(16), day(24))]);
    assert_eq!(spans(&ops, B, &[1, 3]), [(day(16), None)]);
}

/// The Store differs: it keeps the end, a gap ADR-0058 records.
#[test]
fn a_repeated_older_edge_loses_the_end_with_the_episode_that_stated_it() {
    let ops = [
        write(A, 1, day(24), None),
        write(B, 2, day(16), None),
        repeat(B, 3, 20),
        Op::EndAtStart {
            place: B,
            episode: 3,
            day: 20,
            other: A,
            other_day: 25,
        },
    ];
    assert_eq!(spans(&ops, B, &[]), [(day(16), day(24))]);
    assert_eq!(spans(&ops, B, &[1]), [(day(16), None)]);
    assert_eq!(spans(&ops, B, &[3]), [(day(16), None)]);
}

/// ADR-0058 leaves this open, and the Store loses the later end.
#[test]
fn an_older_edge_falls_back_to_the_later_end_its_episode_stated() {
    let ops = an_older_edge(day(27));
    assert_eq!(spans(&ops, B, &[]), [(day(16), day(24))]);
    assert_eq!(spans(&ops, B, &[1]), [(day(16), day(27))]);
}

/// A Correction that says the Edge never held, stated for 2 to 28.
fn correction(from: Option<At>, to: Option<At>) -> Vec<Op> {
    let mut statement = says(A, 3, from, to);
    statement.values = vec![(Property::Holds, None)];
    vec![
        write(A, 1, day(8), day(12)),
        write(A, 2, day(20), day(24)),
        Op::Correct { statement, day: 9 },
    ]
}

/// `a_wider_bound_the_correcting_episode_states_is_left_once_the_suppliers_are_gone`
/// and `erasing_the_supplier_leaves_a_borrowing_correction_without_its_bounds`.
#[test]
fn a_clipped_correction_covers_what_its_episode_stated_once_nobody_states_the_bounds() {
    let wide = correction(day(2), day(22));
    assert_eq!(spans(&wide, A, &[]), [(day(20), day(24))]);
    assert_eq!(spans(&wide, A, &[1]), [(day(22), day(24))]);
    let open = correction(None, None);
    assert_eq!(spans(&open, A, &[]), [(day(20), day(24))]);
    assert_eq!(spans(&open, A, &[1]), []);
    assert_eq!(
        spans(&open, A, &[3]),
        [(day(8), day(12)), (day(20), day(24))]
    );
}

/// `a_bound_the_correcting_episode_states_is_its_own`.
#[test]
fn a_narrower_correction_keeps_its_own_bounds() {
    let ops = correction(day(9), day(11));
    let around = [(day(8), day(9)), (day(11), day(12)), (day(20), day(24))];
    assert_eq!(spans(&ops, A, &[]), around);
    assert_eq!(spans(&ops, A, &[1]), [(day(20), day(24))]);
}

/// `an_end_of_validity_gives_the_ended_version_an_end_at_its_precision` and
/// `the_end_an_end_of_validity_gave_can_be_refined_within_its_period`.
#[test]
fn an_ending_gives_its_precision_and_can_be_refined() {
    let mut ops = vec![
        write(A, 1, day(3), None),
        Op::End {
            place: A,
            episode: 2,
            at: At::new(10, Precision::Month),
        },
    ];
    assert_eq!(spans(&ops, A, &[]), [(day(3), month(8))]);
    ops.push(state(A, 3, 5, Side::To, day(11)));
    assert_eq!(spans(&ops, A, &[]), [(day(3), day(11))]);
    assert_eq!(spans(&ops, A, &[3]), [(day(3), month(8))]);
    assert_eq!(spans(&ops, A, &[2]), [(day(3), None)]);
}

/// `refining_an_end_where_two_contributions_meet_moves_the_end_and_the_neighbours_start`
/// and `a_value_written_inside_a_version_cuts_both_neighbours_at_its_own_precisions`.
#[test]
fn two_contributions_that_meet_keep_their_precisions_and_move_together() {
    let mut second = says(A, 2, month(8), None);
    second.values = vec![NAMES[1]];
    let mut ops = vec![write(A, 1, day(1), day(8)), Op::Write(vec![second.clone()])];
    assert_eq!(spans(&ops, A, &[]), [(day(1), day(8)), (month(8), None)]);
    ops.push(state(A, 3, 5, Side::To, day(10)));
    assert_eq!(spans(&ops, A, &[]), [(day(1), day(10)), (day(10), None)]);

    second.span.to = week(16);
    let ops = [write(A, 1, day(1), None), Op::Write(vec![second])];
    let cut = [(day(1), month(8)), (month(8), week(16)), (week(16), None)];
    assert_eq!(spans(&ops, A, &[]), cut);
}

/// `restating_the_same_bound_is_unchanged`, and a statement of the same
/// instant in a finer precision refines it.
#[test]
fn a_statement_of_the_same_instant_can_refine_its_precision() {
    let mut ops = vec![
        write(A, 1, month(8), None),
        state(A, 2, 9, Side::From, month(8)),
    ];
    assert_eq!(spans(&ops, A, &[]), [(month(8), None)]);
    ops.push(state(A, 3, 9, Side::From, day(8)));
    assert_eq!(spans(&ops, A, &[]), [(day(8), None)]);
}

/// `a_later_supplier_of_a_lower_authority_and_a_finer_precision_changes_no_read`
/// and `a_later_supplier_of_a_coarser_precision_gives_it_once_alone`.
#[test]
fn a_later_statement_changes_no_taken_bound_while_the_first_stands() {
    let older = |start: Option<At>| {
        vec![
            write(A, 1, start, None),
            Op::WriteUntil {
                statement: says(B, 2, day(1), None),
                other: A,
                day: 20,
            },
        ]
    };
    let mut finer = older(week(16));
    finer.push(write(A, 3, day(16), None));
    assert_eq!(spans(&finer, B, &[]), [(day(1), week(16))]);
    assert_eq!(spans(&finer, B, &[1]), [(day(1), week(16))]);
    let mut coarser = older(week(16));
    coarser.push(write(A, 3, month(16), None));
    assert_eq!(spans(&coarser, B, &[]), [(day(1), week(16))]);
    assert_eq!(spans(&coarser, B, &[1]), [(day(1), month(16))]);
}

/// The Store differs: it borrows the finest precision of either side, here
/// the day (`a_repeat_shows_the_finest_precision_of_either_side_of_the_instant`).
/// ADR-0058 leaves open whether it should. Taking the precision the Version
/// shows keeps every read that of a copy.
#[test]
fn a_repeat_takes_the_precision_the_version_shows() {
    let mut second = says(A, 2, month(8), None);
    second.values = vec![NAMES[1]];
    let ops = [
        write(A, 1, day(1), day(8)),
        Op::Write(vec![second]),
        repeat(A, 3, 9),
    ];
    assert_eq!(spans(&ops, A, &[]), [(day(1), day(8)), (month(8), None)]);
    assert_eq!(spans(&ops, A, &[2]), [(day(1), day(8)), (month(8), None)]);
}

/// A taken bound that lapsed stays so, whether its Episode was retracted or
/// erased, and a later write to A changes nothing of B.
#[test]
fn a_bound_that_lapsed_does_not_come_back() {
    for undo in [Op::RetractEpisode(1), Op::EraseEpisode(1)] {
        let mut ops = an_older_edge(None);
        ops.push(undo);
        ops.push(write(A, 3, day(24), None));
        assert_eq!(spans(&ops, B, &[]), [(day(16), None)]);
    }
}

/// Two Episodes state the start of A and are retracted one after the other. As
/// of the time between, the end of B still holds.
#[test]
fn a_bound_lapses_with_the_last_episode_that_stated_it() {
    let mut ops = an_older_edge(None);
    ops.push(write(A, 3, day(24), None));
    ops.push(Op::RetractEpisode(1));
    ops.push(Op::RetractEpisode(3));
    let c = plain();
    let log = stored(&c, &ops);
    let end = |k| versions(&c, &log, &Erased::default(), k, B)[0].span.to;
    assert_eq!([end(3), end(4), end(5)], [day(24), day(24), None]);
}

/// B states the instant again after the end A took from it lapsed. A repeat of
/// A takes that end from A alone, so B does not hold it later.
#[test]
fn a_lapsed_bound_passes_no_places_on() {
    for undo in [Op::RetractEpisode(1), Op::EraseEpisode(1)] {
        let ops = [
            write(B, 1, day(8), None),
            Op::WriteUntil {
                statement: says(A, 2, None, None),
                other: B,
                day: 9,
            },
            undo,
            Op::End {
                place: A,
                episode: 2,
                at: At::new(8, Precision::Day),
            },
            write(B, 3, day(8), None),
            repeat(A, 4, 5),
        ];
        assert_eq!(spans(&ops, A, &[]), [(None, day(8))]);
        assert_eq!(spans(&ops, A, &[2]), [(None, None)]);
    }
}
