use super::*;

#[test]
fn a_correction_to_a_vaguer_start_takes_back_the_finer_one() {
    for day in ["2024-03-01", "2024-03-15"] {
        assert_eq!(
            reads([said("a").from(day), corrects([1], "a").from("2024-03")]),
            [run("a", Some("2024-03"), None)]
        );
    }
}

#[test]
fn a_correction_applies_only_where_what_it_names_did() {
    assert_eq!(
        reads([
            said("a").from("2024-04-15"),
            corrects([1], "a").from("2024-03"),
        ]),
        [run("a", Some("2024-04-15"), None)]
    );
    // From the earliest start to the latest end, with the gap between them.
    assert_eq!(
        reads([
            said("a").from("2024-01").to("2024-02"),
            said("a").from("2024-03").to("2024-04"),
            corrects([1, 2], "b"),
        ]),
        [run("b", Some("2024-01"), Some("2024-04"))]
    );
    assert_eq!(
        reads([
            said("a").from("2024-01").to("2024-02"),
            said("a").to("2024-01"),
            said("a").from("2024-03"),
            corrects([1, 2, 3], "b"),
        ]),
        [run("b", None, None)],
        "one of them is open on each side"
    );
    assert_eq!(
        reads([
            said("a").from("2024-01").to("2024-04"),
            corrects([1], "b").from("2024-02").to("2024-06"),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-02")),
            run("b", Some("2024-02"), Some("2024-04")),
        ]
    );
}

#[test]
fn a_correction_takes_the_finest_of_the_dates_that_cut_it_together() {
    assert_eq!(
        reads([
            said("a").from("2024-03").to("2024-06-01"),
            said("a").from("2024-03-01").to("2024-06"),
            corrects([1, 2], "b"),
        ]),
        [run("b", Some("2024-03-01"), Some("2024-06-01"))]
    );
}

#[test]
fn a_correction_that_names_nothing_of_its_property_keeps_its_dates() {
    let corrected = [run("b", Some("2024-03"), None)];
    assert_eq!(reads([corrects([9], "b").from("2024-03")]), corrected);
    assert_eq!(
        reads([
            said("a").from("2024-05").property("q"),
            corrects([1], "b").from("2024-03"),
        ]),
        corrected
    );
}

#[test]
fn a_correction_rejects_only_its_own_property() {
    let history = history([
        said("a"),
        said("a").property("q"),
        corrects([1, 2], "b").from("2024-03"),
    ]);
    assert_eq!(
        belief(&history, NODE, None).properties,
        BTreeMap::from([
            (
                property("p"),
                vec![
                    run("a", None, Some("2024-03")),
                    run("b", Some("2024-03"), None),
                ]
            ),
            (property("q"), vec![run("a", None, None)]),
        ])
    );
}

#[test]
fn a_correction_rejects_over_the_time_it_states() {
    assert_eq!(
        reads([
            said("a").from("2024-01"),
            corrects([1], "b").from("2024-03").to("2024-05"),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-03")),
            run("b", Some("2024-03"), Some("2024-05")),
            run("a", Some("2024-05"), None),
        ]
    );
}

#[test]
fn a_correction_rejects_only_what_does_not_rank_above_it() {
    assert_eq!(
        reads([
            said("a").from("2024-01").to("2024-03").authority(1),
            corrects([1], "b"),
        ]),
        [run("a", Some("2024-01"), Some("2024-03"))]
    );
    assert_eq!(
        reads([
            said("a").reference("2024-06-10"),
            corrects([1], "b").reference("2024-06-09"),
        ]),
        [run("a", None, None)]
    );
}

#[test]
fn a_rejected_correction_still_rejects() {
    assert_eq!(
        reads([
            said("a").from("2024-03-15"),
            corrects([1], "b"),
            retracts([2]),
        ]),
        []
    );
    // Its dates are the only ones where the reading changes.
    assert_eq!(
        reads([
            said("a").from("2024-01"),
            corrects([1], "b").from("2024-03").to("2024-05"),
            retracts([2]),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-03")),
            run("a", Some("2024-05"), None),
        ]
    );
}

#[test]
fn a_correction_ends_a_run_at_its_start_and_starts_one_at_its_end() {
    // The days of `b` meet the months of the Correction, and each run keeps the
    // date of its own side.
    assert_eq!(
        reads([
            said("b").from("2024-03-01").to("2024-05-01"),
            said("a").from("2024-01"),
            corrects([2], "c").from("2024-03").to("2024-05"),
            retracts([3]),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-03")),
            run("b", Some("2024-03-01"), Some("2024-05-01")),
            run("a", Some("2024-05"), None),
        ]
    );
}

/// No call stores a Contribution with no time.
#[test]
fn a_named_statement_with_no_time_cuts_nothing() {
    assert_eq!(
        reads([
            said("a").from("2024-03").to("2024-02"),
            corrects([1], "b").from("2024-01"),
        ]),
        [run("b", Some("2024-01"), None)]
    );
}

#[test]
fn a_correction_left_with_no_time_dates_no_end() {
    // Its stated end counts as a start only.
    assert_eq!(
        reads([
            said("a").from("2024-03-05").to("2024-03-15"),
            said("c").from("2024-01").to("2024-03"),
            corrects([1], "a").to("2024-03-01"),
        ]),
        [
            run("c", Some("2024-01"), Some("2024-03")),
            run("a", Some("2024-03-05"), Some("2024-03-15")),
        ]
    );
}

#[test]
fn a_correction_to_a_vaguer_end_takes_back_the_finer_one() {
    for value in ["a", "b"] {
        assert_eq!(
            reads([
                said("a").to("2024-03-15"),
                corrects([1], value).to("2024-03"),
            ]),
            [run(value, None, Some("2024-03"))]
        );
    }
}

#[test]
fn an_end_outside_the_corrected_one_is_not_taken_back() {
    let story = |value| {
        reads([
            said("a").to("2024-04-15"),
            corrects([1], value).to("2024-03"),
        ])
    };
    assert_eq!(story("a"), [run("a", None, Some("2024-04-15"))]);
    assert_eq!(
        story("b"),
        [
            run("b", None, Some("2024-03")),
            run("a", Some("2024-03"), Some("2024-04-15")),
        ]
    );
}

#[test]
fn a_finer_end_is_the_one_a_correction_has_after_it_is_cut() {
    assert_eq!(
        reads([
            said("a").from("2024-01-10").to("2024-03-15"),
            corrects([1], "b"),
            corrects([2], "b").to("2024-03"),
        ]),
        [run("b", Some("2024-01-10"), Some("2024-03"))]
    );
}

#[test]
fn a_correction_takes_back_an_earlier_end_of_validity_that_does_not_rank_above_it() {
    let first = || said("a").from("2024-01-10");
    let corrected = || corrects([1], "a").to("2024-03");
    let until = |end| [run("a", Some("2024-01-10"), Some(end))];
    assert_eq!(
        reads([first(), ended("2024-03-15"), corrected()]),
        until("2024-03")
    );
    assert_eq!(
        reads([first(), corrected(), ended("2024-03-15")]),
        until("2024-03-15"),
        "the End is later"
    );
    assert_eq!(
        reads([first(), ended("2024-03-15").authority(1), corrected()]),
        until("2024-03-15"),
        "the End ranks above the Correction"
    );
    assert_eq!(
        reads([
            first().reference("2024-01-10"),
            corrected(),
            ended("2024-03-15").reference("2024-04-01"),
        ]),
        until("2024-03-15"),
        "the End is later and ranks below the Correction"
    );
    assert_eq!(
        reads([first(), ended("2024-04-15"), corrected()]),
        until("2024-04-15"),
        "the End is not inside the Correction's"
    );
}

#[test]
fn an_end_below_what_is_corrected_is_no_finer_end_of_it() {
    assert_eq!(
        reads([
            said("a").from("2024-01-10").authority(1),
            ended("2024-03-15"),
            corrects([1], "a").to("2024-03").authority(1),
        ]),
        [run("a", Some("2024-01-10"), None)]
    );
}

#[test]
fn a_rejection_goes_on_to_the_latest_finer_end() {
    // The End gives way to `b`, and `a` must not come back after it.
    assert_eq!(
        reads([
            said("a").from("2024-01-10").to("2024-03-20"),
            said("b").from("2024-03-17").to("2024-03-18"),
            ended("2024-03-15"),
            corrects([1], "a").to("2024-03"),
        ]),
        [
            run("a", Some("2024-01-10"), Some("2024-03")),
            run("b", Some("2024-03-17"), Some("2024-03-18")),
        ]
    );
}

#[test]
fn a_correction_with_no_instant_in_common_with_what_it_names_takes_nothing_back() {
    assert_eq!(
        reads([
            said("a").from("2024-03-05").to("2024-03-15"),
            corrects([1], "a").to("2024-03"),
        ]),
        [run("a", Some("2024-03-05"), Some("2024-03-15"))]
    );
}

#[test]
fn a_repeat_can_start_where_a_rejection_stops_at_an_end_it_leaves_out() {
    // The repeat's base leaves the End out and reads the first statement again
    // from 15 March, a date that only the End states.
    assert_eq!(
        reads([
            said("a").from("2024-01-10"),
            ended("2024-03-15"),
            corrects([1], "a").to("2024-03"),
            said("a").reference("2024-04-01").authority(1),
        ]),
        [
            run("a", Some("2024-01-10"), Some("2024-03")),
            run("a", Some("2024-03-15"), None),
        ]
    );
}

#[test]
fn a_repeat_ends_at_the_finest_end_where_a_rejection_stops() {
    // In the repeat's base, `a` reads from March until `b` comes back on the
    // 15th, where two Ends start that the base leaves out.
    assert_eq!(
        reads([
            said("a").from("2024-01"),
            said("b").from("2024-01-10"),
            ended("2024-03-15T00:00:00Z"),
            ended("2024-03-15"),
            corrects([2], "c").to("2024-03"),
            said("a").reference("2024-03-05").authority(1),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-01-10")),
            run("c", Some("2024-01-10"), Some("2024-03")),
            run("a", Some("2024-03"), Some("2024-03-15T00:00:00Z")),
        ]
    );
}

#[test]
fn a_finer_end_where_the_rejection_goes_on_dates_no_repeat() {
    // The rejection of `b` goes on to 20 March, so what ends the repeat on the
    // 15th is the day of `d`, and not the End that its base leaves out.
    assert_eq!(
        reads([
            said("a").from("2024-01"),
            said("b").from("2024-01-10").to("2024-03-20"),
            ended("2024-03-15T00:00:00Z"),
            corrects([2], "c").to("2024-03"),
            said("d").from("2024-03-15"),
            said("a").reference("2024-03-05").authority(1),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-01-10")),
            run("c", Some("2024-01-10"), Some("2024-03")),
            run("a", Some("2024-03"), Some("2024-03-15")),
            run("d", Some("2024-03-15T00:00:00Z"), None),
        ]
    );
}

/// The known limit of #811.
#[test]
fn a_repeat_of_a_corrected_value_is_open() {
    assert_eq!(
        reads([
            said("a")
                .from("2024-01-10")
                .to("2024-03-15")
                .reference("2024-01-10"),
            said("a").reference("2024-02-01"),
            corrects([1, 2], "a").to("2024-03"),
        ]),
        [run("a", None, None)]
    );
}

#[test]
fn a_correction_is_not_narrowed_by_what_it_names() {
    // The first statement ranks higher, so it is not rejected.
    assert_eq!(
        reads([
            said("a").from("2024-03-15").authority(1),
            corrects([1], "a").from("2024-03"),
        ]),
        [run("a", Some("2024-03"), None)]
    );
}

#[test]
fn a_correction_rejects_from_its_date_as_another_statement_narrowed_it() {
    assert_eq!(
        reads([
            said("a").from("2024-03-15"),
            said("b").from("2024-01"),
            corrects([2], "a").from("2024-03"),
        ]),
        [
            run("b", Some("2024-01"), Some("2024-03-15")),
            run("a", Some("2024-03-15"), None),
        ]
    );
}

#[test]
fn a_moved_correction_rejects_from_where_it_was_moved() {
    assert_eq!(
        reads([
            said("a").from("2024-01"),
            corrects([1], "b"),
            moves([(2, Side::From)], "2024-02"),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-02")),
            run("b", Some("2024-02"), None),
        ]
    );
}

#[test]
fn a_date_rejected_only_elsewhere_still_narrows() {
    // The Correction rejects the second statement from May, not at its start.
    assert_eq!(
        reads([
            said("a").from("2024-03"),
            said("a").from("2024-03-15"),
            corrects([2], "b").from("2024-05").to("2024-06"),
        ]),
        [
            run("a", Some("2024-03-15"), Some("2024-05")),
            run("b", Some("2024-05"), Some("2024-06")),
            run("a", Some("2024-06"), None),
        ]
    );
}

#[test]
fn step_3_asks_about_a_rejection_up_to_the_finer_end_then_held() {
    // The Correction's rejection of the first statement goes on to 15 March,
    // so that end is rejected and the last statement keeps its month.
    assert_eq!(
        reads([
            said("a").from("2024-01").to("2024-03-15"),
            corrects([1], "b").to("2024-03"),
            said("a").from("2024-02").to("2024-03"),
        ]),
        [
            run("b", Some("2024-01"), Some("2024-02")),
            run("a", Some("2024-02"), Some("2024-03")),
        ]
    );
}
