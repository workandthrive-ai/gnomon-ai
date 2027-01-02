use gnomon_model::statement::{Call, Refusal};

use super::super::call::new_statements;
use super::call::{ask, new, then};
use super::*;

/// When an Edge holds, now or at a known-at.
fn holds(history: &History, edge: Place, known_at: Option<&str>) -> Vec<Run> {
    belief(history, edge, known_at.map(instant))
        .properties
        .remove(&Property::Holds)
        .unwrap_or_default()
}

/// When the older Edge holds now.
fn older_holds(said: impl IntoIterator<Item = Said>) -> Vec<Run> {
    holds(&history(said), EDGE, None)
}

fn older() -> Said {
    held().about(EDGE)
}

fn newer() -> Said {
    held().about(NEWER)
}

fn over(from: &str, to: Option<&str>) -> Run {
    run("true", Some(from), to)
}

#[test]
fn a_replacement_ends_the_older_edge_where_the_newer_one_starts() {
    let history = history([
        older().from("2024-01-02"),
        newer().from("2024-03-14"),
        replaced(),
        said("a").about(EDGE),
    ]);
    let until = Some("2024-03-14");
    assert_eq!(
        belief(&history, EDGE, None).properties,
        BTreeMap::from([
            (property("p"), vec![run("a", Some("2024-01-02"), until)]),
            (Property::Holds, vec![over("2024-01-02", until)]),
        ])
    );
    assert_eq!(holds(&history, NEWER, None), [over("2024-03-14", None)]);
}

#[test]
fn the_end_moves_with_the_earliest_start_of_the_newer_edge() {
    let before = || {
        [
            older().from("2024-01-02"),
            newer().from("2024-03-14"),
            replaced(),
        ]
    };
    let then = |said: Said| older_holds(before().into_iter().chain([said]));
    assert_eq!(
        then(newer().from("2024-02-01")),
        [over("2024-01-02", Some("2024-02-01"))]
    );
    // A Bound statement moves the start.
    assert_eq!(
        then(moves([(2, Side::From)], "2024-04-02").about(NEWER)),
        [over("2024-01-02", Some("2024-04-02"))]
    );
}

#[test]
fn a_finer_start_of_the_newer_edge_gives_a_finer_end() {
    assert_eq!(
        older_holds([
            older().from("2024-01"),
            newer().from("2024-03"),
            replaced(),
            newer().from("2024-03-15"),
        ]),
        [over("2024-01", Some("2024-03-15"))]
    );
}

#[test]
fn of_several_starts_at_one_instant_the_finest_is_taken() {
    // A date from the Reference time narrows nothing, so both dates remain.
    for dates in [["2024-03", "2024-03-01"], ["2024-03-01", "2024-03"]] {
        let [first, second] = dates.map(|date| newer().from(date).dated_by_reference());
        assert_eq!(
            older_holds([older().from("2024-01"), first, second, replaced()]),
            [over("2024-01", Some("2024-03-01"))]
        );
    }
}

#[test]
fn a_rejected_start_ends_nothing() {
    assert_eq!(
        older_holds([
            older().from("2024-01-02"),
            newer().from("2024-03-14"),
            replaced(),
            retracts([2]).about(NEWER),
        ]),
        [over("2024-01-02", None)]
    );
}

#[test]
fn a_start_is_rejected_up_to_the_stated_end_of_its_own_statement() {
    let story = |third: Said| {
        older_holds([
            older().from("2023"),
            newer()
                .from("2024-01")
                .to("2024-03-20")
                .reference("2024-01-01"),
            third.from("2024-03-10").reference("2024-03-10"),
            corrects([2, 3], "true").holds().to("2024-03").about(NEWER),
            replaced(),
        ])
    };
    // The third states a finer end than the Correction does, so the Correction
    // rejects it until then, its start included.
    assert_eq!(story(newer().to("2024-03-20")), [over("2023", None)]);
    // Here it has that end only after step 4, which does not count, so the
    // Correction rejects it only until March.
    assert_eq!(story(newer()), [over("2023", Some("2024-03-10"))]);
}

#[test]
fn a_correction_that_says_nothing_still_starts_the_newer_edge() {
    assert_eq!(
        older_holds([
            older().from("2024-01"),
            newer().from("2024-05").to("2024-06"),
            corrects([2], "true").holds().from("2024-07").about(NEWER),
            retracts([2]).about(NEWER),
            replaced(),
        ]),
        [over("2024-01", Some("2024-07"))]
    );
}

#[test]
fn only_a_start_after_the_earliest_anchor_ends_the_older_edge() {
    let story = |starts: [&str; 2]| {
        older_holds([
            older().from("2024-02-01"),
            newer().from(starts[0]),
            newer().from(starts[1]),
            replaced(),
        ])
    };
    assert_eq!(story(["2024-01", "2024-02-01"]), [over("2024-02-01", None)]);
    assert_eq!(
        story(["2024-01", "2024-04"]),
        [over("2024-02-01", Some("2024-04"))]
    );
}

#[test]
fn the_anchor_of_an_undated_statement_is_its_reference_time() {
    let story = |start| {
        older_holds([
            older().reference("2024-02-10"),
            newer().from(start),
            replaced(),
        ])
    };
    assert_eq!(story("2024-02-10"), [run("true", None, None)]);
    assert_eq!(story("2024-02-11"), [run("true", None, Some("2024-02-11"))]);
}

#[test]
fn a_statement_stored_after_the_replacement_gives_an_anchor() {
    // Until the last one is stored, the newer Edge starts before every anchor.
    assert_eq!(
        older_holds([
            older().from("2024-05"),
            newer().from("2024-03"),
            replaced().authority(1),
            older().from("2024-02"),
        ]),
        [over("2024-02", Some("2024-03")), over("2024-05", None)]
    );
}

#[test]
fn a_rejected_contribution_gives_an_anchor_and_a_correction_gives_none() {
    assert_eq!(
        older_holds([
            older().from("2024-02"),
            corrects([1], "true").holds().from("2024-02").about(EDGE),
            newer().from("2024-03"),
            replaced(),
        ]),
        [over("2024-02", Some("2024-03"))]
    );
    // The Edge holds from 1 February, and the only anchor is 20 February.
    assert_eq!(
        older_holds([
            older().from("2024-02-20"),
            corrects([1], "true").holds().from("2024-02").about(EDGE),
            newer().from("2024-02-10"),
            replaced(),
        ]),
        [over("2024-02", None)]
    );
}

#[test]
fn a_replacement_without_an_anchor_or_a_start_says_nothing() {
    assert_eq!(older_holds([newer().from("2024-03"), replaced()]), []);
    assert_eq!(
        older_holds([
            older().from("2024-01"),
            newer().to("2024-06"),
            newer().from("2024-03").property("q"),
            replaced(),
        ]),
        [over("2024-01", None)]
    );
}

#[test]
fn a_replacement_lasts_until_the_reading_would_have_changed_anyway() {
    assert_eq!(
        older_holds([
            older().from("2024-01").to("2024-04"),
            older().from("2024-06"),
            newer().from("2024-03"),
            replaced(),
        ]),
        [over("2024-01", Some("2024-03")), over("2024-06", None)]
    );
}

#[test]
fn a_replacement_hides_nothing_that_ranks_above_it() {
    assert_eq!(
        older_holds([
            older().from("2024-01").authority(1),
            newer().from("2024-03"),
            replaced(),
        ]),
        [over("2024-01", None)]
    );
}

#[test]
fn a_repeat_looks_past_a_replacement_of_lower_authority_only() {
    let story = |authority| {
        older_holds([
            older().from("2024-01-10"),
            newer().from("2024-03-14"),
            replaced().authority(authority),
            older().reference("2024-05-01").authority(1),
        ])
    };
    assert_eq!(story(0), [over("2024-01-10", None)]);
    // Not a repeat, so its start is open. The Replacement has the later
    // Reference time, and hides it.
    assert_eq!(story(1), [run("true", None, Some("2024-03-14"))]);
}

#[test]
fn a_repeat_of_a_property_looks_past_a_replacement_of_lower_authority_only() {
    let story = |authority| {
        let history = history([
            older().from("2024-01-10"),
            newer().from("2024-03-14"),
            replaced().authority(authority),
            said("a").about(EDGE),
            said("a").reference("2024-05-01").authority(1).about(EDGE),
            said("b").about(EDGE),
            older().from("2023").authority(2),
        ]);
        let mut belief = belief(&history, EDGE, None);
        belief.properties.remove(&property("p")).unwrap_or_default()
    };
    // `b` reads wherever the repeat does not.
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
fn an_end_that_a_replacement_set_is_not_taken_back() {
    // The Correction stops on 1 March, and the first statement holds again until
    // the newer Edge starts.
    assert_eq!(
        older_holds([
            older().from("2024-01-10"),
            newer().from("2024-03-15"),
            replaced(),
            corrects([1], "true").holds().to("2024-03").about(EDGE),
        ]),
        [over("2024-01-10", Some("2024-03-15"))]
    );
}

#[test]
fn a_replacement_goes_with_its_episode() {
    assert_eq!(
        older_holds([
            older().from("2024-01"),
            newer().from("2024-03"),
            replaced().retracted("2030-01-01"),
        ]),
        [over("2024-01", None)]
    );
}

#[test]
fn a_replacement_reads_the_newer_edge_at_the_same_known_at() {
    let history = history([
        older().from("2024-01").recorded("2024-06-10"),
        replaced().recorded("2024-06-10"),
        newer().from("2024-04").recorded("2024-06-20"),
        newer().from("2024-03").recorded("2024-06-30"),
    ]);
    for (known_at, end) in [
        ("2024-06-10", None),
        ("2024-06-20", Some("2024-04")),
        ("2024-06-30", Some("2024-03")),
    ] {
        assert_eq!(
            holds(&history, EDGE, Some(known_at)),
            [over("2024-01", end)],
            "{known_at}"
        );
    }
}

#[test]
fn two_edges_can_replace_each_other() {
    let back = of_kind(Kind::Replacement(EdgeId(1))).about(NEWER);
    let history = history([
        older().from("2024-01"),
        newer().from("2024-03"),
        replaced(),
        older().from("2024-05"),
        back,
    ]);
    assert_eq!(
        holds(&history, EDGE, None),
        [over("2024-01", Some("2024-03")), over("2024-05", None)]
    );
    assert_eq!(
        holds(&history, NEWER, None),
        [over("2024-03", Some("2024-05"))]
    );
}

fn replace(older: u128, newer: u128) -> impl Fn(EpisodeId) -> Call {
    move |episode| Call::Replace {
        older: EdgeId(older),
        newer: EdgeId(newer),
        episode,
    }
}

#[test]
fn replace_stores_a_replacement_about_the_older_edge() {
    let history = history([older().from("2024-01-02"), newer().from("2024-03-14")]);
    assert_eq!(ask(&history, replace(1, 2)), new([replaced()]));
    assert_eq!(
        holds(&then(&history, 0, replace(1, 2)), EDGE, None),
        [over("2024-01-02", Some("2024-03-14"))]
    );
}

#[test]
fn replace_is_refused_for_one_edge_or_one_that_never_holds() {
    let history = history([
        older().from("2024-01"),
        newer().from("2024-03"),
        // The third Edge was never true, and the fourth has only a property.
        held().from("2024-03").about(Place::Edge(EdgeId(3))),
        retracts([3]).about(Place::Edge(EdgeId(3))),
        said("a").from("2024-03").about(Place::Edge(EdgeId(4))),
    ]);
    for (older, newer) in [(1, 1), (1, 3), (3, 1), (1, 4), (4, 1), (1, 9), (9, 1)] {
        assert_eq!(
            ask(&history, replace(older, newer)),
            Err(Refusal::Nothing),
            "{older} by {newer}"
        );
    }
}

#[test]
fn replace_needs_a_stated_start_of_the_newer_edge_even_a_rejected_one() {
    let refused = history([older().from("2024-01"), newer().to("2024-06")]);
    assert_eq!(ask(&refused, replace(1, 2)), Err(Refusal::Nothing));

    let rejected = history([
        older().from("2024-01"),
        newer(),
        newer().from("2024-03"),
        retracts([3]).about(NEWER),
    ]);
    assert_eq!(ask(&rejected, replace(1, 2)), new([replaced()]));
    assert_eq!(
        holds(&then(&rejected, 0, replace(1, 2)), EDGE, None),
        [over("2024-01", None)]
    );

    // A Bound statement states it.
    let moved = history([
        older().from("2024-01"),
        newer(),
        moves([(2, Side::From)], "2024-03").about(NEWER),
    ]);
    assert_eq!(ask(&moved, replace(1, 2)), new([replaced()]));
}

#[test]
fn replace_needs_an_episode_that_is_not_retracted() {
    let history = history([
        older().from("2024-01"),
        newer().from("2024-03").retracted("2030-01-01"),
    ]);
    // The newer Edge never holds now, which is checked later.
    for episode in [2, 9] {
        assert_eq!(
            new_statements(&history, &replace(1, 2)(EpisodeId(episode))),
            Err(Refusal::EpisodeGone)
        );
    }
}

#[test]
fn moving_an_end_that_a_replacement_set_names_no_replacement() {
    let move_end = |episode| Call::MoveDate {
        place: EDGE,
        episode,
        at: instant("2024-02-01"),
        property: Property::Holds,
        side: Side::To,
        saw: period("2024-03-14"),
        to: date("2024-04"),
    };
    assert_eq!(
        ask(
            &history([
                older().from("2024-01-02"),
                newer().from("2024-03-14"),
                replaced(),
            ]),
            move_end
        ),
        Err(Refusal::Nothing)
    );
    assert_eq!(
        ask(
            &history([
                older().from("2024-01-02").to("2024-03-14"),
                newer().from("2024-03-14"),
                replaced(),
            ]),
            move_end
        ),
        new([moves([(1, Side::To)], "2024-04").about(EDGE)])
    );
}

/// When the older Edge holds, once it is said again on 1 February with no dates
/// and the first statement that it held, from 10 January, is then retracted. So
/// only the repeat is left to show the dates it took.
fn repeat_of_older<const B: usize, const A: usize>(
    before: [Said; B],
    after: [Said; A],
) -> Vec<Run> {
    older_holds(
        ([older().from("2024-01-10").reference("2024-01-10")].into_iter())
            .chain(before)
            .chain([older().reference("2024-02-01")])
            .chain(after)
            .chain([retracts([1]).about(EDGE)]),
    )
}

#[test]
fn a_repeat_looks_at_a_replacement_from_the_start_that_was_not_yet_rejected() {
    assert_eq!(
        repeat_of_older(
            [newer().from("2024-03-14"), replaced()],
            [retracts([2]).about(NEWER)]
        ),
        [over("2024-01-10", Some("2024-03-14"))]
    );
}

#[test]
fn a_start_rejected_before_a_repeat_ends_nothing_for_it() {
    assert_eq!(
        repeat_of_older(
            [
                newer().from("2024-03-14"),
                replaced(),
                retracts([2]).about(NEWER),
            ],
            []
        ),
        [over("2024-01-10", None)]
    );
}

#[test]
fn a_repeat_looks_at_a_replacement_from_a_start_that_is_stored_later() {
    // Only the rejections are those made before the repeat.
    assert_eq!(
        repeat_of_older(
            [newer().from("2024-03-14"), replaced()],
            [newer().from("2024-02-10")]
        ),
        [over("2024-01-10", Some("2024-02-10"))]
    );
}

#[test]
fn a_repeat_looks_at_a_replacement_until_it_then_lasted() {
    // In belief the Replacement has no end, because neither time that the older
    // Edge held is left. When that was repeated it lasted until April.
    assert_eq!(
        older_holds([
            older().from("2024-01").to("2024-04"),
            older().from("2024-06"),
            newer().from("2024-03"),
            replaced(),
            older().reference("2024-07-01"),
            retracts([1, 2]).about(EDGE),
        ]),
        [over("2024-06", None)]
    );
}
