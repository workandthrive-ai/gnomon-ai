use Side::{From, To};
use gnomon_model::statement::{Call, NewStatement, Refusal};

use super::call::{ask, at, contribute, correct, end, move_date, retract, then};
use super::*;

/// The Statements stored in the order given, all about [`EDGE`].
fn of_edge(said: impl IntoIterator<Item = Said>) -> History {
    history(said.into_iter().map(|said| said.about(EDGE)))
}

/// What `p` of the Edge reads now.
fn reads_on_edge(said: impl IntoIterator<Item = Said>) -> Vec<Run> {
    belief(&of_edge(said), EDGE, None)
        .properties
        .remove(&property("p"))
        .unwrap_or_default()
}

#[test]
fn an_edge_reads_no_property_where_it_does_not_hold() {
    let history = of_edge([held().from("2024-02").to("2024-06"), said("a")]);
    assert_eq!(
        belief(&history, EDGE, None).properties,
        BTreeMap::from([
            (
                property("p"),
                vec![run("a", Some("2024-02"), Some("2024-06"))]
            ),
            (
                Property::Holds,
                vec![run("true", Some("2024-02"), Some("2024-06"))]
            ),
        ])
    );
}

#[test]
fn an_edge_that_never_holds_reads_nothing() {
    assert_eq!(belief(&of_edge([said("a")]), EDGE, None), Belief::default());
    assert_eq!(
        belief(&of_edge([said("a"), held(), retracts([2])]), EDGE, None),
        Belief::default()
    );
}

#[test]
fn whether_an_edge_holds_can_be_stated_after_its_property() {
    assert_eq!(
        reads_on_edge([said("a"), held().from("2024-02")]),
        [run("a", Some("2024-02"), None)]
    );
}

#[test]
fn a_time_when_the_edge_does_not_hold_cuts_a_run_in_two() {
    assert_eq!(
        reads_on_edge([
            held().from("2024-01").to("2024-03"),
            held().from("2024-05"),
            said("a").from("2024-02"),
        ]),
        [
            run("a", Some("2024-02"), Some("2024-03")),
            run("a", Some("2024-05"), None),
        ]
    );
    // Two statements that it holds, one from where the other stops, cut nothing.
    assert_eq!(
        reads_on_edge([
            held().from("2024-01").to("2024-03"),
            held().from("2024-03"),
            said("a").from("2024-02"),
        ]),
        [run("a", Some("2024-02"), None)]
    );
}

#[test]
fn a_run_takes_the_finest_date_of_the_property_and_of_whether_the_edge_holds() {
    let both = [run("a", Some("2024-02-01"), Some("2024-06-01"))];
    assert_eq!(
        reads_on_edge([
            held().from("2024-02-01").to("2024-06"),
            said("a").from("2024-02").to("2024-06-01"),
        ]),
        both
    );
    assert_eq!(
        reads_on_edge([
            held().from("2024-02").to("2024-06-01"),
            said("a").from("2024-02-01").to("2024-06"),
        ]),
        both
    );
    // A rejected date gives no precision here either.
    assert_eq!(
        reads_on_edge([
            held().from("2024-02"),
            held().from("2024-02-01").to("2024-03"),
            said("a"),
            retracts([2]),
        ]),
        [run("a", Some("2024-02"), None)]
    );
}

#[test]
fn a_run_takes_the_date_where_a_correction_stops_rejecting_that_the_edge_held() {
    // The Correction is retracted, and still rejects the first until March.
    assert_eq!(
        reads_on_edge([
            held().from("2024-01"),
            corrects([1], "true").holds().to("2024-03"),
            said("a"),
            retracts([2]),
        ]),
        [run("a", Some("2024-03"), None)]
    );
}

/// Shows the dates that a repeat of `a` took. It has Authority 1, `b` reads
/// everywhere else, and the Edge is at last said to hold from 2023.
fn repeat_of_a(before: impl IntoIterator<Item = Said>) -> Vec<Run> {
    let after = [
        said("a").reference("2024-05-01").authority(1),
        said("b"),
        held().from("2023").authority(2),
    ];
    reads_on_edge(before.into_iter().chain(after))
}

#[test]
fn a_repeat_takes_the_dates_over_which_the_edge_held() {
    assert_eq!(
        repeat_of_a([held().from("2024-01-10").to("2024-06-01"), said("a")]),
        [
            run("b", Some("2023"), Some("2024-01-10")),
            run("a", Some("2024-01-10"), Some("2024-06-01")),
            run("b", Some("2024-06-01"), None),
        ]
    );
}

#[test]
fn a_repeat_repeats_nothing_where_the_edge_was_not_yet_said_to_hold() {
    // It held only later in stored order, so the repeat is open.
    assert_eq!(repeat_of_a([said("a")]), [run("a", Some("2023"), None)]);
    assert_eq!(
        repeat_of_a([held().from("2024-01-10").to("2024-05-01"), said("a")]),
        [run("a", Some("2023"), None)]
    );
}

#[test]
fn a_repeat_looks_past_an_end_of_the_edge_of_lower_authority_only() {
    let story = |authority| {
        repeat_of_a([
            held().from("2024-01-10"),
            ended("2024-03").holds().authority(authority),
            said("a"),
        ])
    };
    assert_eq!(
        story(0),
        [
            run("b", Some("2023"), Some("2024-01-10")),
            run("a", Some("2024-01-10"), None),
        ]
    );
    assert_eq!(story(1), [run("a", Some("2023"), None)]);
}

#[test]
fn a_repeat_starts_where_a_correction_took_back_the_end_of_the_edge() {
    // The Correction rejects the first statement until the End's 15 March. The
    // repeat's base leaves the End out, so there the Edge holds again.
    assert_eq!(
        repeat_of_a([
            held().from("2024-01-10"),
            ended("2024-03-15").holds(),
            corrects([1], "true").holds().to("2024-03"),
            said("a"),
        ]),
        [
            run("b", Some("2023"), Some("2024-03-15")),
            run("a", Some("2024-03-15"), None),
        ]
    );
}

#[test]
fn an_end_of_a_property_lasts_until_the_edge_stops_holding() {
    assert_eq!(
        reads_on_edge([
            held().from("2024-01").to("2024-04"),
            held().from("2024-06"),
            said("a"),
            ended("2024-03"),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-03")),
            run("a", Some("2024-06"), None),
        ]
    );
}

#[test]
fn whether_an_edge_holds_is_read_at_the_same_known_at() {
    let history = of_edge([
        held().from("2024-02").recorded("2024-06-10"),
        said("a").recorded("2024-06-10"),
        ended("2024-04").holds().recorded("2024-06-20"),
    ]);
    let at = |known_at| {
        belief(&history, EDGE, Some(instant(known_at)))
            .properties
            .remove(&property("p"))
    };
    assert_eq!(
        at("2024-06-19"),
        Some(vec![run("a", Some("2024-02"), None)])
    );
    assert_eq!(
        at("2024-06-20"),
        Some(vec![run("a", Some("2024-02"), Some("2024-04"))])
    );
}

/// What a call that stores these about the Edge gives.
fn new<const N: usize>(said: [Said; N]) -> Result<Vec<NewStatement>, Refusal> {
    super::call::new(said.map(|said| said.about(EDGE)))
}

#[test]
fn contribute_says_last_that_the_edge_holds() {
    let none = History::default();
    let call = contribute([("q", "b"), ("p", "a")], Some("2024-03"), Some("2024-05"));
    assert_eq!(
        ask(&none, at(EDGE, call)),
        new([
            said("a").from("2024-03").to("2024-05"),
            said("b").property("q").from("2024-03").to("2024-05"),
            held().from("2024-03").to("2024-05"),
        ])
    );
    assert_eq!(
        ask(&none, at(EDGE, contribute([], None, None))),
        new([held()])
    );
    assert_eq!(
        ask(
            &none,
            at(EDGE, contribute([], Some("2024-03"), Some("2024-03")))
        ),
        Err(Refusal::NoTime)
    );
}

#[test]
fn correct_names_and_corrects_that_the_edge_holds_too() {
    let history = of_edge([held().from("2024-01"), said("a"), said("x").property("q")]);
    let call = correct("2024-03-01", [("p", Some("a"), "c")], Some("2024-02"), None);
    assert_eq!(
        ask(&history, at(EDGE, call)),
        new([
            corrects([1, 2], "c").from("2024-02"),
            corrects([1, 2], "true").holds().from("2024-02"),
        ])
    );
    // With no value it corrects when the Edge held.
    let call = correct("2024-03-01", [], Some("2024-02"), None);
    assert_eq!(
        ask(&history, at(EDGE, call)),
        new([corrects([1], "true").holds().from("2024-02")])
    );
    // A property that reads nothing is enough, unlike on a Node.
    let call = correct("2024-03-01", [("r", None, "c")], None, None);
    assert_eq!(
        ask(&history, at(EDGE, call)),
        new([
            corrects([1], "c").property("r"),
            corrects([1], "true").holds(),
        ])
    );
}

#[test]
fn correct_is_refused_where_the_edge_does_not_hold_or_reads_another_value() {
    let history = of_edge([held().from("2024-02"), said("a")]);
    let see = |instant, saw| {
        let call = correct(instant, [("p", saw, "b")], None, None);
        ask(&history, at(EDGE, call))
    };
    assert_eq!(see("2024-01-01", None), Err(Refusal::Changed));
    assert_eq!(see("2024-01-01", Some("a")), Err(Refusal::Changed));
    assert_eq!(see("2024-03-01", Some("z")), Err(Refusal::Changed));
    assert_eq!(
        ask(&history, at(EDGE, correct("2024-01-01", [], None, None))),
        Err(Refusal::Changed)
    );
}

#[test]
fn a_correction_of_when_an_edge_held_takes_its_properties_along() {
    let before = then(
        &History::default(),
        0,
        at(EDGE, contribute([("p", "a")], Some("2024-03-15"), None)),
    );
    let call = correct("2024-04-01", [("p", Some("a"), "a")], Some("2024-03"), None);
    let after = then(&before, 0, at(EDGE, call));
    assert_eq!(
        belief(&after, EDGE, None).properties,
        BTreeMap::from([
            (property("p"), vec![run("a", Some("2024-03"), None)]),
            (Property::Holds, vec![run("true", Some("2024-03"), None)]),
        ])
    );
}

#[test]
fn a_statement_is_behind_a_reading_only_if_it_meets_the_run_while_the_edge_held() {
    let history = of_edge([
        held().from("2024-01").to("2024-03"),
        held().from("2024-05"),
        said("a").from("2024-01").to("2024-04"),
        said("a").from("2024-04"),
    ]);
    assert_eq!(
        ask(&history, at(EDGE, retract("2024-02-01", [("p", "a")]))),
        new([retracts([3])])
    );
    assert_eq!(
        ask(&history, at(EDGE, retract("2024-03-10", [("p", "a")]))),
        Err(Refusal::Changed)
    );
}

#[test]
fn that_an_edge_holds_can_be_retracted() {
    let history = of_edge([held().from("2024-01"), said("a")]);
    let call = |at: &str| {
        let at = instant(at);
        move |episode| Call::Retract {
            place: EDGE,
            episode,
            at,
            saw: BTreeMap::from([(Property::Holds, Value::held())]),
        }
    };
    assert_eq!(ask(&history, call("2024-02-01")), new([retracts([1])]));
    assert_eq!(ask(&history, call("2023-12-01")), Err(Refusal::Changed));
    assert_eq!(
        belief(&then(&history, 0, call("2024-02-01")), EDGE, None),
        Belief::default()
    );
}

#[test]
fn ending_an_edge_names_whether_it_holds() {
    let history = of_edge([held().from("2024-01").to("2024-06"), said("a")]);
    let both = || [Property::Holds, property("p")];
    assert_eq!(
        ask(&history, at(EDGE, end(both(), "2024-03"))),
        new([ended("2024-03"), ended("2024-03").holds()])
    );
    // Both stop there already, the property because the Edge does.
    assert_eq!(
        ask(&history, at(EDGE, end(both(), "2024-06"))),
        Err(Refusal::Nothing)
    );
}

#[test]
fn a_date_that_a_property_has_from_the_edge_cannot_be_moved_on_the_property() {
    let history = of_edge([held().from("2024-02"), said("a").from("2024-01")]);
    let call = |saw| at(EDGE, move_date("2024-03-01", From, saw, "2024-04"));
    assert_eq!(ask(&history, call("2024-02")), Err(Refusal::Nothing));
    // Its own date is not read, because the Edge does not hold yet.
    assert_eq!(ask(&history, call("2024-01")), Err(Refusal::Changed));
}

#[test]
fn a_repeat_moves_with_the_date_it_took_from_the_edge() {
    let history = of_edge([
        held().from("2024-01").to("2024-06"),
        said("a").reference("2024-02-01"),
        said("a").reference("2024-02-02"),
    ]);
    assert_eq!(
        ask(
            &history,
            at(EDGE, move_date("2024-03-01", To, "2024-06", "2024-05"))
        ),
        new([moves([(3, To)], "2024-05")])
    );
}

#[test]
fn a_repeat_keeps_the_dates_over_which_the_edge_was_then_said_to_hold() {
    assert_eq!(
        reads_on_edge([
            held().from("2024-01-10").to("2024-06-01"),
            said("a"),
            said("a").reference("2024-05-01").authority(1),
            said("b"),
            held().from("2023").authority(2),
            retracts([1]),
        ]),
        [
            run("b", Some("2023"), Some("2024-01-10")),
            run("a", Some("2024-01-10"), Some("2024-06-01")),
            run("b", Some("2024-06-01"), None),
        ]
    );
}

#[test]
fn a_repeat_looks_at_an_end_of_the_edge_as_it_was_before_a_later_retraction() {
    // In belief the End has no end, because neither time that the Edge held is
    // left. When `a` was repeated it lasted until April.
    assert_eq!(
        reads_on_edge([
            held().from("2024-01").to("2024-04"),
            held().from("2024-06"),
            ended("2024-03").holds(),
            said("a"),
            said("a").reference("2024-07-01").authority(1),
            said("b"),
            held().from("2023").authority(2),
            retracts([1, 2]),
        ]),
        [
            run("b", Some("2023"), Some("2024-06")),
            run("a", Some("2024-06"), None),
        ]
    );
}

#[test]
fn a_later_correction_of_when_the_edge_held_dates_no_run_that_a_repeat_looks_at() {
    // As for a Correction of the property itself.
    assert_eq!(
        reads_on_edge([
            held(),
            said("a"),
            said("b").from("2024-01").to("2024-03"),
            said("a").reference("2024-05-01"),
            corrects([1], "true").holds().from("2024-03-01"),
            retracts([5]),
            held().from("2023").authority(1),
        ]),
        [
            run("a", None, Some("2024-01")),
            run("b", Some("2024-01"), Some("2024-03-01")),
            run("a", Some("2024-03"), None),
        ]
    );
}
