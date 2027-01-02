//! What each call stores or refuses, as the reference model of the
//! new Store core computes it (ADR-0066). Each expected Statement and refusal is
//! worked out by hand from "What a call stores" in `src/statement/RULES.md`.
//! Dates are in 2024.

#![cfg(feature = "model")]

mod support;

use gnomon_model::statement::Side::{From, To};
use gnomon_model::statement::{
    Call, Corrected, Date, EdgeId, Episode, EpisodeId, History, Instant, NewStatement, NodeId,
    Period, Place, Property, PropertyName, Refusal, Run, Side, Statement, StatementId, Value,
};
use gnomon_model::statement_model::call;
use support::*;

/// The Episode of every call here. It has Authority 0, and a Reference time and
/// Recorded time after all that was said before.
const ASKING: EpisodeId = EpisodeId(100);

fn before(said: &[Said]) -> History {
    let mut history = history(said);
    let asking = Episode {
        reference: midnight(12, 31),
        authority: 0,
        retracted: None,
    };
    history.episodes.insert(ASKING, asking);
    history
}

fn name(property: &str) -> PropertyName {
    PropertyName(property.into())
}

fn contribute<const N: usize>(
    values: [(&str, &str); N],
    from: Option<Date>,
    to: Option<Date>,
) -> Call {
    Call::Contribute {
        place: NODE,
        episode: ASKING,
        values: values.map(|(p, v)| (name(p), Value(v.into()))).into(),
        from,
        to,
    }
}

/// Of each property, what the caller saw at `at` and the right value.
fn correction<const N: usize>(
    at: Instant,
    values: [(&str, Option<&str>, &str); N],
    from: Option<Date>,
    to: Option<Date>,
) -> Call {
    let corrected = |saw: Option<&str>, value: &str| Corrected {
        saw: saw.map(|saw| Value(saw.into())),
        value: Value(value.into()),
    };
    Call::Correct {
        place: NODE,
        episode: ASKING,
        at,
        values: values
            .map(|(p, saw, value)| (name(p), corrected(saw, value)))
            .into(),
        from,
        to,
    }
}

fn retraction<const N: usize>(at: Instant, saw: [(&str, &str); N]) -> Call {
    Call::Retract {
        place: NODE,
        episode: ASKING,
        at,
        saw: saw.map(|(p, v)| (named(p), Value(v.into()))).into(),
    }
}

/// Moves the date `saw` of `p`, on that side of the run around `at`.
fn move_date(at: Instant, side: Side, saw: Period, to: Period) -> Call {
    Call::MoveDate {
        place: NODE,
        episode: ASKING,
        at,
        property: named("p"),
        side,
        saw,
        to: stated(to).expect("a date"),
    }
}

fn end<const N: usize>(properties: [&str; N], at: Period) -> Call {
    Call::End {
        place: NODE,
        episode: ASKING,
        properties: properties.map(named).into(),
        at: stated(at).expect("a date"),
    }
}

/// The same call about another place.
fn on(asked_of: Place, mut asked: Call) -> Call {
    match &mut asked {
        Call::Contribute { place, .. }
        | Call::Correct { place, .. }
        | Call::Retract { place, .. }
        | Call::MoveDate { place, .. }
        | Call::End { place, .. } => *place = asked_of,
        other => panic!("{other:?} has no place"),
    }
    asked
}

/// The same call about whether the Edge holds, which the caller names `p`.
fn of_holds(mut asked: Call) -> Call {
    match &mut asked {
        Call::Retract { saw, .. } => *saw = [(Property::Holds, Value::held())].into(),
        Call::MoveDate { property, .. } => *property = Property::Holds,
        Call::End { properties, .. } => {
            properties.remove(&named("p"));
            properties.insert(Property::Holds);
        }
        other => panic!("{other:?} names no property"),
    }
    asked
}

fn replace(older: u128, newer: u128) -> Call {
    Call::Replace {
        older: EdgeId(older),
        newer: EdgeId(newer),
        episode: ASKING,
    }
}

fn add_alias(name: &str) -> Call {
    Call::AddAlias {
        node: NodeId(1),
        episode: ASKING,
        name: name.into(),
    }
}

fn retract_alias(name: &str) -> Call {
    Call::RetractAlias {
        node: NodeId(1),
        episode: ASKING,
        name: name.into(),
    }
}

#[track_caller]
fn stores(said: &[Said], asked: &Call, expected: &[Said]) {
    let expected = expected
        .iter()
        .map(|said| NewStatement {
            place: said.place(),
            body: said.body(),
        })
        .collect();
    assert_eq!(call(&before(said), asked), Ok(expected));
}

#[track_caller]
fn refuses(said: &[Said], asked: &Call, refusal: Refusal) {
    assert_eq!(call(&before(said), asked), Err(refusal));
}

/// Asserts what `p` reads after the call, which has to be accepted.
#[track_caller]
fn reads_after(said: &[Said], asked: &Call, runs: &[Run]) {
    let mut history = before(said);
    let new = call(&history, asked).expect("the call is accepted");
    for (position, new) in (0..).zip(new) {
        history.statements.push(Statement {
            id: StatementId(1_000 + u128::from(position)),
            place: new.place,
            episode: ASKING,
            recorded: midnight(12, 31),
            number: 1_000,
            position,
            body: new.body,
        });
    }
    reads_at(&history, None, runs);
}

#[test]
fn a_call_is_first_refused_when_its_episode_is_gone() {
    let values = || contribute([("p", "a")], stated(day(6, 1)), stated(day(3, 1)));
    let mut history = before(&[]);
    history.episodes.remove(&ASKING);
    assert_eq!(call(&history, &values()), Err(Refusal::EpisodeGone));
    let mut history = before(&[]);
    let asking = history.episodes.get_mut(&ASKING).expect("stored");
    asking.retracted = Some(Instant::MAX);
    for asked in [
        values(),
        correction(midnight(5, 1), [], None, None),
        retraction(midnight(5, 1), []),
        move_date(midnight(5, 1), From, day(3, 1), day(4, 1)),
        end([], day(5, 1)),
        replace(1, 1),
        add_alias(""),
        retract_alias("Ada"),
    ] {
        assert_eq!(call(&history, &asked), Err(Refusal::EpisodeGone));
    }
}

#[test]
fn contribute_stores_each_value_over_the_dates_given() {
    let (from, to) = (stated(month(3)), stated(day(6, 1)));
    let over = |said: Said| said.from(month(3)).until(day(6, 1));
    stores(
        &[],
        &contribute([("q", "b"), ("p", "a")], from, to),
        &[over(say("a")), over(say("b").of("q"))],
    );
    stores(&[], &contribute([("p", "a")], None, None), &[say("a")]);
}

#[test]
fn contribute_is_refused_with_no_time_or_no_value() {
    let none = contribute([], stated(month(3)), stated(day(3, 1)));
    refuses(&[], &none, Refusal::NoTime);
    let backwards = contribute([("p", "a")], stated(day(3, 2)), stated(month(3)));
    refuses(&[], &backwards, Refusal::NoTime);
    refuses(&[], &contribute([], None, None), Refusal::Nothing);
}

/// `a` of `p` and `b` of `q`, both from 10 January.
fn two() -> [Said; 2] {
    [say("a").from(day(1, 10)), say("b").of("q").from(day(1, 10))]
}

#[test]
fn a_correction_of_several_properties_names_what_is_behind_each_of_them() {
    let asked = correction(
        midnight(5, 1),
        [
            ("r", None, "z"),
            ("q", Some("b"), "y"),
            ("p", Some("a"), "x"),
        ],
        stated(month(3)),
        None,
    );
    let to = |value, property| correct([0, 1], value).of(property).from(month(3));
    stores(&two(), &asked, &[to("x", "p"), to("y", "q"), to("z", "r")]);
    // One of them alone names nothing of the other.
    let asked = correction(midnight(5, 1), [("q", Some("b"), "y")], None, None);
    stores(&two(), &asked, &[correct([1], "y").of("q")]);
}

#[test]
fn a_value_that_was_repeated_is_corrected_from_where_it_started() {
    let said = [
        say("Acme").from(month(1)).reference(midnight(1, 1)),
        say("Beta")
            .from(day(3, 1))
            .undated()
            .reference(midnight(3, 1)),
        say("Beta").reference(midnight(5, 1)),
    ];
    let asked = correction(midnight(6, 1), [("p", Some("Beta"), "Gamma")], None, None);
    stores(&said, &asked, &[correct([1, 2], "Gamma")]);
    reads_after(
        &said,
        &asked,
        &[
            run("Acme", Some(month(1)), Some(day(3, 1))),
            run("Gamma", Some(day(3, 1)), None),
        ],
    );
}

#[test]
fn correct_is_refused_when_what_the_caller_saw_no_longer_holds() {
    let at = midnight(5, 1);
    for values in [
        [("p", Some("b"), "x"), ("q", Some("b"), "y")],
        [("p", None, "x"), ("q", Some("b"), "y")],
        [("p", Some("a"), "x"), ("r", Some("b"), "y")],
    ] {
        let asked = correction(at, values, None, None);
        refuses(&two(), &asked, Refusal::Changed);
    }
    // The value is read at the instant, and not at another.
    let asked = correction(midnight(1, 9), [("p", Some("a"), "x")], None, None);
    refuses(&two(), &asked, Refusal::Changed);
}

#[test]
fn correct_is_refused_with_no_time_and_when_there_is_nothing_to_correct() {
    let asked = |from, to, saw| correction(midnight(5, 1), [("p", saw, "x")], from, to);
    // The checks are in this order.
    let (june, march) = (stated(day(6, 1)), stated(month(3)));
    refuses(&two(), &asked(june, march, Some("b")), Refusal::NoTime);
    refuses(
        &two(),
        &asked(march, stated(day(3, 1)), Some("a")),
        Refusal::NoTime,
    );
    refuses(&[], &asked(None, None, Some("b")), Refusal::Changed);
    refuses(&[], &asked(None, None, None), Refusal::Nothing);
    let empty = correction(midnight(5, 1), [], None, None);
    refuses(&two(), &empty, Refusal::Nothing);
}

/// Asserts what is behind the reading `value` of `p`, by correcting it.
#[track_caller]
fn behind<const N: usize>(said: &[Said], at: Instant, value: &str, expected: [u128; N]) {
    let asked = correction(at, [("p", Some(value), "z")], None, None);
    stores(said, &asked, &[correct(expected, "z")]);
}

#[test]
fn behind_a_reading_is_all_that_states_its_value_in_the_run() {
    // The last one is another run. The second is outranked everywhere.
    let said = [
        say("a").from(day(1, 10)).until(day(3, 1)),
        say("a").from(day(2, 10)).until(day(2, 20)).authority(-1),
        say("b").from(day(3, 1)).until(day(4, 1)),
        say("a").from(day(4, 1)),
    ];
    behind(&said, midnight(2, 1), "a", [0, 1]);
    behind(&said, midnight(3, 1), "b", [2]);
    behind(&said, midnight(4, 1), "a", [3]);
    // One run that two statements make, and an End, which states no value.
    let said = [
        say("a").from(day(1, 10)).until(day(3, 1)),
        say("a").from(day(3, 1)),
        ended(day(6, 1)),
    ];
    behind(&said, midnight(2, 1), "a", [0, 1]);
    // A repeat is there for the time it takes from the first.
    let said = [
        say("a").from(day(1, 10)).until(day(3, 1)),
        say("a").reference(midnight(2, 1)),
        say("b").from(day(3, 1)),
        say("a").from(day(5, 1)),
    ];
    behind(&said, midnight(2, 1), "a", [0, 1]);
    behind(&said, midnight(6, 1), "a", [3]);
}

#[test]
fn behind_a_reading_is_nothing_that_is_rejected_at_the_instant() {
    let said = [
        say("a").from(day(1, 10)),
        say("a").from(day(1, 10)),
        retract([1]),
        correct([0], "a").until(day(3, 1)),
    ];
    behind(&said, midnight(2, 1), "a", [3]);
    behind(&said, midnight(5, 1), "a", [0, 3]);
}

#[test]
fn retract_names_what_is_behind_all_that_the_caller_saw() {
    let at = midnight(5, 1);
    stores(
        &two(),
        &retraction(at, [("p", "a"), ("q", "b")]),
        &[retract([0, 1])],
    );
    stores(&two(), &retraction(at, [("q", "b")]), &[retract([1])]);
    refuses(
        &two(),
        &retraction(at, [("p", "a"), ("q", "c")]),
        Refusal::Changed,
    );
    refuses(
        &two(),
        &retraction(midnight(1, 9), [("p", "a")]),
        Refusal::Changed,
    );
    refuses(&two(), &retraction(at, []), Refusal::Nothing);
}

#[test]
fn end_is_stored_for_each_property_whose_value_goes_through_the_date() {
    let [a, b] = two();
    let said = [
        a,
        b.until(day(5, 1)),
        say("c").of("r").from(day(5, 1)),
        say("d").of("s").until(day(5, 1)),
        say("e").of("s").from(day(5, 1)),
        say("f").of("t"),
    ];
    let all = ["p", "q", "r", "s", "t", "u"];
    stores(
        &said,
        &end(all, day(5, 1)),
        &[ended(day(5, 1)), ended(day(5, 1)).of("t")],
    );
    refuses(
        &said,
        &end(["q", "r", "s", "u"], day(5, 1)),
        Refusal::Nothing,
    );
    refuses(&said, &end([], day(5, 1)), Refusal::Nothing);
}

#[test]
fn move_date_is_refused_when_the_date_read_is_not_the_one_the_caller_saw() {
    let said = [say("a").from(month(3)).until(day(6, 1))];
    let (at, to) = (midnight(5, 1), day(4, 1));
    let refused = |said: &[Said], at, side, saw| {
        refuses(said, &move_date(at, side, saw, to), Refusal::Changed);
    };
    refused(&said, at, From, day(3, 2));
    refused(&said, at, To, month(3));
    // The same start, and another precision.
    refused(&said, at, From, day(3, 1));
    // An open side, and an instant where nothing is read.
    refused(&[say("a").from(month(3))], at, To, day(6, 1));
    refused(&said, midnight(6, 1), From, day(6, 1));
}

#[test]
fn move_date_names_every_side_that_has_the_date() {
    let april = day(4, 1);
    // `a` ends where `b` begins, so both move.
    let said = [
        say("a").from(day(1, 10)).until(day(3, 15)),
        say("b").from(day(3, 15)),
        say("c").of("q").from(day(3, 15)),
    ];
    let both = [moved([(0, To), (1, From)], april)];
    stores(
        &said,
        &move_date(midnight(2, 1), To, day(3, 15), april),
        &both,
    );
    stores(
        &said,
        &move_date(midnight(5, 1), From, day(3, 15), april),
        &both,
    );
    // The date read is the finest there, and the End states a vaguer one.
    let said = [
        say("a").from(day(1, 10)),
        ended(month(3)),
        say("b").from(day(3, 1)).authority(-1),
        say("a").until(month(4)).authority(-1),
    ];
    let to = move_date(midnight(2, 1), To, day(3, 1), april);
    stores(&said, &to, &[moved([(1, From), (2, From)], april)]);
}

#[test]
fn move_date_names_a_date_that_a_repeat_took_only_behind_the_reading() {
    let said = [
        say("a").from(day(1, 10)),
        say("a").reference(midnight(5, 1)),
    ];
    let asked = move_date(midnight(5, 1), From, day(1, 10), day(2, 1));
    stores(&said, &asked, &[moved([(0, From), (1, From)], day(2, 1))]);
    // The repeat of `a` is not behind `b`, which hides both.
    let said = [
        say("a").from(day(1, 10)),
        say("a").reference(midnight(5, 1)),
        say("b").from(day(1, 10)),
    ];
    stores(&said, &asked, &[moved([(0, From), (2, From)], day(2, 1))]);
}

#[test]
fn a_corrected_statement_moves_with_its_correction() {
    let to = |saw, to| move_date(midnight(5, 1), From, saw, to);
    let (january, february) = (month(1), month(2));
    let said = [say("a").from(january), correct([0], "b")];
    let asked = to(january, february);
    stores(&said, &asked, &[moved([(0, From), (1, From)], february)]);
    reads_after(&said, &asked, &[run("b", Some(february), None)]);
    // The first Correction goes with the call, and states no date to move.
    let said = [say("a").from(january), correct([0], "b"), correct([1], "c")];
    stores(&said, &asked, &[moved([(0, From), (2, From)], february)]);
    reads_after(&said, &asked, &[run("c", Some(february), None)]);
}

#[test]
fn move_date_skips_what_a_retraction_rejects() {
    let january = say("a").from(month(1));
    let said = [
        january.clone().authority(1),
        retract([0]).authority(1),
        january,
    ];
    let asked = move_date(midnight(5, 1), From, month(1), month(2));
    stores(&said, &asked, &[moved([(2, From)], month(2))]);
    reads_after(&said, &asked, &[run("a", Some(month(2)), None)]);
}

#[test]
fn move_date_skips_what_a_correction_that_stays_rejects() {
    // The Correction starts on 1 February and rejects the second `a` where that
    // starts. The last `a` is above it.
    let said = [
        say("a").from(day(1, 10)),
        say("a").from(day(3, 1)),
        correct([0, 1], "b").from(day(2, 1)).until(day(4, 1)),
        say("a").from(day(3, 1)),
    ];
    let asked = move_date(midnight(3, 20), From, day(3, 1), day(3, 10));
    stores(&said, &asked, &[moved([(3, From)], day(3, 10))]);
}

#[test]
fn move_date_names_what_is_behind_the_reading_though_a_correction_that_stays_rejects_its_date() {
    let said = [
        say("a").from(day(1, 10)).until(day(3, 1)),
        say("a").from(day(3, 1)),
        correct([0, 1], "b").from(day(2, 1)).until(day(4, 1)),
        say("a").from(day(3, 1)),
    ];
    // Were the second `a` left out, it would hold again from 1 April.
    let asked = move_date(midnight(6, 1), From, day(3, 1), day(5, 1));
    stores(&said, &asked, &[moved([(1, From), (3, From)], day(5, 1))]);
    reads_after(
        &said,
        &asked,
        &[
            run("a", Some(day(1, 10)), Some(day(2, 1))),
            run("b", Some(day(2, 1)), Some(day(4, 1))),
            run("a", Some(day(5, 1)), None),
        ],
    );
}

#[test]
fn moving_the_end_of_a_value_moves_the_start_of_the_next_one() {
    let said = [say("a").from(month(1)), say("b").from(month(3))];
    let asked = move_date(midnight(2, 1), To, month(3), month(4));
    stores(&said, &asked, &[moved([(1, From)], month(4))]);
    reads_after(
        &said,
        &asked,
        &[
            run("a", Some(month(1)), Some(month(4))),
            run("b", Some(month(4)), None),
        ],
    );
}

#[test]
fn move_date_moves_the_date_where_a_correction_stops_rejecting() {
    let said = [
        say("a").from(day(1, 10)),
        correct([0], "b").until(day(3, 1)),
    ];
    let asked = move_date(midnight(5, 1), From, day(3, 1), day(4, 1));
    stores(&said, &asked, &[moved([(1, To)], day(4, 1))]);
    // Once that is retracted, no side is left to move.
    let [a, b] = said;
    refuses(&[a, b, retract([1])], &asked, Refusal::Nothing);
}

#[test]
fn move_date_names_no_side_of_a_statement_that_says_nothing() {
    let said = [
        say("c").until(day(4, 1)),
        say("a").from(day(5, 1)).until(day(6, 1)),
        correct([1], "b").until(day(4, 1)),
    ];
    let asked = move_date(midnight(2, 1), To, day(4, 1), day(4, 10));
    stores(&said, &asked, &[moved([(0, To)], day(4, 10))]);
}

#[test]
fn move_date_is_refused_when_it_would_leave_no_time() {
    let said = [
        say("a").from(day(1, 10)).until(day(3, 15)),
        say("b").from(day(3, 15)).until(day(4, 1)),
    ];
    let start = |to| move_date(midnight(2, 1), From, day(1, 10), to);
    refuses(&said, &start(day(3, 15)), Refusal::NoTime);
    stores(&said, &start(day(3, 14)), &[moved([(0, From)], day(3, 14))]);
    // The run around the instant has time, and `b` would not.
    let stop = |to| move_date(midnight(2, 1), To, day(3, 15), to);
    refuses(&said, &stop(day(4, 1)), Refusal::NoTime);
    let both = [moved([(0, To), (1, From)], day(3, 31))];
    stores(&said, &stop(day(3, 31)), &both);
}

#[test]
fn move_date_is_refused_when_only_the_run_would_have_no_time() {
    // `a` states no end, so it would have time. The End stops the run.
    let said = [say("a").from(day(1, 10)), ended(day(3, 15))];
    let start = |to| move_date(midnight(2, 1), From, day(1, 10), to);
    refuses(&said, &start(day(3, 15)), Refusal::NoTime);
    stores(&said, &start(day(3, 1)), &[moved([(0, From)], day(3, 1))]);
}

#[test]
fn a_named_date_is_checked_where_step_4_had_cut_it() {
    // The Correction states 1 January and is cut to start on 15 March. It is
    // below `a`, whose start the caller moves.
    let said = [
        say("y").from(day(3, 15)).until(day(4, 1)).authority(-1),
        correct([0], "b").from(day(1, 1)).authority(-1),
        say("a").from(day(1, 1)),
    ];
    let to = |to| move_date(midnight(5, 1), From, day(1, 1), to);
    refuses(&said, &to(day(4, 1)), Refusal::NoTime);
    let both = [moved([(1, From), (2, From)], day(2, 1))];
    stores(&said, &to(day(2, 1)), &both);
}

#[test]
fn a_date_can_change_its_precision_alone() {
    let said = [say("a").from(day(3, 1)).until(month(6))];
    let asked = move_date(midnight(5, 1), From, day(3, 1), month(3));
    stores(&said, &asked, &[moved([(0, From)], month(3))]);
    let asked = move_date(midnight(5, 1), To, month(6), day(6, 1));
    reads_after(&said, &asked, &[run("a", Some(day(3, 1)), Some(day(6, 1)))]);
}

/// The Edge from 10 January, with `a` of its `p` from 1 February.
fn edge() -> [Said; 2] {
    [
        holds(OLDER).from(day(1, 10)),
        say("a").on(OLDER).from(day(2, 1)),
    ]
}

#[test]
fn contribute_says_last_that_an_edge_holds() {
    let (from, to) = (stated(month(3)), stated(day(6, 1)));
    let over = |said: Said| said.on(OLDER).from(month(3)).until(day(6, 1));
    let asked = on(OLDER, contribute([("q", "b"), ("p", "a")], from, to));
    let held = over(holds(OLDER));
    let expected = [over(say("a")), over(say("b").of("q")), held.clone()];
    stores(&[], &asked, &expected);
    stores(&[], &on(OLDER, contribute([], from, to)), &[held]);
    let backwards = on(OLDER, contribute([], to, from));
    refuses(&[], &backwards, Refusal::NoTime);
}

#[test]
fn a_correction_of_an_edge_corrects_when_it_held_too() {
    let to = |value| correct([0, 1], value).on(OLDER).from(month(3));
    let at = midnight(5, 1);
    let march = stated(month(3));
    let asked = on(OLDER, correction(at, [("p", Some("a"), "x")], march, None));
    stores(&edge(), &asked, &[to("x"), to("true").of_holds()]);
    // With no values, or none seen, it names what is behind `Holds` alone.
    let held = correct([0], "true").on(OLDER).of_holds();
    let asked = on(OLDER, correction(at, [], None, None));
    stores(&edge(), &asked, std::slice::from_ref(&held));
    let asked = on(OLDER, correction(at, [("q", None, "x")], None, None));
    let q = correct([0], "x").on(OLDER).of("q");
    stores(&edge(), &asked, &[q, held]);
}

#[test]
fn correct_is_refused_where_the_edge_does_not_hold() {
    let asked = |at, values, from| on(OLDER, correction(at, values, from, stated(month(3))));
    let before = midnight(1, 9);
    refuses(
        &edge(),
        &on(OLDER, correction(before, [], None, None)),
        Refusal::Changed,
    );
    let none = [("p", None, "x")];
    refuses(&edge(), &asked(before, none, None), Refusal::Changed);
    refuses(
        &edge(),
        &asked(before, none, stated(month(4))),
        Refusal::NoTime,
    );
    let wrong = [("p", Some("b"), "x")];
    let refused = asked(midnight(5, 1), wrong, None);
    refuses(&edge(), &refused, Refusal::Changed);
}

#[test]
fn retract_names_that_an_edge_held_only_when_the_caller_does() {
    let at = midnight(5, 1);
    let asked = on(OLDER, retraction(at, [("p", "a")]));
    stores(&edge(), &asked, &[retract([1]).on(OLDER)]);
    let asked = on(OLDER, of_holds(retraction(at, [])));
    stores(&edge(), &asked, &[retract([0]).on(OLDER)]);
    let before = on(OLDER, of_holds(retraction(midnight(1, 9), [])));
    refuses(&edge(), &before, Refusal::Changed);
}

#[test]
fn nothing_is_behind_a_property_where_its_edge_does_not_hold() {
    let [held, a] = edge();
    let said = [held.until(day(4, 1)), a];
    let gone = on(OLDER, retraction(midnight(5, 1), [("p", "a")]));
    refuses(&said, &gone, Refusal::Changed);
    // A value that is there only outside the run is not behind it.
    let said = [
        holds(OLDER).from(day(1, 10)).until(day(3, 1)),
        holds(OLDER).from(day(5, 1)),
        say("a").on(OLDER).until(day(4, 1)),
        say("a").on(OLDER).from(day(4, 1)),
    ];
    let asked = on(OLDER, retraction(midnight(2, 1), [("p", "a")]));
    stores(&said, &asked, &[retract([2]).on(OLDER)]);
}

#[test]
fn an_edge_ends_as_a_property_does_and_last() {
    let may = day(5, 1);
    let held = ended(may).on(OLDER).of_holds();
    let asked = on(OLDER, of_holds(end(["p"], may)));
    stores(&edge(), &asked, std::slice::from_ref(&held));
    let mut both = on(OLDER, end(["p"], may));
    if let Call::End { properties, .. } = &mut both {
        properties.insert(Property::Holds);
    }
    stores(&edge(), &both, &[ended(may).on(OLDER), held]);
    // It does not hold just before, or not there any more.
    let asked = on(OLDER, of_holds(end([], day(1, 10))));
    refuses(&edge(), &asked, Refusal::Nothing);
    let [held, a] = edge();
    let asked = on(OLDER, end(["p"], may));
    refuses(&[held.until(may), a], &asked, Refusal::Nothing);
}

#[test]
fn a_move_names_only_statements_of_the_property_it_is_about() {
    let (at, april) = (midnight(5, 1), day(4, 1));
    let asked = on(OLDER, of_holds(move_date(at, From, day(1, 10), april)));
    stores(&edge(), &asked, &[moved([(0, From)], april).on(OLDER)]);
    // `a` starts where the Edge does, and states no start of its own.
    let said = [holds(OLDER).from(day(1, 10)), say("a").on(OLDER)];
    let asked = on(OLDER, move_date(at, From, day(1, 10), april));
    refuses(&said, &asked, Refusal::Nothing);
}

#[test]
fn a_move_never_names_a_replacement() {
    let said = |until: Option<Period>| {
        let older = holds(OLDER).from(day(1, 2));
        [
            until.map_or(older.clone(), |end| older.until(end)),
            holds(NEWER).from(day(3, 14)),
            replaced(),
        ]
    };
    let to = day(4, 1);
    let asked = move_date(midnight(2, 1), To, day(3, 14), to);
    let asked = on(OLDER, of_holds(asked));
    refuses(&said(None), &asked, Refusal::Nothing);
    let expected = [moved([(0, To)], to).on(OLDER)];
    stores(&said(Some(day(3, 14))), &asked, &expected);
}

#[test]
fn replace_is_stored_about_the_older_edge() {
    let older = holds(OLDER);
    let newer = holds(NEWER).from(day(3, 14));
    stores(
        &[older.clone(), newer.clone()],
        &replace(1, 2),
        &[replaced()],
    );
    // It can change no reading: the newer one began first, or its one stated
    // start is rejected.
    let after = holds(OLDER).from(day(5, 1));
    stores(&[after, newer.clone()], &replace(1, 2), &[replaced()]);
    let rejected = [older, newer, holds(NEWER), retract([1]).on(NEWER)];
    stores(&rejected, &replace(1, 2), &[replaced()]);
}

#[test]
fn replace_is_refused_when_there_is_nothing_to_replace() {
    let older = holds(OLDER).from(day(1, 2));
    let newer = holds(NEWER).from(day(3, 14));
    let refused = |said: &[Said], asked| refuses(said, &asked, Refusal::Nothing);
    refused(std::slice::from_ref(&older), replace(1, 1));
    refused(std::slice::from_ref(&older), replace(1, 2));
    refused(std::slice::from_ref(&newer), replace(1, 2));
    // The newer one holds, and no start of it is stated. The start of one of
    // its properties is no start of the Edge.
    let p = say("a").on(NEWER).from(day(3, 14));
    refused(&[older.clone(), holds(NEWER), p], replace(1, 2));
    // Nor is the date of an End.
    let ended = ended(day(5, 1)).on(NEWER).of_holds();
    refused(&[older.clone(), holds(NEWER), ended], replace(1, 2));
    // One of them was never true.
    let never = |edge| retract([if edge == OLDER { 0 } else { 1 }]).on(edge);
    for edge in [OLDER, NEWER] {
        refused(&[older.clone(), newer.clone(), never(edge)], replace(1, 2));
    }
}

#[test]
fn an_alias_is_stored_as_it_was_said() {
    stores(&[], &add_alias(" Ada "), &[alias(" Ada ")]);
    stores(&[alias("Ada")], &add_alias("ada"), &[alias("ada")]);
    for empty in ["", " \n"] {
        refuses(&[], &add_alias(empty), Refusal::Nothing);
    }
}

#[test]
fn retract_alias_names_every_statement_of_the_name_that_is_not_rejected() {
    let said = [
        alias("Ada"),
        retract([0]),
        alias("ada "),
        alias("Bea"),
        alias("ADA").authority(1),
        say("Ada").of("name"),
    ];
    stores(&said, &retract_alias(" aDa"), &[retract([2, 4])]);
    refuses(&said, &retract_alias("Cy"), Refusal::Changed);
    refuses(&said[..2], &retract_alias("Ada"), Refusal::Changed);
    refuses(&[], &retract_alias(""), Refusal::Changed);
}
