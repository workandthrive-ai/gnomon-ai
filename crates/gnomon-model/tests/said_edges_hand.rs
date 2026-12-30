//! PROTOTYPE. The hand cases of `one_pass_edges.rs`, read by `said`.

#![allow(clippy::unwrap_used, dead_code)]

use gnomon_model::one_pass::{At, Op, Precision, Span, Statement, Version};
use gnomon_model::said::Log;
use gnomon_model::*;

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
    log.belief(c, er, k).versions(c, place)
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
    let mut log = aimed();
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
    // CHANGED: the Link was Episode 2's, so the end goes with it.
    assert_eq!(spans(&ops, B, &[2]), [(None, None)]);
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
    // CHANGED: a Link reads the start as the newer Edge's Version shows it, so
    // a finer statement of the same instant refines the older end too.
    assert_eq!(spans(&finer, B, &[]), [(day(1), day(16))]);
    assert_eq!(spans(&finer, B, &[1]), [(day(1), day(16))]);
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
    // #706: with Episode 2 gone, nothing says "y" but Episode 3, which stated
    // no date. It is an ordinary write, open on both sides.
    assert_eq!(spans(&ops, A, &[2]), [(None, None)]);
}

/// A taken bound that lapsed stays so, whether its Episode was retracted or
/// erased, and a later write to A changes nothing of B.
#[test]
fn a_bound_comes_back_when_it_is_stated_again() {
    for undo in [Op::RetractEpisode(1), Op::EraseEpisode(1)] {
        let mut ops = an_older_edge(None);
        ops.push(undo);
        ops.push(write(A, 3, day(24), None));
        // CHANGED: nothing is recorded as lapsed.
        assert_eq!(spans(&ops, B, &[]), [(day(16), day(24))]);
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

fn aimed() -> Log {
    let mut log = Log::new();
    log.seen_where_aimed = true;
    log
}

/// CHANGED: the older Edge reads its end from the newer one, so a later write
/// that gives the newer an earlier start moves the older's end. Today it stays
/// at 24.
#[test]
fn a_later_start_of_the_newer_edge_moves_the_older_end() {
    let mut ops = an_older_edge(None);
    ops.push(write(A, 3, day(20), None));
    assert_eq!(spans(&ops, B, &[]), [(day(16), day(20))]);
    assert_eq!(spans(&ops, B, &[3]), [(day(16), day(24))]);
}
