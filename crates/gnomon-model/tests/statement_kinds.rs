//! Belief about a Node from its Corrections, Retractions, Ends of validity and
//! Bound statements, as the reference model of the new Store core computes it
//! (ADR-0066). Each expected reading is an example of
//! `src/statement/RULES.md`, or is worked out by hand from that text. Dates are
//! in 2024.

#![cfg(feature = "model")]

mod support;

use gnomon_model::statement::Side::{From, To};
use gnomon_model::statement::{Period, Precision};
use support::*;

#[test]
fn a_retraction_rejects_what_it_names_at_every_instant() {
    reads(&[say("a").from(month(3)), retract([0])], &[]);
    // What the rejected one hid shows again.
    reads(
        &[
            say("b").until(day(5, 1)),
            say("a").from(month(3)),
            retract([1]),
        ],
        &[run("b", None, Some(day(5, 1)))],
    );
}

#[test]
fn a_statement_that_ranks_above_a_retraction_or_a_correction_is_not_rejected() {
    let a = [run("a", Some(month(3)), None)];
    let high = say("a").from(month(3)).authority(1);
    reads(&[high.clone(), retract([0])], &a);
    reads(&[high.clone(), correct([0], "b")], &a);
    reads(&[high.clone(), retract([0]).authority(1)], &[]);
    reads(
        &[high, correct([0], "b").authority(1)],
        &[run("b", Some(month(3)), None)],
    );
}

#[test]
fn a_correction_rejects_what_it_names_over_its_stated_time() {
    reads(
        &[
            say("a").from(day(1, 10)).until(day(6, 1)),
            correct([0], "b").from(day(2, 1)).until(day(3, 1)),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(2, 1))),
            run("b", Some(day(2, 1)), Some(day(3, 1))),
            run("a", Some(day(3, 1)), Some(day(6, 1))),
        ],
    );
    // It goes on rejecting when it is rejected itself, and its dates say where.
    reads(
        &[
            say("a").from(day(1, 10)),
            correct([0], "b").from(month(2)).until(month(3)),
            retract([1]),
        ],
        &[
            run("a", Some(day(1, 10)), Some(month(2))),
            run("a", Some(month(3)), None),
        ],
    );
    reads(
        &[say("a").from(day(3, 15)), correct([0], "b"), retract([1])],
        &[],
    );
}

#[test]
fn a_correction_to_a_coarser_start_takes_back_a_finer_one() {
    let march = [run("a", Some(month(3)), None)];
    reads(
        &[say("a").from(day(3, 1)), correct([0], "a").from(month(3))],
        &march,
    );
    reads(
        &[say("a").from(day(3, 15)), correct([0], "a").from(month(3))],
        &march,
    );
}

#[test]
fn a_correction_applies_only_where_what_it_replaces_did() {
    reads(
        &[say("a").from(day(4, 15)), correct([0], "a").from(month(3))],
        &[run("a", Some(day(4, 15)), None)],
    );
    // A side it does not state takes the date of what it replaces.
    reads(
        &[say("a").from(day(1, 10)).until(month(6)), correct([0], "b")],
        &[run("b", Some(day(1, 10)), Some(month(6)))],
    );
    reads(
        &[
            say("a").from(day(1, 10)).until(month(6)),
            correct([0], "b").from(day(1, 1)).until(day(7, 1)),
        ],
        &[run("b", Some(day(1, 10)), Some(month(6)))],
    );
    // One that names nothing that counts keeps its stated dates.
    reads(
        &[
            say("c").of("q"),
            correct([7], "b").until(month(3)).of("p"),
            retract([0]),
        ],
        &[run("b", None, Some(month(3)))],
    );
}

#[test]
fn a_correction_is_cut_by_the_outermost_dates_of_what_it_replaces() {
    let first = say("a").from(day(2, 1)).until(month(5));
    let second = say("a").from(month(2)).until(day(5, 1));
    let inner = say("a").from(day(3, 1)).until(day(4, 1));
    // Both sides have two dates at one instant, and the finer one is taken.
    reads(
        &[
            first.clone(),
            second,
            inner.clone(),
            correct([0, 1, 2], "b"),
        ],
        &[run("b", Some(day(2, 1)), Some(day(5, 1)))],
    );
    // One that is open cuts nothing on that side.
    reads(
        &[
            first.clone(),
            say("a").from(day(3, 1)).authority(-1),
            correct([0, 1], "b"),
        ],
        &[run("b", Some(day(2, 1)), None)],
    );
    // A rejected one still counts.
    reads(
        &[first, inner, retract([0]), correct([0, 1], "b")],
        &[run("b", Some(day(2, 1)), Some(month(5)))],
    );
    // When the earliest is inside its own date, no later one cuts it.
    reads(
        &[
            say("a").from(day(3, 15)).until(day(4, 1)),
            say("a").from(day(5, 1)),
            correct([0, 1], "b").from(month(3)),
        ],
        &[run("b", Some(month(3)), None)],
    );
    // A Correction keeps its own date where one of theirs starts there too.
    reads(
        &[
            say("a").from(day(3, 1)).until(day(6, 1)),
            correct([0], "b").from(month(3)).until(month(6)),
        ],
        &[run("b", Some(month(3)), Some(month(6)))],
    );
}

#[test]
fn a_correction_that_is_left_with_no_time_gives_no_value_and_still_rejects() {
    let c = say("c").until(day(1, 20)).authority(-1);
    // The first Correction is cut to start in May. The second names it alone,
    // and it says nothing, so the second is not cut.
    reads(
        &[
            c.clone(),
            say("a").from(day(5, 1)).until(day(6, 1)),
            correct([1], "b").until(day(4, 1)),
            correct([2], "d").from(day(3, 1)).until(day(3, 5)),
        ],
        &[
            run("c", None, Some(day(1, 20))),
            run("d", Some(day(3, 1)), Some(day(3, 5))),
            run("a", Some(day(5, 1)), Some(day(6, 1))),
        ],
    );
}

#[test]
fn a_correction_that_says_nothing_gives_no_date_to_what_is_worked_out_after_it() {
    // The first Correction says nothing, since `b` starts where it stops. The
    // second End is a finer end of it, and not of `b`, which ranks above that
    // End. So the first End, whose base has `b` alone, lasts until the day that
    // the second Correction states, and not until the End's instant.
    let instant = Period::containing(midnight(3, 5), Precision::Instant);
    reads(
        &[
            say("b").from(day(3, 1)).reference(midnight(12, 20)),
            correct([0], "z").until(day(3, 1)).authority(-1),
            ended(day(3, 1)),
            ended(instant),
            correct([0, 1], "z")
                .until(day(3, 5))
                .reference(midnight(12, 21)),
        ],
        &[
            run("z", Some(day(3, 1)), Some(day(3, 5))),
            run("b", Some(instant), None),
        ],
    );
}

#[test]
fn a_correction_rejects_only_statements_of_its_own_property() {
    let history = history(&[
        say("a").from(day(1, 10)),
        say("c").of("q").from(day(2, 1)),
        correct([0, 1], "b"),
    ]);
    let belief = gnomon_model::statement_model::belief(&history, NODE, None);
    assert_eq!(
        belief.properties[&named("p")],
        [run("b", Some(day(1, 10)), None)]
    );
    assert_eq!(
        belief.properties[&named("q")],
        [run("c", Some(day(2, 1)), None)]
    );
}

#[test]
fn a_correction_to_a_coarser_end_takes_back_a_finer_one() {
    let first = say("a").until(day(3, 15));
    reads(
        &[first.clone(), correct([0], "a").until(month(3))],
        &[run("a", None, Some(month(3)))],
    );
    reads(
        &[first.clone(), correct([0], "b").until(month(3))],
        &[run("b", None, Some(month(3)))],
    );
    // 15 April is not in March.
    reads(
        &[
            say("a").until(day(4, 15)),
            correct([0], "a").until(month(3)),
        ],
        &[run("a", None, Some(day(4, 15)))],
    );
    reads(
        &[
            say("a").until(day(4, 15)),
            correct([0], "b").until(month(3)),
        ],
        &[
            run("b", None, Some(month(3))),
            run("a", Some(month(3)), Some(day(4, 15))),
        ],
    );
    // The first Correction ends on 15 March only after step 4.
    reads(
        &[
            say("a").from(day(1, 10)).until(day(3, 15)),
            correct([0], "b"),
            correct([1], "b").until(month(3)),
        ],
        &[run("b", Some(day(1, 10)), Some(month(3)))],
    );
}

#[test]
fn each_statement_has_a_finer_end_of_its_own() {
    // The second holds until 15 April, so it holds again from March.
    reads(
        &[
            say("a").until(day(3, 15)),
            say("a").until(day(4, 15)),
            correct([0, 1], "b").until(month(3)),
        ],
        &[
            run("b", None, Some(month(3))),
            run("a", Some(month(3)), Some(day(4, 15))),
        ],
    );
}

#[test]
fn a_correction_that_meets_nothing_it_names_takes_back_no_end() {
    let first = say("a").from(day(3, 5)).until(day(3, 15));
    reads(
        &[first.clone(), correct([0], "a").until(month(3))],
        &[run("a", Some(day(3, 5)), Some(day(3, 15)))],
    );
    // It is enough that it meets one of them. Then the other one's end goes too.
    reads(
        &[
            first,
            say("a").from(day(1, 10)).until(day(2, 1)),
            correct([0, 1], "b").until(month(3)),
        ],
        &[run("b", Some(day(1, 10)), Some(month(3)))],
    );
}

#[test]
fn a_repeat_keeps_its_borrowed_dates_when_their_source_is_corrected() {
    let source = say("a").from(day(1, 10)).until(day(3, 15));
    let repeat = say("a").reference(midnight(2, 1));
    // The Correction takes back 15 March from both.
    reads(
        &[
            source.clone(),
            repeat.clone(),
            correct([0, 1], "a").until(month(3)),
        ],
        &[run("a", Some(day(1, 10)), Some(month(3)))],
    );
    reads(
        &[source, repeat, correct([0, 1], "b")],
        &[run("b", Some(day(1, 10)), Some(day(3, 15)))],
    );
    reads(
        &[
            say("a").from(month(1)).reference(midnight(1, 1)),
            say("b").from(day(3, 1)).undated().reference(midnight(3, 1)),
            say("b").reference(midnight(5, 1)),
            correct([1, 2], "c"),
        ],
        &[
            run("a", Some(month(1)), Some(day(3, 1))),
            run("c", Some(day(3, 1)), None),
        ],
    );
}

#[test]
fn a_repeat_keeps_its_borrowed_dates_when_their_source_is_retracted() {
    let source = say("a").from(day(1, 10)).until(day(3, 15));
    // The Retraction names both, and the repeat ranks above it.
    let repeat = say("a").reference(midnight(2, 1)).authority(1);
    reads(
        &[source.clone(), repeat.clone(), retract([0, 1])],
        &[run("a", Some(day(1, 10)), Some(day(3, 15)))],
    );
    // One stored before the repeat leaves it nothing to take.
    reads(&[source, retract([0]), repeat], &[run("a", None, None)]);
}

#[test]
fn a_repeat_takes_its_dates_from_an_end_as_it_was_then() {
    let said = [
        say("a").from(month(1)).reference(midnight(1, 1)),
        say("b").from(month(5)).reference(midnight(2, 1)),
        ended(day(3, 1)).reference(midnight(3, 1)),
    ];
    let [a, b, end] = said.clone();
    let a_until_march = run("a", Some(month(1)), Some(day(3, 1)));
    // The End lasted until May when `b` was repeated. In belief `b` is rejected,
    // so the End has no end, and would hide `b` at the anchor.
    reads(
        &[
            a.clone(),
            b.clone(),
            end.clone(),
            say("b").reference(midnight(6, 1)),
            correct([1, 3], "c"),
        ],
        &[a_until_march.clone(), run("c", Some(month(5)), None)],
    );
    // `b` was rejected after the End and before the repeat of `a`. So the End
    // had no end by then, and `a` did not hold at the anchor.
    reads(
        &[
            a,
            b,
            end,
            retract([1]).reference(midnight(4, 1)),
            say("a").reference(midnight(6, 1)),
        ],
        &[run("a", None, None)],
    );
    // In belief an End uses every rejection, so no later value ends it.
    let [a, b, end] = said;
    reads(&[a, b, end, retract([1])], &[a_until_march]);
}

#[test]
fn a_later_correction_marks_no_date_that_a_repeat_takes() {
    // The repeat starts where `z` stops, which is the month. The day that the
    // Correction states there came later. It still marks the end of `z`.
    reads(
        &[
            say("a"),
            say("z").until(month(3)),
            say("a").reference(midnight(4, 1)),
            correct([0], "b").from(day(3, 1)),
            retract([3]),
        ],
        &[
            run("z", None, Some(day(3, 1))),
            run("a", Some(month(3)), None),
        ],
    );
    // The repeat ends where `b` starts, on a day. Its base leaves the End out,
    // and the Correction that rejects up to the instant of that End came later.
    let instant = Period::containing(midnight(3, 15), Precision::Instant);
    reads(
        &[
            say("a").from(day(1, 10)),
            say("b").from(day(3, 15)),
            ended(instant),
            say("a").reference(midnight(2, 1)).authority(1),
            correct([0], "z").until(month(3)),
        ],
        &[run("a", Some(day(1, 10)), Some(day(3, 15)))],
    );
}

#[test]
fn a_date_is_not_narrowed_by_one_that_is_rejected_or_that_it_corrects() {
    let day_15 = say("a").from(day(3, 15));
    // The second is of its own, and the day was retracted.
    reads(
        &[day_15.clone(), retract([0]), say("a").from(month(3))],
        &[run("a", Some(month(3)), None)],
    );
    // `b` rejects the day just inside, and not a month later.
    reads(
        &[
            day_15.clone(),
            correct([0], "b").until(day(4, 1)),
            say("a").from(month(3)),
        ],
        &[run("a", Some(month(3)), None)],
    );
    // The Correction ranks below what it names, and is not narrowed all the same.
    // The end that it states is in no other statement, so it shows.
    reads(
        &[
            day_15.clone().authority(1).until(day(4, 1)),
            correct([0], "a")
                .from(month(3))
                .until(day(5, 1))
                .authority(0),
        ],
        &[run("a", Some(month(3)), Some(day(4, 1)))],
    );
    // A Correction narrows a date of another statement as a Contribution does.
    reads(
        &[
            say("a").from(month(3)).until(day(6, 1)),
            correct([], "a").from(day(3, 15)),
        ],
        &[run("a", Some(day(3, 15)), None)],
    );
}

#[test]
fn an_end_lasts_until_the_reading_would_have_changed_anyway() {
    let ended = ended(day(3, 15));
    reads(
        &[say("a").from(day(1, 10)), ended.clone()],
        &[run("a", Some(day(1, 10)), Some(day(3, 15)))],
    );
    // It stops where `b` was already said to start, and hides what ranks lower
    // until then.
    reads(
        &[
            say("a").from(day(1, 10)),
            say("b").from(month(6)),
            ended.clone(),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(3, 15))),
            run("b", Some(month(6)), None),
        ],
    );
    reads(
        &[
            say("a").from(day(1, 10)).until(day(5, 1)),
            ended.clone(),
            say("c").from(day(2, 1)).authority(-1),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(3, 15))),
            run("c", Some(day(5, 1)), None),
        ],
    );
    // Only what was stored before it says how long it lasts.
    reads(
        &[
            say("a").from(day(1, 10)),
            ended,
            say("b").from(month(6)).authority(-1),
        ],
        &[run("a", Some(day(1, 10)), Some(day(3, 15)))],
    );
}

#[test]
fn a_higher_value_holds_through_a_lower_end_and_a_later_value_starts_again() {
    reads(
        &[say("a").from(day(1, 10)).authority(1), ended(day(3, 15))],
        &[run("a", Some(day(1, 10)), None)],
    );
    reads(
        &[
            say("a").from(day(1, 10)),
            ended(day(3, 15)),
            say("a").from(day(5, 1)),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(3, 15))),
            run("a", Some(day(5, 1)), None),
        ],
    );
}

#[test]
fn a_contribution_looks_past_an_end_of_lower_authority_and_no_other() {
    let first = say("a").from(day(1, 10)).until(day(6, 1));
    let repeat = say("a").reference(midnight(5, 1));
    // The value had stopped at its anchor, so it is no repeat.
    reads(
        &[
            first.clone().reference(midnight(1, 10)),
            ended(day(3, 15)).reference(midnight(3, 15)),
            repeat.clone(),
        ],
        &[run("a", None, None)],
    );
    reads(
        &[first, ended(day(3, 15)), repeat.authority(1)],
        &[run("a", Some(day(1, 10)), Some(day(6, 1)))],
    );
}

#[test]
fn an_end_neither_narrows_a_date_nor_is_narrowed() {
    reads(
        &[say("a").until(month(3)), ended(day(3, 15))],
        &[run("a", None, Some(month(3)))],
    );
    reads(
        &[
            say("a").from(day(1, 10)).until(day(3, 15)).authority(-1),
            say("a").from(day(1, 10)),
            ended(month(3)),
        ],
        &[run("a", Some(day(1, 10)), Some(month(3)))],
    );
}

#[test]
fn a_correction_to_a_coarser_end_takes_back_the_date_of_an_earlier_end() {
    let first = say("a").from(day(1, 10));
    let end = ended(day(3, 15));
    let until_march = correct([0], "a").until(month(3));
    let day_15 = [run("a", Some(day(1, 10)), Some(day(3, 15)))];
    let march = [run("a", Some(day(1, 10)), Some(month(3)))];
    reads(&[first.clone(), end.clone(), until_march.clone()], &march);
    // A later End, and one that ranks above the Correction, keep their dates.
    reads(&[first.clone(), until_march.clone(), end.clone()], &day_15);
    reads(
        &[first.clone(), end.clone().authority(1), until_march.clone()],
        &day_15,
    );
    // One that is not in March ends nothing the Correction takes back.
    reads(
        &[first.clone(), ended(day(4, 15)), until_march.clone()],
        &[run("a", Some(day(1, 10)), Some(day(4, 15)))],
    );
    // An End that ranks below the first statement did not end it, so the first
    // holds again from March. The Correction ranks above both.
    reads(
        &[
            first.clone().authority(1),
            end.clone(),
            correct([0], "b").until(month(3)).authority(1),
        ],
        &[
            run("b", Some(day(1, 10)), Some(month(3))),
            run("a", Some(month(3)), None),
        ],
    );
    // It goes on to the finer end that starts latest, here its own. So the value
    // does not hold at the anchor of the last one, whose base leaves the End out.
    reads(
        &[
            first.until(day(3, 15)),
            ended(day(3, 10)),
            correct([0], "b").until(month(3)),
            say("a").reference(midnight(3, 12)).authority(1),
        ],
        &[run("a", None, None)],
    );
}

#[test]
fn an_end_stored_after_a_correction_is_not_taken_back_even_below_it() {
    reads(
        &[
            say("a").from(day(1, 10)),
            correct([0], "b").until(month(3)).authority(1),
            ended(day(3, 15)),
        ],
        &[
            run("b", Some(day(1, 10)), Some(month(3))),
            run("a", Some(month(3)), Some(day(3, 15))),
        ],
    );
}

#[test]
fn a_rejected_correction_gives_its_start_as_an_end_and_its_end_as_a_start() {
    // So `b` keeps its own months, and `a` takes the days.
    reads(
        &[
            say("a").from(day(1, 10)),
            correct([0], "c").from(day(3, 1)).until(day(4, 1)),
            retract([1]),
            say("b").from(month(3)).until(month(4)),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(3, 1))),
            run("b", Some(month(3)), Some(month(4))),
            run("a", Some(day(4, 1)), None),
        ],
    );
}

#[test]
fn a_reading_starts_at_the_end_up_to_which_a_correction_rejects() {
    // The Correction rejects the first `a` up to 15 March. The End there is
    // below the repeat, whose base leaves it out, so the base reads `a` again
    // from the End's own date.
    reads(
        &[
            say("a").from(day(1, 10)).until(day(6, 1)),
            ended(day(3, 15)),
            correct([0], "b").until(month(3)),
            say("a").reference(midnight(5, 1)).authority(1),
        ],
        &[
            run("b", Some(day(1, 10)), Some(month(3))),
            run("a", Some(day(3, 15)), Some(day(6, 1))),
        ],
    );
}

#[test]
fn a_bound_statement_moves_a_date_and_never_removes_a_finer_one() {
    let a = say("a").from(day(3, 15)).until(day(6, 1));
    reads(
        &[a.clone(), moved([(0, From)], day(4, 1))],
        &[run("a", Some(day(4, 1)), Some(day(6, 1)))],
    );
    reads(
        &[a.clone(), moved([(0, To)], month(5))],
        &[run("a", Some(day(3, 15)), Some(month(5)))],
    );
    reads(
        &[a, moved([(0, From)], month(3))],
        &[run("a", Some(day(3, 15)), Some(day(6, 1)))],
    );
    reads(
        &[say("a"), moved([(0, From)], month(3))],
        &[run("a", Some(month(3)), None)],
    );
}

#[test]
fn a_bound_statement_applies_only_if_it_names_nothing_of_higher_authority() {
    let low = say("a").from(day(1, 10)).until(day(2, 1));
    let high = say("a").from(day(3, 1)).authority(1);
    let bound = moved([(0, To), (1, From)], day(2, 20));
    let apart = [
        run("a", Some(day(1, 10)), Some(day(2, 1))),
        run("a", Some(day(3, 1)), None),
    ];
    let whole = [run("a", Some(day(1, 10)), None)];
    reads(&[low.clone(), high.clone(), bound.clone()], &apart);
    reads(
        &[low.clone(), high.clone(), bound.clone().authority(1)],
        &whole,
    );
    // Its Reference time does not matter.
    reads(
        &[
            low.clone(),
            high.clone().authority(0),
            bound.clone().reference(midnight(1, 1)),
        ],
        &whole,
    );
    // The higher one does not count, so it is as if it was not named.
    reads(
        &[low, high.retracted(midnight(12, 9)), bound],
        &[run("a", Some(day(1, 10)), Some(day(2, 20)))],
    );
}

#[test]
fn the_highest_bound_statement_that_leaves_time_sets_a_side() {
    let a = say("a").from(day(1, 10)).until(day(6, 1));
    reads(
        &[
            a.clone(),
            moved([(0, From)], day(2, 1)),
            moved([(0, From)], day(3, 1)),
        ],
        &[run("a", Some(day(3, 1)), Some(day(6, 1)))],
    );
    // The highest sets the end. The next would leave no time before it, and does
    // not stop the lowest.
    reads(
        &[
            a.clone(),
            moved([(0, From)], day(1, 15)),
            moved([(0, From)], day(3, 1)),
            moved([(0, To)], day(2, 1)),
        ],
        &[run("a", Some(day(1, 15)), Some(day(2, 1)))],
    );
    // A finer date that stays is set too, so nothing lower moves it.
    reads(
        &[
            a,
            moved([(0, From)], day(2, 1)),
            moved([(0, From)], month(1)),
        ],
        &[run("a", Some(day(1, 10)), Some(day(6, 1)))],
    );
}

#[test]
fn a_moved_side_that_leaves_no_time_with_the_other_stated_date_goes_back() {
    let a = say("a").from(day(1, 10)).until(day(6, 1));
    let same = [run("a", Some(day(1, 10)), Some(day(6, 1)))];
    reads(&[a.clone(), moved([(0, From)], day(6, 1))], &same);
    // No lower one is tried again.
    reads(
        &[
            a.clone(),
            moved([(0, From)], day(2, 1)),
            moved([(0, From)], day(7, 1)),
        ],
        &same,
    );
    // Both sides are set, so the stated dates are no matter.
    reads(
        &[
            a,
            moved([(0, To)], day(8, 1)),
            moved([(0, From)], day(7, 1)),
        ],
        &[run("a", Some(day(7, 1)), Some(day(8, 1)))],
    );
}

#[test]
fn each_side_that_a_bound_statement_names_moves_by_itself() {
    reads(
        &[
            say("a").from(day(1, 10)).until(day(3, 1)),
            say("b").from(day(3, 1)).until(day(4, 1)),
            moved([(0, To), (1, From)], day(5, 1)),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(3, 1))),
            run("b", Some(day(3, 1)), Some(day(4, 1))),
            run("a", Some(day(4, 1)), Some(day(5, 1))),
        ],
    );
}

#[test]
fn a_bound_statement_moves_an_end_and_it_lasts_from_there() {
    reads(
        &[
            say("a").from(day(1, 10)),
            ended(day(3, 15)),
            moved([(1, From)], day(4, 1)),
        ],
        &[run("a", Some(day(1, 10)), Some(day(4, 1)))],
    );
    // At the moved date the reading is `b`, which would never have changed.
    reads(
        &[
            say("a").from(day(1, 10)),
            say("b").from(day(5, 1)),
            ended(day(3, 15)),
            moved([(2, From)], day(5, 10)),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(5, 1))),
            run("b", Some(day(5, 1)), Some(day(5, 10))),
        ],
    );
}

#[test]
fn a_correction_rejects_over_the_time_a_bound_statement_gives_it() {
    reads(
        &[
            say("a").from(day(1, 10)),
            correct([0], "b").from(day(2, 1)),
            moved([(1, From)], day(3, 1)),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(3, 1))),
            run("b", Some(day(3, 1)), None),
        ],
    );
}

#[test]
fn a_moved_date_narrows_and_has_the_mark_of_the_date_it_takes() {
    let vague = say("a").from(month(3));
    let april = say("a").from(day(4, 15));
    let to_15_march = moved([(0, From)], day(3, 15));
    let from_15_march = [run("a", Some(day(3, 15)), None)];
    reads(
        &[april.clone(), vague.clone(), to_15_march.clone()],
        &from_15_march,
    );
    let from_march = [run("a", Some(month(3)), None)];
    reads(&[april, vague.clone(), to_15_march.undated()], &from_march);
    // The day that stays is a stated one, whatever the mark of the month.
    reads(
        &[
            say("a").from(day(3, 15)),
            vague.clone(),
            moved([(0, From)], month(3)).undated(),
        ],
        &from_15_march,
    );
    reads(
        &[
            say("a").from(day(3, 15)).undated(),
            vague,
            moved([(0, From)], month(3)),
        ],
        &from_march,
    );
}
