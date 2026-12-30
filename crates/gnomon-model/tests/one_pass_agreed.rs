//! PROTOTYPE. The worked examples of the agreed behaviour, each with what it
//! reads. A case has one Node or two Edges, and every bound is a day.

#![allow(clippy::unwrap_used)]

use gnomon_model::one_pass::{At, Log, Op, Precision, Span, Statement, empty};
use gnomon_model::*;

const NODE: usize = 0;

/// Episodes as (Reference time, Authority).
fn case(rule: Rule, episodes: &[(i64, i64)]) -> Case {
    let edge = EdgeAt {
        scope: 0,
        source: 0,
        target: 1,
    };
    Case {
        rule,
        episodes: episodes
            .iter()
            .map(|&(reference, authority)| Episode {
                scope: 0,
                reference,
                authority,
            })
            .collect(),
        node_scopes: vec![0, 0],
        edges: vec![edge, edge],
        edge_places: vec![0, 1],
        sequence: vec![],
    }
}

fn day(d: Day) -> Option<At> {
    Some(At::new(d, Precision::Day))
}

fn write(place: usize, episode: usize, from: Option<At>, to: Option<At>) -> Op {
    Op::Write(vec![Statement {
        place,
        episode,
        span: Span { from, to },
        values: vec![(Property::Name, Some("x"))],
    }])
}

fn state(episode: usize, on: Day, side: Side, at: Day) -> Op {
    Op::StateBound {
        place: NODE,
        episode,
        day: on,
        side,
        at: At::new(at, Precision::Day),
    }
}

fn stored(c: &Case, ops: &[Op]) -> Log {
    let mut log = empty(c, false);
    for (t, op) in ops.iter().enumerate() {
        assert!(log.store(c, t, op), "{t}: {op:?}");
    }
    log
}

/// The Valid times a place holds once `erased` are gone.
fn spans(c: &Case, ops: &[Op], place: usize, erased: &[usize]) -> Vec<(Option<At>, Option<At>)> {
    let er = Erased {
        episodes: erased.to_vec(),
        ..Erased::default()
    };
    let log = stored(c, ops);
    log.versions(c, &log.state(c, &er, ops.len()), place)
        .into_iter()
        .map(|v| (v.span.from, v.span.to))
        .collect()
}

/// The same once Episode `e` is retracted or erased, which must read alike.
fn without(c: &Case, ops: &[Op], place: usize, e: usize) -> Vec<(Option<At>, Option<At>)> {
    let erased = spans(c, ops, place, &[e]);
    let mut retracted = ops.to_vec();
    retracted.push(Op::RetractEpisode(e));
    assert_eq!(spans(c, &retracted, place, &[]), erased, "retracting {e}");
    erased
}

/// Episode 0 states 5 to 20, and 1 moves the end to 28. Episode 2 moves the
/// start to 22 and 3, of Authority `high`, to 10. Then 4, of the same, moves
/// the end to 15.
fn crossing(rule: Rule, high: i64) -> (Case, Vec<Op>) {
    let c = case(rule, &[(1, 0), (2, 0), (3, 0), (4, high), (5, high)]);
    let ops = vec![
        write(NODE, 0, day(5), day(20)),
        state(1, 6, Side::To, 28),
        state(2, 23, Side::From, 22),
        state(3, 23, Side::From, 10),
        state(4, 12, Side::To, 15),
    ];
    (c, ops)
}

/// Once Episode 3 is gone, the start of 22 and the end of 15 cannot both be
/// true. The start ranks lower, so it gives way, although it came first.
#[test]
fn of_two_statements_that_cannot_both_be_true_the_lower_gives_way() {
    for rule in [Rule::Ranked, Rule::LatestWins] {
        for high in [5, 0] {
            let (c, ops) = crossing(rule, high);
            assert_eq!(spans(&c, &ops, NODE, &[]), [(day(10), day(15))]);
            assert_eq!(without(&c, &ops, NODE, 3), [(day(5), day(15))]);
        }
    }
}

/// A statement that no lower one stands in the way of is skipped, and nothing
/// gives way to it. Here the end of 3 lies before the start Episode 0 stated,
/// so holding the confirmation of that start would make no room, and it goes on
/// defending the start against a later statement of lower Authority.
#[test]
fn nothing_gives_way_to_a_statement_that_still_cannot_apply() {
    let c = case(Rule::Ranked, &[(1, 0), (2, 3), (3, 3), (4, 5), (5, 0)]);
    let ops = [
        write(NODE, 0, day(5), None),
        state(1, 6, Side::From, 5),
        state(2, 6, Side::From, 2),
        state(3, 2, Side::To, 3),
        Op::EraseEpisode(2),
        state(4, 6, Side::From, 7),
    ];
    assert_eq!(spans(&c, &ops, NODE, &[]), [(day(5), None)]);
}

/// Episode 2 moves the start to 22 and 3, of the same high Authority, to 10,
/// where 4 of a low one can end it at 15. Without 3, the start of 22 is the
/// higher of the two that cross, so it stays and the end of 15 is skipped.
#[test]
fn a_higher_statement_never_gives_way_to_a_lower_one() {
    let c = case(Rule::Ranked, &[(1, 0), (2, 0), (3, 5), (4, 5), (5, 0)]);
    let ops = [
        write(NODE, 0, day(5), day(20)),
        state(1, 6, Side::To, 28),
        state(2, 23, Side::From, 22),
        state(3, 23, Side::From, 10),
        state(4, 12, Side::To, 15),
    ];
    assert_eq!(without(&c, &ops, NODE, 3), [(day(22), day(28))]);
}

/// A repeat of the Node's one Version that states `from`.
fn confirm(episode: usize, on: Day, from: Day) -> Op {
    Op::Repeat {
        place: NODE,
        episode,
        day: on,
        span: Span {
            from: day(from),
            to: None,
        },
    }
}

/// An Episode of June (6) repeats the fact and confirms its January (5) start.
/// An April (4) document, recorded afterwards, says February (10).
#[test]
fn a_confirmed_start_is_not_moved_by_an_older_source() {
    let c = case(Rule::Ranked, &[(1, 0), (6, 0), (4, 0)]);
    let ops = [
        write(NODE, 0, day(5), None),
        confirm(1, 6, 5),
        state(2, 6, Side::From, 10),
    ];
    assert_eq!(spans(&c, &ops, NODE, &[]), [(day(5), None)]);
}

/// Episode 0 says March (3), 1 corrects it to May (5) and 2 repeats May. May
/// keeps a remaining source once 1 is gone, under either rule.
#[test]
fn a_confirmed_date_stays_once_its_first_source_is_gone() {
    for rule in [Rule::Ranked, Rule::LatestWins] {
        let c = case(rule, &[(1, 0), (2, 0), (3, 0)]);
        let ops = [
            write(NODE, 0, day(3), None),
            state(1, 6, Side::From, 5),
            confirm(2, 6, 5),
        ];
        assert_eq!(without(&c, &ops, NODE, 1), [(day(5), None)]);
    }
}

/// The two Edges: Sam's, which ends where Jo's starts.
const SAM: usize = 2;
const JO: usize = 3;

/// Episode 0 writes Jo's Edge from 24. Episode 1 writes Sam's, the older, from
/// 16, so it ends at 24. `said` is the end Episode 1 itself stated.
fn sam_and_jo(said: Option<At>) -> (Case, Vec<Op>) {
    let c = case(Rule::Ranked, &[(9, 0), (2, 0), (3, 0), (10, 0)]);
    let ops = vec![
        write(JO, 0, day(24), None),
        Op::WriteUntil {
            statement: Statement {
                place: SAM,
                episode: 1,
                span: Span {
                    from: day(16),
                    to: said,
                },
                values: vec![(Property::Name, Some("x"))],
            },
            other: JO,
            day: 25,
        },
    ];
    (c, ops)
}

/// A date from erased content does not survive a repeat of the Edge.
#[test]
fn a_repeated_edge_loses_the_end_with_the_source_of_it() {
    let (c, mut ops) = sam_and_jo(None);
    ops.push(Op::Repeat {
        place: SAM,
        episode: 2,
        day: 20,
        span: Span::default(),
    });
    assert_eq!(spans(&c, &ops, SAM, &[]), [(day(16), day(24))]);
    assert_eq!(without(&c, &ops, SAM, 0), [(day(16), None)]);
}

#[test]
fn an_edge_falls_back_to_the_end_its_own_episode_stated() {
    let (c, ops) = sam_and_jo(day(27));
    assert_eq!(spans(&c, &ops, SAM, &[]), [(day(16), day(24))]);
    assert_eq!(without(&c, &ops, SAM, 0), [(day(16), day(27))]);
}

/// Any remaining source of the date counts, even one that came later and for
/// reasons of its own.
#[test]
fn another_episode_that_states_the_date_for_jo_keeps_sams_end() {
    let (c, mut ops) = sam_and_jo(None);
    ops.push(write(JO, 2, day(24), None));
    assert_eq!(without(&c, &ops, SAM, 0), [(day(16), day(24))]);
}

/// So a corrected document is loaded before the old one is erased. The other
/// way round, the taken date has lapsed and does not come back.
#[test]
fn loading_the_new_copy_before_erasing_the_old_one_keeps_sams_end() {
    let (c, ops) = sam_and_jo(None);
    let copy = write(JO, 3, day(24), None);
    let load_first = [ops.clone(), vec![copy.clone(), Op::EraseEpisode(0)]].concat();
    assert_eq!(spans(&c, &load_first, SAM, &[]), [(day(16), day(24))]);
    let erase_first = [ops, vec![Op::EraseEpisode(0), copy]].concat();
    assert_eq!(spans(&c, &erase_first, SAM, &[]), [(day(16), None)]);
}

/// A repeat that states no date adds no precision: March (8) stays March once
/// the source of the month is gone, although another Episode ends the value
/// before it on the first of March.
#[test]
fn a_fact_shown_as_march_stays_march_when_repeated() {
    let c = case(Rule::Ranked, &[(1, 0), (2, 0), (3, 0)]);
    let march = Some(At::new(8, Precision::Month));
    let mut second = write(NODE, 1, march, None);
    if let Op::Write(statements) = &mut second {
        statements[0].values = vec![(Property::Name, Some("y"))];
    }
    let ops = [
        write(NODE, 0, day(1), day(8)),
        second,
        Op::Repeat {
            place: NODE,
            episode: 2,
            day: 9,
            span: Span::default(),
        },
    ];
    let both = [(day(1), day(8)), (march, None)];
    assert_eq!(spans(&c, &ops, NODE, &[]), both);
    assert_eq!(without(&c, &ops, NODE, 1), both);
}

/// The rule of a Kind holds while anything is stored under it, retracted or
/// not, and can be set again once all of it is erased.
#[test]
fn a_kinds_rule_locks_while_data_is_stored_under_it() {
    let c = case(Rule::Ranked, &[(1, 0), (2, 0)]);
    let change = Op::SetRule(Rule::LatestWins);
    let mut log = stored(&c, &[change.clone(), Op::SetRule(Rule::Ranked)]);
    let ops = [write(NODE, 0, None, None), Op::RetractEpisode(0)];
    for (t, op) in ops.iter().enumerate() {
        assert!(log.store(&c, t + 2, op));
    }
    assert!(!log.store(&c, 4, &change));
    assert!(log.store(&c, 4, &Op::EraseEpisode(0)));
    assert!(log.store(&c, 5, &change));
}

/// A vaguer date still replaces an exact one, as it does today.
#[test]
fn a_vaguer_date_replaces_an_exact_one() {
    let c = case(Rule::Ranked, &[(1, 0), (2, 0)]);
    let march = At::new(8, Precision::Month);
    let ops = [
        write(NODE, 0, day(8), None),
        Op::StateBound {
            place: NODE,
            episode: 1,
            day: 9,
            side: Side::From,
            at: march,
        },
    ];
    assert_eq!(spans(&c, &ops, NODE, &[]), [(Some(march), None)]);
}

/// Episodes 0 and 2 state the date for Jo. 0 is retracted, 3 states it, and
/// then 2 is erased. Sam keeps the end, as where 0 was erased instead: some
/// remaining Episode stated it at every step of that history (ADR-0007).
#[test]
fn erasing_a_second_source_after_a_retraction_reads_as_erasing_both() {
    for first in [Op::RetractEpisode(0), Op::EraseEpisode(0)] {
        let (c, mut ops) = sam_and_jo(None);
        ops.extend([
            write(JO, 2, day(24), None),
            first,
            write(JO, 3, day(24), None),
            Op::EraseEpisode(2),
        ]);
        assert_eq!(spans(&c, &ops, SAM, &[]), [(day(16), day(24))]);
    }
}

/// A repeat that states the end is its own source of it, so the end stays.
#[test]
fn a_repeat_that_states_the_end_keeps_it() {
    let (c, mut ops) = sam_and_jo(None);
    ops.push(Op::Repeat {
        place: SAM,
        episode: 2,
        day: 20,
        span: Span {
            from: None,
            to: day(24),
        },
    });
    assert_eq!(without(&c, &ops, SAM, 0), [(day(16), day(24))]);
}
