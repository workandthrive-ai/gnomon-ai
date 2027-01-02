//! Belief about an Edge, as the reference model of the new Store core computes
//! it (ADR-0066): when it holds, what its properties read, and where a
//! Replacement ends it. Each expected reading is an example of
//! `src/statement/RULES.md`, or is worked out by hand from that text. Dates are
//! in 2024.

#![cfg(feature = "model")]

mod support;

use gnomon_model::statement::Side::From;
use gnomon_model::statement::{Body, EdgeId, Period, Property};
use support::*;

#[test]
fn an_edge_reads_no_property_where_it_does_not_hold() {
    let held = (Some(month(3)), Some(day(6, 1)));
    let edge = || holds(OLDER).from(month(3)).until(day(6, 1));
    let a = || say("a").on(OLDER);
    edge_reads(&[edge(), a()], OLDER, &[held], &[run("a", held.0, held.1)]);
    // Its own start, inside the time the Edge holds.
    edge_reads(
        &[a().from(day(4, 1)), edge()],
        OLDER,
        &[held],
        &[run("a", Some(day(4, 1)), held.1)],
    );
    // It was never said to hold, or that was never true.
    edge_reads(&[a()], OLDER, &[], &[]);
    edge_reads(&[edge(), a(), retract([0]).on(OLDER)], OLDER, &[], &[]);
    // What is said of another Edge does nothing.
    edge_reads(&[holds(NEWER), a()], OLDER, &[], &[]);
}

#[test]
fn a_property_of_an_edge_reads_in_each_stretch_that_the_edge_holds() {
    let said = [
        holds(OLDER).from(month(1)).until(month(3)),
        say("a").on(OLDER),
        holds(OLDER).from(day(6, 1)),
    ];
    let held = [(Some(month(1)), Some(month(3))), (Some(day(6, 1)), None)];
    let a = held.map(|(from, to)| run("a", from, to));
    edge_reads(&said, OLDER, &held, &a);
}

#[test]
fn a_date_where_an_edge_and_its_property_both_begin_is_the_finest() {
    let said = [
        holds(OLDER).from(month(3)).until(month(6)),
        say("a").on(OLDER).from(day(3, 1)).until(day(6, 1)),
        say("b").on(OLDER).of("q").authority(-1),
    ];
    let held = (Some(month(3)), Some(month(6)));
    let a = run("a", Some(day(3, 1)), Some(day(6, 1)));
    let history = history(&said);
    let belief = gnomon_model::statement_model::belief(&history, OLDER, None);
    assert_eq!(belief.properties[&named("p")], [a]);
    assert_eq!(belief.properties[&named("q")], [run("b", held.0, held.1)]);
    assert_eq!(
        belief.properties[&Property::Holds],
        [run("true", held.0, held.1)]
    );
}

#[test]
fn a_finer_date_of_the_edge_is_that_of_a_property_that_begins_there_too() {
    let (from, to) = (day(3, 1), day(6, 1));
    edge_reads(
        &[
            holds(OLDER).from(from).until(to),
            say("a").on(OLDER).from(month(3)).until(month(6)),
        ],
        OLDER,
        &[(Some(from), Some(to))],
        &[run("a", Some(from), Some(to))],
    );
}

#[test]
fn an_edge_that_ended_reads_nothing_after_it() {
    let said = [
        holds(OLDER).from(day(1, 10)),
        say("a").on(OLDER).from(day(2, 1)),
        ended(month(3)).on(OLDER).of_holds(),
    ];
    edge_reads(
        &said,
        OLDER,
        &[(Some(day(1, 10)), Some(month(3)))],
        &[run("a", Some(day(2, 1)), Some(month(3)))],
    );
}

#[test]
fn the_dates_of_an_edge_follow_its_corrections_and_bound_statements() {
    let said = [holds(OLDER).from(day(1, 10)), say("a").on(OLDER)];
    let [edge, a] = said.clone();
    edge_reads(
        &[edge, a, moved([(0, From)], day(2, 1)).on(OLDER)],
        OLDER,
        &[(Some(day(2, 1)), None)],
        &[run("a", Some(day(2, 1)), None)],
    );
    // The Correction says nothing of when it held before March, and then it is
    // itself retracted, so the Edge ends where its rejection begins.
    let [edge, a] = said;
    let corrected = correct([0], "true").on(OLDER).of_holds().from(month(3));
    edge_reads(
        &[edge, a, corrected, retract([2]).on(OLDER)],
        OLDER,
        &[(Some(day(1, 10)), Some(month(3)))],
        &[run("a", Some(day(1, 10)), Some(month(3)))],
    );
}

#[test]
fn a_repeat_of_a_property_looks_at_when_the_edge_was_held_before_it() {
    // At the anchor of the repeat the Edge did not hold yet, so its value was
    // not read, and it has no dates. The Edge was later said to hold earlier.
    edge_reads(
        &[
            holds(OLDER).from(month(3)),
            say("a").on(OLDER).from(day(1, 10)),
            say("a").on(OLDER).reference(midnight(2, 1)),
            holds(OLDER).from(day(1, 1)),
        ],
        OLDER,
        &[(Some(day(1, 1)), None)],
        &[run("a", Some(day(1, 1)), None)],
    );
    // It held at the anchor of this one, which takes the start of the Edge. `b`
    // is between the two in rank, and shows where the repeat starts.
    edge_reads(
        &[
            holds(OLDER).from(day(1, 10)),
            say("a").on(OLDER).reference(midnight(2, 1)),
            say("a").on(OLDER).reference(midnight(4, 1)),
            say("b").on(OLDER).reference(midnight(3, 1)),
            holds(OLDER).from(day(1, 1)),
        ],
        OLDER,
        &[(Some(day(1, 1)), None)],
        &[
            run("b", Some(day(1, 1)), Some(day(1, 10))),
            run("a", Some(day(1, 10)), None),
        ],
    );
}

#[test]
fn a_repeat_of_a_property_looks_past_an_end_of_the_edge_of_lower_authority() {
    // `b` ranks between the two, and shows where the repeat is.
    let said = |authority| {
        [
            holds(OLDER).from(day(1, 10)).authority(-1),
            ended(day(3, 1)).on(OLDER).of_holds().authority(authority),
            say("a").on(OLDER).reference(midnight(5, 1)).authority(-2),
            say("a").on(OLDER).reference(midnight(5, 1)),
            say("b").on(OLDER).authority(-1),
            holds(OLDER).from(day(1, 1)).authority(1),
        ]
    };
    let held = [(Some(day(1, 1)), None)];
    let taken = [
        run("b", Some(day(1, 1)), Some(day(1, 10))),
        run("a", Some(day(1, 10)), None),
    ];
    edge_reads(&said(-1), OLDER, &held, &taken);
    edge_reads(&said(0), OLDER, &held, &[run("a", Some(day(1, 1)), None)]);
}

#[test]
fn a_repeat_of_a_property_keeps_its_dates_when_the_edge_is_retracted_after_it() {
    // The repeat was there from 1 February. Were it open, `a` would read from 1
    // January, as the Edge now holds.
    edge_reads(
        &[
            holds(OLDER).from(day(1, 10)),
            say("a").on(OLDER).from(day(2, 1)),
            say("a").on(OLDER).reference(midnight(5, 1)),
            retract([0]).on(OLDER),
            holds(OLDER).from(day(1, 1)),
        ],
        OLDER,
        &[(Some(day(1, 1)), None)],
        &[run("a", Some(day(2, 1)), None)],
    );
}

#[test]
fn a_repeat_of_a_property_looks_at_an_end_of_the_edge_as_it_was_then() {
    // The End lasted until April when `a` was repeated, and the Edge held again
    // from May. In belief both are rejected and the End has no end, so the Edge
    // would not have held at the anchor.
    edge_reads(
        &[
            holds(OLDER).from(day(1, 10)).until(day(4, 1)),
            holds(OLDER).from(day(5, 1)),
            ended(day(3, 1)).on(OLDER).of_holds(),
            say("a").on(OLDER).from(day(2, 1)),
            say("a").on(OLDER).reference(midnight(6, 1)),
            retract([0, 1]).on(OLDER),
            holds(OLDER).from(day(1, 1)),
        ],
        OLDER,
        &[(Some(day(1, 1)), None)],
        &[run("a", Some(day(2, 1)), None)],
    );
}

#[test]
fn an_end_of_a_property_lasts_no_longer_than_the_edge_held() {
    edge_reads(
        &[
            holds(OLDER).from(day(1, 10)).until(day(6, 1)),
            say("a").on(OLDER),
            ended(day(3, 1)).on(OLDER),
            holds(OLDER).from(day(6, 1)),
        ],
        OLDER,
        &[(Some(day(1, 10)), None)],
        &[
            run("a", Some(day(1, 10)), Some(day(3, 1))),
            run("a", Some(day(6, 1)), None),
        ],
    );
}

/// That one Edge holds from 2 January, the other from 14 March, and that it
/// replaced the first.
fn one_then_another() -> [Said; 3] {
    [
        holds(OLDER).from(day(1, 2)),
        holds(NEWER).from(day(3, 14)),
        replaced(),
    ]
}

/// Asserts when [`OLDER`] holds.
#[track_caller]
fn older_holds(said: &[Said], runs: &[Dates]) {
    edge_reads(said, OLDER, runs, &[]);
}

/// From a day on, or from one day until another.
fn since(from: Period) -> Dates {
    (Some(from), None)
}
fn between(from: Period, to: Period) -> Dates {
    (Some(from), Some(to))
}

fn and<const N: usize>(said: [Said; N], more: &[Said]) -> Vec<Said> {
    said.into_iter().chain(more.iter().cloned()).collect()
}

#[test]
fn a_replacement_ends_the_older_edge_where_the_newer_one_starts() {
    let said = and(one_then_another(), &[say("a").on(OLDER)]);
    let (start, end) = (day(1, 2), day(3, 14));
    let a = run("a", Some(start), Some(end));
    edge_reads(&said, OLDER, &[between(start, end)], &[a]);
    edge_reads(&said, NEWER, &[since(end)], &[]);
    // Nothing is said of when the newer one started, or of it at all.
    let [older, _, replacement] = one_then_another();
    let said = [older.clone(), holds(NEWER), replacement.clone()];
    older_holds(&said, &[since(start)]);
    older_holds(&[older, replacement], &[since(start)]);
}

#[test]
fn a_replacement_moves_with_the_start_of_the_newer_edge() {
    let (start, earlier) = (day(1, 2), day(2, 1));
    let until = |more: &[Said], end| {
        older_holds(&and(one_then_another(), more), &[between(start, end)]);
    };
    until(&[holds(NEWER).from(earlier)], earlier);
    until(&[moved([(1, From)], earlier).on(NEWER)], earlier);
    until(&[moved([(1, From)], day(4, 1)).on(NEWER)], day(4, 1));
    // A Correction gives the start it states, though it is cut to 14 March.
    let corrected = |from| correct([1], "true").on(NEWER).of_holds().from(from);
    until(&[corrected(earlier)], earlier);
    until(&[corrected(month(3))], month(3));
    until(&[corrected(day(4, 1))], day(3, 14));
    // A vaguer start of the newer Edge reads as the finer one.
    let [older, _, replacement] = one_then_another();
    let said = [
        older,
        holds(NEWER).from(month(3)),
        replacement,
        holds(NEWER).from(day(3, 20)),
    ];
    older_holds(&said, &[between(start, day(3, 20))]);
}

#[test]
fn a_rejected_start_of_the_newer_edge_ends_nothing() {
    let start = day(1, 2);
    let never = retract([1]).on(NEWER);
    let said = and(one_then_another(), std::slice::from_ref(&never));
    older_holds(&said, &[since(start)]);
    // The next one ends it. A Correction that says nothing still gives one.
    let said = and(
        one_then_another(),
        &[never.clone(), holds(NEWER).from(day(5, 1))],
    );
    older_holds(&said, &[between(start, day(5, 1))]);
    let said = [
        holds(OLDER).from(start),
        holds(NEWER).from(day(3, 14)).until(day(4, 1)),
        replaced(),
        correct([1], "true").on(NEWER).of_holds().from(day(5, 1)),
        never,
    ];
    edge_reads(&said, NEWER, &[], &[]);
    older_holds(&said, &[between(start, day(5, 1))]);
}

#[test]
fn the_end_of_the_newer_edge_is_no_start_of_it() {
    let said = [
        holds(OLDER).from(day(5, 1)),
        holds(NEWER).from(day(2, 1)),
        ended(day(6, 1)).on(NEWER).of_holds(),
        replaced(),
    ];
    older_holds(&said, &[since(day(5, 1))]);
}

#[test]
fn a_start_of_the_newer_edge_is_rejected_up_to_its_own_finer_end() {
    // "Until March" meets the second of the two it names, so it rejects the
    // first up to 15 March, its start on 5 March included.
    let said = |to| {
        [
            holds(OLDER).from(day(2, 15)),
            holds(NEWER).from(day(3, 5)).until(day(3, 15)),
            holds(NEWER).from(day(1, 10)).until(day(2, 1)),
            replaced(),
            correct([1, 2], "true").on(NEWER).of_holds().until(to),
        ]
    };
    older_holds(&said(month(3)), &[since(day(2, 15))]);
    older_holds(&said(month(2)), &[between(day(2, 15), day(3, 5))]);
}

#[test]
fn a_replacement_takes_the_first_start_after_the_older_edge_was_there() {
    let said = |older| {
        [
            older,
            holds(NEWER).from(day(2, 1)),
            holds(NEWER).from(day(6, 1)),
            replaced(),
        ]
    };
    // One before the older Edge, or on the same day, is not where it ended.
    for start in [day(2, 1), day(5, 1)] {
        older_holds(
            &said(holds(OLDER).from(start)),
            &[between(start, day(6, 1))],
        );
    }
    // An Edge with no start was there at the Reference time of its Episode.
    let undated = holds(OLDER).reference(midnight(3, 1));
    older_holds(&said(undated), &[(None, Some(day(6, 1)))]);
}

#[test]
fn the_older_edge_was_there_from_all_that_was_said_to_hold_of_it() {
    // Said after the Replacement, and of lower rank. From 1 February the
    // Replacement hides it, and no longer than the first statement leaves the
    // Edge without a start.
    let early = holds(OLDER).from(day(1, 2)).authority(-1);
    let said = |more: &[Said]| {
        and(
            [
                holds(OLDER).from(day(5, 1)),
                holds(NEWER).from(day(2, 1)),
                holds(NEWER).from(day(6, 1)),
                replaced(),
            ],
            more,
        )
    };
    older_holds(&said(&[]), &[between(day(5, 1), day(6, 1))]);
    older_holds(
        &said(std::slice::from_ref(&early)),
        &[between(day(1, 2), day(2, 1)), since(day(5, 1))],
    );
    // So it is when that statement is rejected.
    older_holds(&said(&[early, retract([4]).on(OLDER)]), &[since(day(5, 1))]);
    // A Correction does not say so.
    let to_january = correct([0], "true").on(OLDER).of_holds().from(day(1, 2));
    let said = said(&[to_january.authority(-1)]);
    older_holds(&said, &[between(day(5, 1), day(6, 1))]);
}

#[test]
fn a_replacement_lasts_until_the_older_edge_would_have_changed_anyway() {
    let said = [
        holds(OLDER).from(day(1, 2)).until(day(3, 1)),
        holds(OLDER).from(day(5, 1)),
        holds(NEWER).from(day(2, 1)),
        replaced(),
    ];
    older_holds(&said, &[between(day(1, 2), day(2, 1)), since(day(5, 1))]);
}

#[test]
fn a_replacement_takes_the_finest_of_the_starts_at_one_instant() {
    // The day is of lower Authority, so the month does not read as it.
    let [older, _, replacement] = one_then_another();
    let said = [
        older,
        holds(NEWER).from(month(3)),
        holds(NEWER).from(day(3, 1)).authority(-1),
        replacement,
    ];
    older_holds(&said, &[between(day(1, 2), day(3, 1))]);
}

#[test]
fn a_replacement_ranks_as_any_other_statement() {
    let [older, newer, replacement] = one_then_another();
    let (start, end) = (day(1, 2), day(3, 14));
    let low = replacement.clone().authority(-1);
    older_holds(&[older.clone(), newer.clone(), low], &[since(start)]);
    // A repeat looks past a Replacement of lower Authority, and no other.
    let said = |authority| {
        [
            older.clone().authority(-1),
            newer.clone(),
            replacement.clone().authority(authority),
            holds(OLDER).reference(midnight(5, 1)),
        ]
    };
    older_holds(&said(-1), &[since(start)]);
    older_holds(&said(0), &[(None, Some(end))]);
}

#[test]
fn two_edges_can_replace_each_other() {
    let mut said = and(one_then_another(), &[replaced()]);
    said[3] = said[3].clone().on(NEWER);
    let mut history = history(&said);
    history.statements[3].body = Body::Replacement { newer: EdgeId(1) };
    let (start, end) = (day(1, 2), day(3, 14));
    edge_reads_at(&history, OLDER, None, &[between(start, end)], &[]);
    edge_reads_at(&history, NEWER, None, &[since(end)], &[]);
}

#[test]
fn a_replacement_counts_what_was_known_of_the_newer_edge_then() {
    let history = history(&and(one_then_another(), &[holds(NEWER).from(day(2, 1))]));
    // Each Statement has the Recorded time of its place in December.
    let at = |known_at, runs: &[Dates]| {
        edge_reads_at(&history, OLDER, Some(midnight(12, known_at)), runs, &[]);
    };
    let start = day(1, 2);
    at(1, &[since(start)]);
    at(2, &[since(start)]);
    at(3, &[between(start, day(3, 14))]);
    at(4, &[between(start, day(2, 1))]);
}

#[test]
fn a_repeat_ends_at_a_replacement_as_it_was_then() {
    let (start, end) = (day(1, 2), day(3, 14));
    let [older, newer, replacement] = one_then_another();
    let repeat = holds(OLDER).reference(midnight(2, 1));
    // The newer Edge never held, so in belief the Replacement says nothing. It
    // had its start when the repeat was stored.
    older_holds(
        &[
            older.clone(),
            newer.clone(),
            replacement.clone(),
            repeat.clone(),
            retract([1]).on(NEWER),
            retract([0]).on(OLDER),
        ],
        &[between(start, end)],
    );
    // A start of the newer Edge counts whenever it was stored. The repeat ranks
    // above the Replacement, so the end is its own.
    older_holds(
        &[
            older.reference(midnight(1, 2)),
            newer,
            replacement.reference(midnight(1, 5)),
            repeat,
            holds(NEWER).from(day(2, 15)),
            retract([0]).on(OLDER),
        ],
        &[between(start, day(2, 15))],
    );
}

#[test]
fn a_repeat_after_a_replacement_looks_at_how_long_it_lasted_then() {
    // The Replacement lasted until 1 March when the repeat was stored. In belief
    // it has no end, as both statements before it are rejected, and would hide
    // what the repeat says again.
    older_holds(
        &[
            holds(OLDER)
                .from(day(1, 2))
                .until(day(3, 1))
                .reference(midnight(1, 2)),
            holds(OLDER).from(day(5, 1)).reference(midnight(1, 3)),
            holds(NEWER).from(day(2, 1)),
            replaced().reference(midnight(2, 1)),
            holds(OLDER).reference(midnight(6, 1)),
            retract([0, 1]).on(OLDER),
        ],
        &[since(day(5, 1))],
    );
}
