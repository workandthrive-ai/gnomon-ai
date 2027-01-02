use super::*;

#[test]
fn a_value_stops_at_the_date_it_ended() {
    assert_eq!(
        reads([said("a").from("2024-01-10"), ended("2024-03-15")]),
        [run("a", Some("2024-01-10"), Some("2024-03-15"))]
    );
    assert_eq!(
        reads([said("a").from("2024-01-10"), ended("2024-03")]),
        [run("a", Some("2024-01-10"), Some("2024-03"))]
    );
}

#[test]
fn an_end_lasts_until_the_reading_would_have_changed_anyway() {
    assert_eq!(
        reads([
            said("a").from("2024-01"),
            said("b").from("2024-06"),
            ended("2024-03"),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-03")),
            run("b", Some("2024-06"), None),
        ]
    );
}

#[test]
fn an_end_where_nothing_was_read_lasts_until_a_value_starts() {
    assert_eq!(
        reads([said("a").from("2024-06"), ended("2024-03")]),
        [run("a", Some("2024-06"), None)]
    );
}

#[test]
fn an_end_hides_what_ranks_below_it_and_nothing_above() {
    let first = || said("a").from("2024-01");
    assert_eq!(
        reads([
            first(),
            ended("2024-03").authority(1),
            said("b").from("2024-04"),
        ]),
        [run("a", Some("2024-01"), Some("2024-03"))]
    );
    assert_eq!(
        reads([first().authority(1), ended("2024-03")]),
        [run("a", Some("2024-01"), None)]
    );
}

#[test]
fn an_end_is_of_one_property() {
    assert_eq!(
        reads([said("a"), ended("2024-03").property("q")]),
        [run("a", None, None)]
    );
}

#[test]
fn a_repeat_looks_past_an_end_of_lower_authority_only() {
    let story = |authority| {
        reads([
            said("a").from("2024-01-10"),
            ended("2024-03"),
            said("a").reference("2024-05-01").authority(authority),
        ])
    };
    // The End, left out of the base, does not stop `a` from holding in May.
    assert_eq!(story(1), [run("a", Some("2024-01-10"), None)]);
    // This one is no repeat, and its open end is hidden by the End.
    assert_eq!(story(0), [run("a", None, Some("2024-03"))]);
}

#[test]
fn a_repeat_leaves_out_only_the_ends_of_lower_authority() {
    assert_eq!(
        reads([
            said("a").from("2024-01-10").reference("2024-01-10"),
            ended("2024-02-10").reference("2024-01-11"),
            ended("2024-03").reference("2024-01-12").authority(1),
            said("a").reference("2024-02-20").authority(1),
        ]),
        [run("a", Some("2024-01-10"), Some("2024-03"))]
    );
}

#[test]
fn a_repeat_takes_its_end_from_an_end_of_equal_authority() {
    // The repeat ranks above the End, so an open end would read past it.
    assert_eq!(
        reads([
            said("a").from("2024-01-10").reference("2024-01-10"),
            ended("2024-03-15").reference("2024-01-15"),
            said("a").reference("2024-02-01"),
        ]),
        [run("a", Some("2024-01-10"), Some("2024-03-15"))]
    );
}

#[test]
fn a_date_of_an_end_neither_narrows_nor_is_narrowed() {
    assert_eq!(
        reads([said("a").from("2024-03").to("2024-05"), ended("2024-03-15")]),
        [run("a", Some("2024-03"), Some("2024-03-15"))]
    );
    // Two Ends, and the vaguer one ranks higher.
    assert_eq!(
        reads([
            said("a").from("2024-01"),
            ended("2024-03-15"),
            ended("2024-03")
        ]),
        [run("a", Some("2024-01"), Some("2024-03"))]
    );
}

/// `a`, then `b` from May, and the End that stops `a` on 1 March.
fn ended_before_b() -> [Said; 3] {
    [
        said("a").from("2024-01"),
        said("b").from("2024-05"),
        ended("2024-03-01"),
    ]
}

#[test]
fn a_repeat_looks_at_an_end_as_it_was_before_a_later_correction() {
    // In belief the End hides everything from March on, because `b` is rejected.
    // When `b` was repeated it lasted until May.
    let after = [said("b"), corrects([2, 4], "c")];
    assert_eq!(
        reads(ended_before_b().into_iter().chain(after)),
        [
            run("a", Some("2024-01"), Some("2024-03-01")),
            run("c", Some("2024-05"), None),
        ]
    );
}

#[test]
fn an_end_lasts_in_belief_past_a_value_that_is_later_retracted() {
    assert_eq!(
        reads(ended_before_b().into_iter().chain([retracts([2])])),
        [run("a", Some("2024-01"), Some("2024-03-01"))]
    );
}

#[test]
fn a_repeat_looks_at_an_end_with_every_rejection_made_before_the_repeat() {
    // `b` was retracted after the End and before the repeat. So the End did not
    // stop in May, and it hid the first `c`, which ranks below it.
    let after = [
        said("c")
            .from("2024-05-10")
            .reference("2024-06-02T12:00:00Z"),
        retracts([2]),
        said("c").reference("2024-07-01"),
        // A rejection after the repeat changes nothing for it.
        retracts([1]),
    ];
    assert_eq!(
        reads(ended_before_b().into_iter().chain(after)),
        [run("c", None, None)]
    );
}
