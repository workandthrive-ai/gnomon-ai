use super::*;

#[test]
fn a_retraction_rejects_what_it_names_at_every_instant() {
    assert_eq!(reads([said("a").from("2024-03"), retracts([1])]), []);
}

#[test]
fn a_retraction_brings_back_the_value_that_was_outranked() {
    assert_eq!(
        reads([said("a").from("2024-01"), said("b"), retracts([2])]),
        [run("a", Some("2024-01"), None)]
    );
}

#[test]
fn a_retraction_rejects_only_what_does_not_rank_above_it() {
    let held = [run("a", None, None)];
    assert_eq!(reads([said("a").authority(1), retracts([1])]), held);
    assert_eq!(
        reads([
            said("a").reference("2024-06-10"),
            retracts([1]).reference("2024-06-09"),
        ]),
        held
    );
    assert_eq!(
        reads([said("a").authority(1), retracts([1]).authority(1)]),
        []
    );
}

#[test]
fn a_retraction_counts_from_its_recorded_time_until_its_episode_is_retracted() {
    let history = history([
        said("a").recorded("2024-06-01"),
        retracts([1]).recorded("2024-06-10").retracted("2024-06-20"),
    ]);
    let held = [run("a", None, None)];
    assert_eq!(
        runs(&history, Some("2024-06-09T23:59:59.999999Z")),
        held,
        "before the Retraction"
    );
    assert_eq!(runs(&history, Some("2024-06-10")), []);
    assert_eq!(runs(&history, None), held, "after its Episode Retraction");
}

#[test]
fn a_rejected_date_gives_no_precision_to_a_run() {
    assert_eq!(
        reads([
            said("a").from("2024-03").to("2024-06"),
            said("b").from("2024-03-01").to("2024-06-01"),
            retracts([2]),
        ]),
        [run("a", Some("2024-03"), Some("2024-06"))]
    );
}

#[test]
fn a_rejected_date_narrows_nothing() {
    assert_eq!(
        reads([
            said("a").from("2024-03"),
            said("a").from("2024-03-15"),
            retracts([2])
        ]),
        [run("a", Some("2024-03"), None)]
    );
}

#[test]
fn a_repeat_keeps_its_dates_when_a_later_retraction_rejects_their_source() {
    assert_eq!(
        reads([
            january_to_june(),
            said("a").reference("2024-05-01"),
            retracts([1]),
        ]),
        [run("a", Some("2024-01-10"), Some("2024-06-01"))]
    );
}

#[test]
fn a_retraction_that_names_something_gone_does_nothing() {
    assert_eq!(reads([said("a"), retracts([9])]), [run("a", None, None)]);
}

#[test]
fn a_repeat_takes_nothing_from_a_value_retracted_before_it() {
    assert_eq!(
        reads([
            january_to_june(),
            retracts([1]),
            said("a").reference("2024-05-01"),
            // A rejection after the repeat changes nothing for it.
            said("z"),
            retracts([4]),
        ]),
        [run("a", None, None)]
    );
}
