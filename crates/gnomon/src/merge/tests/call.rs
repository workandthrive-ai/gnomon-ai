use Side::{From, To};
use gnomon_model::statement::{Call, Corrected, NewStatement, Refusal};

use super::super::call::new_statements;
use super::*;

/// What a call from a new Episode of Authority 0 stores.
pub(super) fn ask(
    history: &History,
    call: impl FnOnce(EpisodeId) -> Call,
) -> Result<Vec<NewStatement>, Refusal> {
    let mut history = history.clone();
    let episode = episode(&mut history, 0);
    new_statements(&history, &call(episode))
}

/// The History after a call that is accepted.
pub(super) fn then(
    history: &History,
    authority: i32,
    call: impl FnOnce(EpisodeId) -> Call,
) -> History {
    let mut history = history.clone();
    let id = episode(&mut history, authority);
    let stored = new_statements(&history, &call(id)).expect("the call is accepted");
    for (position, new) in (0..).zip(stored) {
        history.statements.push(Statement {
            id: StatementId(history.statements.len() as u128 + 1),
            place: new.place,
            episode: id,
            recorded: history.episodes[&id].reference,
            number: id.0 as u64,
            position,
            body: new.body,
        });
    }
    history
}

/// Adds an Episode, later than those of [`history`].
fn episode(history: &mut History, authority: i32) -> EpisodeId {
    let id = history.episodes.len() as u128 + 1;
    let reference = instant(&format!("2024-07-{id:02}"));
    history.episodes.insert(
        EpisodeId(id),
        Episode {
            reference,
            authority,
            retracted: None,
        },
    );
    EpisodeId(id)
}

pub(super) fn contribute<const N: usize>(
    values: [(&str, &str); N],
    from: Option<&str>,
    to: Option<&str>,
) -> impl Fn(EpisodeId) -> Call {
    let values =
        values.map(|(property, value)| (PropertyName(property.into()), Value(value.into())));
    let (from, to) = (from.map(date), to.map(date));
    move |episode| Call::Contribute {
        place: NODE,
        episode,
        values: values.clone().into(),
        from,
        to,
    }
}

/// Each property with what the caller saw and the right value.
pub(super) fn correct<const N: usize>(
    at: &str,
    values: [(&str, Option<&str>, &str); N],
    from: Option<&str>,
    to: Option<&str>,
) -> impl Fn(EpisodeId) -> Call {
    let at = instant(at);
    let values = values.map(|(property, saw, value)| {
        let corrected = Corrected {
            saw: saw.map(|saw| Value(saw.into())),
            value: Value(value.into()),
        };
        (PropertyName(property.into()), corrected)
    });
    let (from, to) = (from.map(date), to.map(date));
    move |episode| Call::Correct {
        place: NODE,
        episode,
        at,
        values: values.clone().into(),
        from,
        to,
    }
}

pub(super) fn retract<const N: usize>(
    at: &str,
    saw: [(&str, &str); N],
) -> impl Fn(EpisodeId) -> Call {
    let at = instant(at);
    let saw = saw.map(|(name, value)| (property(name), Value(value.into())));
    move |episode| Call::Retract {
        place: NODE,
        episode,
        at,
        saw: saw.clone().into(),
    }
}

/// Moves a date of `p`.
pub(super) fn move_date(at: &str, side: Side, saw: &str, to: &str) -> impl Fn(EpisodeId) -> Call {
    let (at, saw, to) = (instant(at), period(saw), date(to));
    move |episode| Call::MoveDate {
        place: NODE,
        episode,
        at,
        property: property("p"),
        side,
        saw,
        to,
    }
}

pub(super) fn end<const N: usize>(
    properties: [Property; N],
    at: &str,
) -> impl Fn(EpisodeId) -> Call {
    let at = date(at);
    move |episode| Call::End {
        place: NODE,
        episode,
        properties: properties.clone().into(),
        at,
    }
}

/// The same call about another place.
pub(super) fn at(other: Place, call: impl Fn(EpisodeId) -> Call) -> impl Fn(EpisodeId) -> Call {
    move |episode| {
        let mut call = call(episode);
        match &mut call {
            Call::Contribute { place, .. }
            | Call::Correct { place, .. }
            | Call::Retract { place, .. }
            | Call::MoveDate { place, .. }
            | Call::End { place, .. } => *place = other,
            Call::AddAlias { .. } | Call::RetractAlias { .. } | Call::Replace { .. } => {
                panic!("a call about a Node or an Edge of its own")
            }
        }
        call
    }
}

/// What a call that stores these gives.
pub(super) fn new<const N: usize>(said: [Said; N]) -> Result<Vec<NewStatement>, Refusal> {
    Ok(said
        .map(|said| NewStatement {
            place: said.place,
            body: said.body(),
        })
        .into())
}

#[test]
fn every_call_needs_an_episode_that_is_stored_and_not_retracted() {
    let gone = history([said("a"), said("a").retracted("2030-01-01")]);
    for episode in [EpisodeId(2), EpisodeId(9)] {
        // Each of them has another reason to be refused, which comes later.
        for call in [
            contribute([], Some("2024-03"), Some("2024-01"))(episode),
            correct("2024-03-01", [], Some("2024-03"), Some("2024-01"))(episode),
            retract("2024-03-01", [])(episode),
            move_date("2024-03-01", From, "2024", "2025")(episode),
            end([], "2024-03")(episode),
            Call::AddAlias {
                node: NodeId(1),
                episode,
                name: String::new(),
            },
        ] {
            assert_eq!(
                new_statements(&gone, &call),
                Err(Refusal::EpisodeGone),
                "{call:?}"
            );
        }
    }
}

#[test]
fn contribute_stores_each_value_over_the_dates_given() {
    assert_eq!(
        ask(
            &History::default(),
            contribute(
                [("q", "b"), ("p", "a")],
                Some("2024-03"),
                Some("2024-05-10")
            ),
        ),
        new([
            said("a").from("2024-03").to("2024-05-10"),
            said("b").property("q").from("2024-03").to("2024-05-10"),
        ])
    );
}

#[test]
fn contribute_refuses_no_time_and_then_no_values() {
    let none = History::default();
    for start in ["2024-03", "2024-03-01", "2024-04"] {
        assert_eq!(
            ask(&none, contribute([], Some(start), Some("2024-03"))),
            Err(Refusal::NoTime)
        );
    }
    assert_eq!(
        ask(&none, contribute([], Some("2024-02"), Some("2024-03"))),
        Err(Refusal::Nothing)
    );
}

#[test]
fn a_correction_with_a_start_at_or_after_its_end_is_refused() {
    let history = history([said("a")]);
    for start in ["2024-03", "2024-03-01", "2024-04"] {
        // What the caller saw is wrong too, and is checked later.
        let call = correct(
            "2024-03-01",
            [("p", Some("z"), "b")],
            Some(start),
            Some("2024-03"),
        );
        assert_eq!(ask(&history, call), Err(Refusal::NoTime));
    }
}

#[test]
fn correct_names_the_statements_behind_every_property_given() {
    let history = history([
        said("a").from("2024-01"),
        said("x").property("q").from("2024-02"),
        said("y").property("r"),
        said("b").from("2024-06"),
    ]);
    assert_eq!(
        ask(
            &history,
            correct(
                "2024-03-01",
                [("q", Some("x"), "w"), ("p", Some("a"), "c")],
                Some("2024-02"),
                None,
            ),
        ),
        new([
            corrects([1, 2], "c").from("2024-02"),
            corrects([1, 2], "w").property("q").from("2024-02"),
        ])
    );
}

#[test]
fn correct_is_refused_when_what_the_caller_saw_no_longer_holds() {
    let history = history([said("a").from("2024-03")]);
    let see = |at, saw| ask(&history, correct(at, [("p", saw, "b")], None, None));
    assert_eq!(see("2024-04-01", Some("z")), Err(Refusal::Changed));
    assert_eq!(see("2024-04-01", None), Err(Refusal::Changed));
    assert_eq!(see("2024-02-01", Some("a")), Err(Refusal::Changed));
    assert_eq!(see("2024-02-01", None), Err(Refusal::Nothing));
}

#[test]
fn correct_needs_one_property_that_reads_a_value() {
    let history = history([said("a")]);
    assert_eq!(
        ask(
            &history,
            correct(
                "2024-03-01",
                [("p", Some("a"), "b"), ("q", None, "c")],
                None,
                None
            ),
        ),
        new([corrects([1], "b"), corrects([1], "c").property("q")])
    );
    assert_eq!(
        ask(&history, correct("2024-03-01", [], None, None)),
        Err(Refusal::Nothing)
    );
}

#[test]
fn behind_a_reading_is_each_statement_of_its_value_that_meets_the_run() {
    let history = history([
        said("a").from("2024-01").to("2024-03"),
        // Outranked wherever it holds, and not covering the instant asked about.
        said("a").from("2024-04").to("2024-06").authority(-1),
        said("a").from("2024-03").to("2024-06"),
        // Another run of the same value, and another value.
        said("a").from("2024-08"),
        said("b").from("2024-02").to("2024-05").authority(-1),
        // Rejected at the instant.
        said("a").from("2024-01"),
        corrects([6], "c").from("2024-02").to("2024-02-02"),
        corrects([6], "b").from("2024-06").to("2024-08"),
    ]);
    assert_eq!(
        runs(&history, None),
        [
            run("a", Some("2024-01"), Some("2024-02")),
            run("c", Some("2024-02"), Some("2024-02-02")),
            run("a", Some("2024-02-02"), Some("2024-06")),
            run("b", Some("2024-06"), Some("2024-08")),
            run("a", Some("2024-08"), None),
        ]
    );
    assert_eq!(
        ask(&history, retract("2024-02-10", [("p", "a")])),
        new([retracts([1, 2, 3, 6])])
    );
}

#[test]
fn a_statement_rejected_at_the_instant_is_not_behind_the_reading() {
    let history = history([
        said("a"),
        corrects([1], "b").from("2024-03"),
        said("a").from("2024-01").authority(1),
    ]);
    assert_eq!(
        ask(&history, retract("2024-04-01", [("p", "a")])),
        new([retracts([3])])
    );
    assert_eq!(
        ask(&history, retract("2024-02-01", [("p", "a")])),
        new([retracts([1, 3])])
    );
}

#[test]
fn retract_names_what_is_behind_all_the_readings_in_one_statement() {
    let history = history([said("a"), said("x").property("q"), said("b")]);
    assert_eq!(
        ask(&history, retract("2024-03-01", [("p", "b"), ("q", "x")])),
        new([retracts([2, 3])])
    );
    assert_eq!(
        ask(&history, retract("2024-03-01", [("p", "a"), ("q", "x")])),
        Err(Refusal::Changed)
    );
    assert_eq!(
        ask(&history, retract("2024-03-01", [("r", "x")])),
        Err(Refusal::Changed)
    );
    assert_eq!(
        ask(&history, retract("2024-03-01", [])),
        Err(Refusal::Nothing)
    );
}

#[test]
fn a_call_reads_what_is_believed_now() {
    let history = history([said("a"), said("b").retracted("2030-01-01")]);
    assert_eq!(
        ask(&history, retract("2024-03-01", [("p", "a")])),
        new([retracts([1])])
    );
}

#[test]
fn a_correction_of_a_correction_takes_back_its_finer_end() {
    let first = history([said("a").from("2024-01-10").to("2024-03-15")]);
    let corrected = then(
        &first,
        0,
        correct("2024-02-01", [("p", Some("a"), "b")], None, None),
    );
    let again = then(
        &corrected,
        0,
        correct("2024-02-01", [("p", Some("b"), "b")], None, Some("2024-03")),
    );
    assert_eq!(
        runs(&again, None),
        [run("b", Some("2024-01-10"), Some("2024-03"))]
    );
}

#[test]
fn moving_a_date_is_refused_when_the_run_does_not_have_it() {
    let history = history([said("a").from("2024-03")]);
    for (at, side, saw) in [
        ("2024-02-01", From, "2024-03"),
        ("2024-04-01", To, "2024-06"),
        ("2024-04-01", From, "2024-02"),
        ("2024-04-01", From, "2024-03-01"),
    ] {
        assert_eq!(
            ask(&history, move_date(at, side, saw, "2024-02")),
            Err(Refusal::Changed),
            "{at} {side:?} {saw}"
        );
    }
    // Nothing is read until March, which is no date of a value there.
    assert_eq!(
        ask(&history, move_date("2024-02-01", To, "2024-03", "2024-04")),
        Err(Refusal::Changed)
    );
}

#[test]
fn moving_a_date_names_both_statements_that_meet_there() {
    let history = history([
        said("a").to("2024-03"),
        said("b").from("2024-03-01"),
        said("c").from("2024-02").authority(-1),
    ]);
    let names = || new([moves([(1, To), (2, From)], "2024-04")]);
    assert_eq!(
        ask(&history, move_date("2024-02-01", To, "2024-03", "2024-04")),
        names()
    );
    let call = move_date("2024-05-01", From, "2024-03-01", "2024-04");
    assert_eq!(ask(&history, &call), names());
    assert_eq!(
        runs(&then(&history, 0, call), None),
        [
            run("a", None, Some("2024-04")),
            run("b", Some("2024-04"), None),
        ]
    );
}

#[test]
fn moving_an_end_moves_the_start_of_the_next_value() {
    // `a` states no end. It reads until March only because `b` starts there.
    let history = history([said("a").from("2024-01"), said("b").from("2024-03")]);
    let call = move_date("2024-02-01", To, "2024-03", "2024-04");
    assert_eq!(ask(&history, &call), new([moves([(2, From)], "2024-04")]));
    assert_eq!(
        runs(&then(&history, 0, call), None),
        [
            run("a", Some("2024-01"), Some("2024-04")),
            run("b", Some("2024-04"), None),
        ]
    );
}

#[test]
fn moving_the_date_a_value_ended_moves_the_end_of_validity() {
    let history = history([said("a").from("2024-01"), ended("2024-03-15")]);
    let call = move_date("2024-02-01", To, "2024-03-15", "2024-04-02");
    assert_eq!(
        ask(&history, &call),
        new([moves([(2, From)], "2024-04-02")])
    );
    assert_eq!(
        runs(&then(&history, 0, call), None),
        [run("a", Some("2024-01"), Some("2024-04-02"))]
    );
}

#[test]
fn moving_a_date_names_a_statement_behind_the_reading_that_took_it_from_another() {
    let history = history([
        said("a").from("2024-01-10").reference("2024-01-10"),
        said("a").reference("2024-02-01"),
        // It took the date too, and is not behind the reading.
        corrects([1], "b")
            .from("2024-01")
            .to("2024-01-20")
            .authority(-1),
    ]);
    assert_eq!(
        ask(
            &history,
            move_date("2024-03-01", From, "2024-01-10", "2024-01-05")
        ),
        new([moves([(1, From), (2, From)], "2024-01-05")])
    );
}

#[test]
fn a_corrected_statement_moves_with_its_correction() {
    let january = history([said("a").from("2024-01")]);
    let corrected = then(
        &january,
        0,
        correct("2024-03-01", [("p", Some("a"), "b")], None, None),
    );
    let call = move_date("2024-03-01", From, "2024-01", "2024-02");
    assert_eq!(
        ask(&corrected, &call),
        new([moves([(1, From), (2, From)], "2024-02")])
    );
    assert_eq!(
        runs(&then(&corrected, 0, &call), None),
        [run("b", Some("2024-02"), None)]
    );

    // The first Correction starts in January only after step 4, so it goes with
    // the call and is not named.
    let again = then(
        &corrected,
        0,
        correct("2024-03-01", [("p", Some("b"), "c")], None, None),
    );
    assert_eq!(
        ask(&again, &call),
        new([moves([(1, From), (3, From)], "2024-02")])
    );
    assert_eq!(
        runs(&then(&again, 0, &call), None),
        [run("c", Some("2024-02"), None)]
    );
}

#[test]
fn a_statement_behind_the_reading_moves_even_if_a_correction_that_stays_rejects_its_date() {
    // The Correction rejects the second statement in March and not in June. If
    // that statement stayed, `a` would read from April, where the rejection
    // stops, and not from May.
    let history = history([
        said("a").from("2024-01-10").to("2024-03-01"),
        said("a").from("2024-03-01"),
        corrects([1, 2], "b").from("2024-02-01").to("2024-04-01"),
        said("a").from("2024-03-01"),
    ]);
    let call = move_date("2024-06-01", From, "2024-03-01", "2024-05-01");
    assert_eq!(
        ask(&history, &call),
        new([moves([(2, From), (4, From)], "2024-05-01")])
    );
    assert_eq!(
        runs(&then(&history, 0, call), None),
        [
            run("a", Some("2024-01-10"), Some("2024-02-01")),
            run("b", Some("2024-02-01"), Some("2024-04-01")),
            run("a", Some("2024-05-01"), None),
        ]
    );
}

#[test]
fn a_statement_corrected_from_another_date_does_not_move() {
    // The Correction starts in January, and rejects the second statement in
    // March, where the last one starts.
    let history = history([
        said("a").from("2024-01"),
        said("a").from("2024-03"),
        corrects([1, 2], "b"),
        said("c").from("2024-03"),
    ]);
    assert_eq!(
        ask(
            &history,
            move_date("2024-04-01", From, "2024-03", "2024-05")
        ),
        new([moves([(4, From)], "2024-05")])
    );
}

#[test]
fn a_corrected_statement_moves_with_a_correction_that_was_cut_to_its_date() {
    let history = history([
        said("a").from("2024-03"),
        corrects([1], "b").from("2024-01"),
        said("c").from("2024-03"),
    ]);
    assert_eq!(
        ask(
            &history,
            move_date("2024-04-01", From, "2024-03", "2024-05")
        ),
        new([moves([(1, From), (3, From)], "2024-05")])
    );
}

#[test]
fn a_retracted_statement_does_not_move() {
    let history = history([
        said("a").from("2024-01").authority(1),
        retracts([1]).authority(1),
        said("a").from("2024-01"),
    ]);
    let call = move_date("2024-03-01", From, "2024-01", "2024-02");
    assert_eq!(ask(&history, &call), new([moves([(3, From)], "2024-02")]));
    assert_eq!(
        runs(&then(&history, 0, call), None),
        [run("a", Some("2024-02"), None)]
    );
}

#[test]
fn a_statement_rejected_only_away_from_the_date_moves() {
    let history = history([
        said("a").from("2024-01").to("2024-03"),
        corrects([1], "c").from("2024-01-10").to("2024-01-20"),
        said("b").from("2024-03"),
    ]);
    assert_eq!(
        ask(
            &history,
            move_date("2024-04-01", From, "2024-03", "2024-02")
        ),
        new([moves([(1, To), (3, From)], "2024-02")])
    );
}

#[test]
fn a_correction_that_says_nothing_does_not_move() {
    let history = history([
        said("a").from("2024-03-05").to("2024-03-15"),
        said("c").from("2024-01").to("2024-03"),
        corrects([1], "a").to("2024-03"),
    ]);
    assert_eq!(
        ask(&history, move_date("2024-02-01", To, "2024-03", "2024-02")),
        new([moves([(2, To)], "2024-02")])
    );
}

#[test]
fn a_date_that_no_statement_in_effect_gives_cannot_be_moved() {
    // `a` starts in March only because the retracted Correction rejects it
    // until then.
    let history = history([
        said("a").from("2024-01"),
        corrects([1], "b").to("2024-03"),
        retracts([2]),
    ]);
    assert_eq!(runs(&history, None), [run("a", Some("2024-03"), None)]);
    assert_eq!(
        ask(
            &history,
            move_date("2024-04-01", From, "2024-03", "2024-02")
        ),
        Err(Refusal::Nothing)
    );
}

#[test]
fn moving_a_date_past_the_other_end_of_the_run_is_refused() {
    let held = history([said("a").from("2024-01").to("2024-03")]);
    for to in ["2024-01", "2023-12"] {
        assert_eq!(
            ask(&held, move_date("2024-02-01", To, "2024-03", to)),
            Err(Refusal::NoTime)
        );
    }
    // The only date named is that of the End, which would keep its time.
    let over = history([said("a").from("2024-01"), ended("2024-03")]);
    assert_eq!(
        ask(&over, move_date("2024-02-01", To, "2024-03", "2023-12")),
        Err(Refusal::NoTime)
    );
    // The run keeps some time here, and the second statement would not.
    let two = history([
        said("a").from("2024-01").to("2024-03"),
        said("a").from("2024-02").to("2024-03"),
    ]);
    assert_eq!(
        ask(&two, move_date("2024-02-01", To, "2024-03", "2024-02")),
        Err(Refusal::NoTime)
    );
}

#[test]
fn end_stores_one_for_each_property_that_goes_on_past_the_date() {
    let history = history([
        said("a").from("2024-01"),
        said("x").property("q"),
        said("y").property("r").from("2024-03"),
        said("z").property("s").to("2024-03"),
        said("u").property("t").to("2024-03"),
        said("v").property("t").from("2024-03"),
    ]);
    let named = ["t", "s", "r", "q", "p", "none"].map(property);
    assert_eq!(
        ask(&history, end(named, "2024-03")),
        new([ended("2024-03"), ended("2024-03").property("q")])
    );
    for none in [property("r"), property("s"), property("t"), Property::Holds] {
        assert_eq!(ask(&history, end([none], "2024-03")), Err(Refusal::Nothing));
    }
}
