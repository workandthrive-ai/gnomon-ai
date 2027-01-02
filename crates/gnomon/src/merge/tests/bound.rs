use Side::{From, To};

use super::*;

#[test]
fn a_bound_statement_moves_the_side_it_names() {
    let held = || said("a").from("2024-01").to("2024-06");
    assert_eq!(
        reads([held(), moves([(1, From)], "2024-02-10")]),
        [run("a", Some("2024-02-10"), Some("2024-06"))]
    );
    assert_eq!(
        reads([held(), moves([(1, To)], "2024-08")]),
        [run("a", Some("2024-01"), Some("2024-08"))]
    );
    assert_eq!(
        reads([said("a"), moves([(1, To)], "2024-08")]),
        [run("a", None, Some("2024-08"))],
        "a side that was open"
    );
}

#[test]
fn a_bound_statement_moves_an_end_and_the_start_that_meets_it() {
    assert_eq!(
        reads([
            said("a").to("2024-03"),
            said("b").from("2024-03"),
            moves([(1, To), (2, From)], "2024-04"),
        ]),
        [
            run("a", None, Some("2024-04")),
            run("b", Some("2024-04"), None),
        ]
    );
}

#[test]
fn a_vaguer_date_does_not_remove_a_finer_one_and_still_sets_the_side() {
    let day = || said("a").from("2024-03-15");
    let held = [run("a", Some("2024-03-15"), None)];
    assert_eq!(reads([day(), moves([(1, From)], "2024-03")]), held);
    // The higher Bound statement keeps the day, and the lower one does nothing.
    assert_eq!(
        reads([
            day(),
            moves([(1, From)], "2024-05"),
            moves([(1, From)], "2024-03"),
        ]),
        held
    );
}

#[test]
fn a_finer_date_replaces_a_vaguer_one_that_starts_with_it() {
    assert_eq!(
        reads([said("a").from("2024-03"), moves([(1, From)], "2024-03-01")]),
        [run("a", Some("2024-03-01"), None)]
    );
}

#[test]
fn a_bound_statement_needs_an_authority_not_lower_than_any_it_names() {
    let story = |authority| {
        reads([
            said("a").from("2024-01").to("2024-02"),
            said("a").from("2024-04").authority(1),
            moves([(1, From), (2, From)], "2024-01-10").authority(authority),
        ])
    };
    assert_eq!(
        story(0),
        [
            run("a", Some("2024-01"), Some("2024-02")),
            run("a", Some("2024-04"), None),
        ]
    );
    assert_eq!(story(1), [run("a", Some("2024-01-10"), None)]);
}

#[test]
fn a_bound_statement_needs_no_later_reference_time() {
    assert_eq!(
        reads([
            said("a").from("2024-01").reference("2024-05-01"),
            moves([(1, From)], "2024-02").reference("2024-04-01"),
        ]),
        [run("a", Some("2024-02"), None)]
    );
}

#[test]
fn the_highest_ranked_bound_statement_sets_a_side() {
    assert_eq!(
        reads([
            said("a").from("2024-01"),
            moves([(1, From)], "2024-02").authority(1),
            moves([(1, From)], "2024-03"),
        ]),
        [run("a", Some("2024-02"), None)]
    );
}

#[test]
fn a_bound_statement_that_would_leave_no_time_lets_a_lower_one_set_the_side() {
    assert_eq!(
        reads([
            said("a"),
            moves([(1, From)], "2024-02"),
            moves([(1, From)], "2024-05").authority(1),
            moves([(1, To)], "2024-03").authority(2),
        ]),
        [run("a", Some("2024-02"), Some("2024-03"))]
    );
}

#[test]
fn a_side_goes_back_when_it_leaves_no_time_with_the_date_held_on_the_other() {
    // The lower Bound statement is not tried again.
    assert_eq!(
        reads([
            said("a").from("2024-01").to("2024-03"),
            moves([(1, From)], "2024-02"),
            moves([(1, From)], "2024-06"),
        ]),
        [run("a", Some("2024-01"), Some("2024-03"))]
    );
}

#[test]
fn two_bound_statements_can_move_both_sides_past_the_dates_held() {
    assert_eq!(
        reads([
            said("a").from("2024-01").to("2024-03"),
            moves([(1, From)], "2024-06"),
            moves([(1, To)], "2024-08"),
        ]),
        [run("a", Some("2024-06"), Some("2024-08"))]
    );
}

#[test]
fn a_moved_end_of_validity_lasts_from_where_it_was_moved() {
    assert_eq!(
        reads([
            said("a").from("2024-01"),
            said("b").from("2024-06"),
            ended("2024-07"),
            moves([(3, From)], "2024-03"),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-03")),
            run("b", Some("2024-06"), None),
        ]
    );
}

#[test]
fn a_moved_date_narrows_unless_it_is_from_the_reference_time() {
    let month = || said("a").from("2024-03");
    let moved = || moves([(2, From)], "2024-03-15");
    assert_eq!(
        reads([month(), said("a").from("2024-02"), moved()]),
        [run("a", Some("2024-03-15"), None)]
    );
    assert_eq!(
        reads([
            month(),
            said("a").from("2024-02"),
            moved().dated_by_reference()
        ]),
        [run("a", Some("2024-03"), None)]
    );
    // A date that is kept keeps its mark.
    assert_eq!(
        reads([
            month(),
            said("a").from("2024-03-15").dated_by_reference(),
            moves([(2, From)], "2024-03"),
        ]),
        [run("a", Some("2024-03"), None)]
    );
}

#[test]
fn a_bound_statement_that_names_something_gone_moves_the_rest() {
    assert_eq!(
        reads([
            said("a").from("2024-01"),
            said("b")
                .from("2024-01")
                .authority(1)
                .retracted("2024-06-02"),
            moves([(1, From), (2, From)], "2024-02"),
        ]),
        [run("a", Some("2024-02"), None)]
    );
}
