//! Belief about a Node from its Contributions, as the reference model of the
//! new Store core computes it (ADR-0066). Each expected reading is an example
//! of `src/statement/RULES.md`, or is worked out by hand from that text. Dates
//! are in 2024 unless a test says otherwise.

#![cfg(feature = "model")]

use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::statement::{
    Body, Date, EdgeId, Episode, EpisodeId, History, Instant, NodeId, Period, Place, Precision,
    Property, PropertyName, Run, Statement, StatementId, Value,
};
use gnomon_model::statement_model::belief;

const NODE: Place = Place::Node(NodeId(1));

/// The first instant of a day of 2024.
fn midnight(month: i8, day: i8) -> Instant {
    let first: jiff::Timestamp = format!("2024-{month:02}-{day:02}T00:00:00Z")
        .parse()
        .expect("a day");
    Instant::from_microsecond(first.as_microsecond()).expect("in range")
}

fn day(month: i8, day: i8) -> Period {
    Period::containing(midnight(month, day), Precision::Day)
}

fn month(month: i8) -> Period {
    Period::containing(midnight(month, 1), Precision::Month)
}

fn year() -> Period {
    Period::containing(midnight(1, 1), Precision::Year)
}

/// One Contribution, and the Episode of its own that it comes from.
#[derive(Clone)]
struct Said {
    property: &'static str,
    value: &'static str,
    from: Option<Date>,
    to: Option<Date>,
    reference: Option<Instant>,
    authority: i32,
    recorded: Option<Instant>,
    retracted: Option<Instant>,
}

/// `value` of the property `p`, with no dates and Authority 0.
fn say(value: &'static str) -> Said {
    Said {
        property: "p",
        value,
        from: None,
        to: None,
        reference: None,
        authority: 0,
        recorded: None,
        retracted: None,
    }
}

fn stated(period: Period) -> Option<Date> {
    Some(Date {
        period,
        from_reference: false,
    })
}

fn from_reference(period: Period) -> Option<Date> {
    Some(Date {
        period,
        from_reference: true,
    })
}

impl Said {
    fn of(self, property: &'static str) -> Said {
        Said { property, ..self }
    }
    fn from(self, period: Period) -> Said {
        Said {
            from: stated(period),
            ..self
        }
    }
    fn until(self, period: Period) -> Said {
        Said {
            to: stated(period),
            ..self
        }
    }
    fn reference(self, at: Instant) -> Said {
        Said {
            reference: Some(at),
            ..self
        }
    }
    fn authority(self, authority: i32) -> Said {
        Said { authority, ..self }
    }
    fn recorded(self, at: Instant) -> Said {
        Said {
            recorded: Some(at),
            ..self
        }
    }
    fn retracted(self, at: Instant) -> Said {
        Said {
            retracted: Some(at),
            ..self
        }
    }
}

/// The Contributions in stored order. One that gives no Reference time has an
/// instant in December, in stored order, so a test of undated Contributions
/// gives its own. One that gives no Recorded time has its Reference time.
fn history(said: &[Said]) -> History {
    let mut history = History::default();
    for (i, said) in said.iter().enumerate() {
        let order = i8::try_from(i).expect("a short history");
        let episode = EpisodeId(i as u128);
        let reference = said.reference.unwrap_or(midnight(12, 1 + order));
        history.episodes.insert(
            episode,
            Episode {
                reference,
                authority: said.authority,
                retracted: said.retracted,
            },
        );
        history.statements.push(Statement {
            id: StatementId(i as u128),
            place: NODE,
            episode,
            recorded: said.recorded.unwrap_or(reference),
            number: i as u64,
            position: 0,
            body: Body::Contribution {
                property: named(said.property),
                value: Value(said.value.into()),
                from: said.from,
                to: said.to,
            },
        });
    }
    history
}

fn named(property: &str) -> Property {
    Property::Named(PropertyName(property.into()))
}

fn run(value: &str, from: Option<Period>, to: Option<Period>) -> Run {
    Run {
        value: Value(value.into()),
        from,
        to,
    }
}

/// Asserts all of the belief held now about the Node, which has only `p`.
#[track_caller]
fn reads(said: &[Said], runs: &[Run]) {
    reads_at(&history(said), None, runs);
}

/// As [`reads`], at a known-at. No runs means that `p` has no entry.
#[track_caller]
fn reads_at(history: &History, known_at: Option<Instant>, runs: &[Run]) {
    let belief = belief(history, NODE, known_at);
    let expected = if runs.is_empty() {
        BTreeMap::new()
    } else {
        BTreeMap::from([(named("p"), runs.to_vec())])
    };
    assert_eq!(belief.properties, expected);
    assert!(belief.aliases.is_empty());
}

#[test]
fn a_contribution_reads_over_the_dates_it_states() {
    reads(
        &[say("a").from(month(3)).until(day(6, 10))],
        &[run("a", Some(month(3)), Some(day(6, 10)))],
    );
    reads(
        &[say("a").from(month(3))],
        &[run("a", Some(month(3)), None)],
    );
    reads(
        &[say("a").until(month(3))],
        &[run("a", None, Some(month(3)))],
    );
    reads(&[say("a")], &[run("a", None, None)]);
    reads(&[], &[]);
}

#[test]
fn rank_is_authority_then_reference_time_then_recorded_time_then_stored_order() {
    let (early, late) = (midnight(5, 1), midnight(5, 2));
    let a = say("a").reference(early).recorded(early);
    let b = say("b").reference(early).recorded(early);
    let wins = |said: &[Said], value| reads(said, &[run(value, None, None)]);

    // Each line gives `a` the order named and `b` every order after it.
    wins(
        &[
            a.clone().authority(1),
            b.clone().reference(late).recorded(late),
        ],
        "a",
    );
    wins(&[a.clone().reference(late), b.clone().recorded(late)], "a");
    wins(&[a.clone().recorded(late), b.clone()], "a");
    wins(&[a.clone(), b.clone()], "b");
    wins(&[a, b.authority(-1)], "a");
}

#[test]
fn of_two_contributions_of_one_write_the_later_position_wins() {
    let (early, a, b) = (midnight(5, 1), say("a"), say("b"));
    let mut history = history(&[
        a.reference(early).recorded(early),
        b.reference(early).recorded(early),
    ]);
    history.statements[0].number = 7;
    history.statements[1].number = 7;
    history.statements[0].position = 1;
    reads_at(&history, None, &[run("a", None, None)]);
}

#[test]
fn a_higher_contribution_hides_a_lower_one_only_where_it_holds() {
    reads(
        &[
            say("a").from(day(1, 10)),
            say("b").from(day(3, 1)).until(day(4, 1)),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(3, 1))),
            run("b", Some(day(3, 1)), Some(day(4, 1))),
            run("a", Some(day(4, 1)), None),
        ],
    );
}

#[test]
fn each_property_is_read_by_itself() {
    let belief = belief(
        &history(&[
            say("a").from(month(3)),
            say("a").of("q").from(day(3, 15)),
            say("b").of("q").from(day(5, 1)),
        ]),
        NODE,
        None,
    );
    assert_eq!(
        belief.properties,
        BTreeMap::from([
            (named("p"), vec![run("a", Some(month(3)), None)]),
            (
                named("q"),
                vec![
                    run("a", Some(day(3, 15)), Some(day(5, 1))),
                    run("b", Some(day(5, 1)), None)
                ]
            ),
        ])
    );
}

#[test]
fn a_run_takes_the_finest_date_of_its_own_side_where_the_reading_changes() {
    // `a` keeps the date of its own end, though the start of `b` there is finer.
    reads(
        &[say("a").until(month(3)), say("b").from(day(3, 1))],
        &[
            run("a", None, Some(month(3))),
            run("b", Some(day(3, 1)), None),
        ],
    );
    // Two starts and two ends at one instant. The outranked `c` gives its date
    // too, because every Contribution of the property does.
    reads(
        &[
            say("c").from(day(1, 1)).until(month(6)),
            say("d").from(month(1)).until(day(6, 1)),
            say("b").from(year()).until(month(6)),
        ],
        &[run("b", Some(day(1, 1)), Some(day(6, 1)))],
    );
    // With no date of its own side, the finest of the other side's.
    reads(
        &[
            say("a"),
            say("c").from(month(3)).until(month(4)),
            say("b").from(day(3, 1)).until(day(4, 1)),
        ],
        &[
            run("a", None, Some(day(3, 1))),
            run("b", Some(day(3, 1)), Some(day(4, 1))),
            run("a", Some(day(4, 1)), None),
        ],
    );
}

#[test]
fn contributions_of_one_value_that_meet_or_overlap_are_one_run() {
    reads(
        &[
            say("a").from(day(1, 10)).until(day(3, 1)),
            say("a").from(day(3, 1)).until(day(4, 1)),
            say("a").from(day(3, 20)).until(day(5, 1)),
            say("a").from(day(5, 2)),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(5, 1))),
            run("a", Some(day(5, 2)), None),
        ],
    );
}

#[test]
fn a_contribution_counts_from_its_recorded_time_until_its_episode_is_retracted() {
    let (noon, later) = (midnight(5, 1), midnight(5, 9));
    let history = history(&[say("a").recorded(noon).retracted(later)]);
    let a = [run("a", None, None)];
    reads_at(&history, Some(noon.just_before()), &[]);
    reads_at(&history, Some(noon), &a);
    reads_at(&history, Some(later.just_before()), &a);
    reads_at(&history, Some(later), &[]);
    reads_at(&history, None, &[]);
}

#[test]
fn now_counts_every_stored_contribution_and_a_known_at_hides_what_it_did_not_know() {
    let history = history(&[
        say("b").recorded(midnight(5, 9)),
        say("a").recorded(midnight(5, 1)),
    ]);
    // `b` was stored first and recorded last, and has the lower Reference time.
    reads_at(&history, Some(midnight(5, 1)), &[run("a", None, None)]);
    reads_at(&history, None, &[run("a", None, None)]);

    let outranked = self::history(&[
        say("a").recorded(midnight(5, 1)),
        say("b").recorded(midnight(5, 9)),
    ]);
    reads_at(&outranked, Some(midnight(5, 8)), &[run("a", None, None)]);
    reads_at(&outranked, None, &[run("b", None, None)]);
}

#[test]
fn a_contribution_whose_episode_is_not_in_the_history_does_not_count() {
    let mut history = history(&[say("a"), say("b")]);
    history.episodes.remove(&EpisodeId(1));
    reads_at(&history, None, &[run("a", None, None)]);
}

#[test]
fn what_is_said_of_another_node_does_not_count() {
    let mut history = history(&[say("a"), say("b")]);
    history.statements[1].place = Place::Node(NodeId(2));
    reads_at(&history, None, &[run("a", None, None)]);
}

/// As [`Said::from`], with a date taken from the Reference time.
fn undated_change(value: &'static str, from: Period) -> Said {
    Said {
        from: from_reference(from),
        ..say(value)
    }
}

#[test]
fn a_vaguer_date_reads_as_a_finer_one_inside_it() {
    let from_the_day = [run("a", Some(day(3, 15)), None)];
    reads(
        &[say("a").from(month(3)), say("a").from(day(3, 15))],
        &from_the_day,
    );
    reads(
        &[say("a").from(day(3, 15)), say("a").from(month(3))],
        &from_the_day,
    );
    reads(
        &[say("a").until(month(3)), say("a").until(day(3, 15))],
        &[run("a", None, Some(day(3, 15)))],
    );
    let noon = Instant::from_microsecond(midnight(3, 15).microsecond() + 43_200_000_000);
    let noon = Period::containing(noon.expect("in range"), Precision::Instant);
    reads(
        &[say("a").from(day(3, 15)), say("a").from(noon)],
        &[run("a", Some(noon), None)],
    );
    // A day does not read as the month that starts with it.
    reads(
        &[
            say("a").from(day(3, 1)),
            say("a").from(month(3)).authority(1),
        ],
        &[run("a", Some(day(3, 1)), None)],
    );
    // The day is not in the month.
    reads(
        &[say("a").from(month(3)), say("a").from(day(4, 15))],
        &[run("a", Some(month(3)), None)],
    );
    // The day is an end and the month a start. `b` hides the first `a`, so the
    // start of the other one shows.
    reads(
        &[
            say("a").until(day(3, 15)),
            say("b"),
            say("a").from(month(3)),
        ],
        &[
            run("b", None, Some(month(3))),
            run("a", Some(month(3)), None),
        ],
    );
}

#[test]
fn a_date_is_vague_again_when_the_episode_that_stated_the_finer_one_is_retracted() {
    let history = history(&[
        say("a").from(month(3)).recorded(midnight(5, 1)),
        say("a")
            .from(day(3, 15))
            .recorded(midnight(5, 2))
            .retracted(midnight(5, 9)),
    ]);
    let fine = [run("a", Some(day(3, 15)), None)];
    let vague = [run("a", Some(month(3)), None)];
    reads_at(&history, Some(midnight(5, 1)), &vague);
    reads_at(&history, Some(midnight(5, 2)), &fine);
    reads_at(&history, Some(midnight(5, 9)), &vague);
    reads_at(&history, None, &vague);
}

#[test]
fn a_date_is_not_narrowed_by_another_value_or_property() {
    reads(
        &[
            say("b").from(day(3, 15)).until(day(4, 1)),
            say("a").from(month(3)),
        ],
        &[run("a", Some(month(3)), None)],
    );
    let belief = belief(
        &history(&[say("a").of("q").from(day(3, 15)), say("a").from(month(3))]),
        NODE,
        None,
    );
    assert_eq!(
        belief.properties[&named("p")],
        [run("a", Some(month(3)), None)]
    );
}

#[test]
fn only_an_equal_or_higher_authority_narrows_a_date() {
    let (vague, fine) = (say("a").from(month(3)), say("a").from(day(3, 15)));
    reads(
        &[vague.clone().authority(1), fine.clone()],
        &[run("a", Some(month(3)), None)],
    );
    reads(
        &[vague, fine.authority(1)],
        &[run("a", Some(day(3, 15)), None)],
    );
}

#[test]
fn a_date_from_the_reference_time_narrows_nothing_and_can_be_narrowed() {
    reads(
        &[say("a").from(month(3)), undated_change("a", day(3, 15))],
        &[run("a", Some(month(3)), None)],
    );
    reads(
        &[undated_change("a", month(3)), say("a").from(day(3, 15))],
        &[run("a", Some(day(3, 15)), None)],
    );
}

#[test]
fn a_date_is_narrowed_only_where_the_two_times_overlap() {
    reads(
        &[
            say("a").from(day(1, 1)).until(month(3)),
            say("a").from(day(3, 11)).until(day(3, 14)),
        ],
        &[
            run("a", Some(day(1, 1)), Some(month(3))),
            run("a", Some(day(3, 11)), Some(day(3, 14))),
        ],
    );
    // One ends where the other starts, so they share no instant. `b` hides the
    // first, so the end of the last one shows.
    reads(
        &[
            say("a").from(day(3, 1)).until(day(3, 14)),
            say("b").from(day(3, 1)),
            say("a").from(day(1, 1)).until(month(3)),
        ],
        &[
            run("a", Some(day(1, 1)), Some(month(3))),
            run("b", Some(day(3, 1)), None),
        ],
    );
}

/// Reads which date `a` from the year takes, when `low` and `high` both state a
/// finer one. `b` hides `low`, and `high` ends soon, so after that only the date
/// taken shows where `a` starts. Which of the two was stored first is no matter.
#[track_caller]
fn the_year_takes(low: Said, high: Said, runs: &[Run]) {
    let (b, yearly) = (say("b"), say("a").from(year()));
    let high = high.authority(1);
    reads(
        &[low.clone(), b.clone(), yearly.clone(), high.clone()],
        runs,
    );
    reads(&[high, low, b, yearly], runs);
}

#[test]
fn a_vaguer_date_takes_the_finest_of_those_inside_it() {
    the_year_takes(
        say("a").from(day(3, 15)),
        say("a").from(month(4)).until(day(4, 10)),
        &[
            run("b", None, Some(day(3, 15))),
            run("a", Some(day(3, 15)), None),
        ],
    );
}

#[test]
fn of_equally_fine_dates_a_vaguer_one_takes_that_of_the_highest_rank() {
    the_year_takes(
        say("a").from(day(3, 15)),
        say("a").from(day(3, 20)).until(day(3, 25)),
        &[
            run("b", None, Some(day(3, 20))),
            run("a", Some(day(3, 20)), None),
        ],
    );
    the_year_takes(
        say("a").from(day(3, 20)),
        say("a").from(day(3, 15)).until(day(3, 18)),
        &[
            run("b", None, Some(day(3, 15))),
            run("a", Some(day(3, 15)), None),
        ],
    );
}

#[test]
fn a_date_that_was_narrowed_narrows_nothing_further() {
    // The second reads from 15 March. The first does not overlap the third, and
    // takes the month that the second states.
    reads(
        &[
            say("a").from(year()).until(day(3, 10)),
            say("a").from(month(3)),
            say("a").from(day(3, 15)),
        ],
        &[
            run("a", Some(month(3)), Some(day(3, 10))),
            run("a", Some(day(3, 15)), None),
        ],
    );
}

/// `a` from 10 January until 1 June.
fn held() -> Said {
    say("a").from(day(1, 10)).until(day(6, 1))
}

#[test]
fn a_repeat_takes_the_dates_around_its_reference_time() {
    let same = [run("a", Some(day(1, 10)), Some(day(6, 1)))];
    let repeat = say("a").reference(midnight(5, 1));
    reads(&[held(), repeat.clone()], &same);
    // A repeat of a repeat takes the dates that the first one took.
    reads(
        &[held(), repeat.clone(), say("a").reference(midnight(2, 1))],
        &same,
    );
    // The original is gone, so this is an ordinary undated Contribution.
    reads(&[repeat], &[run("a", None, None)]);
}

#[test]
fn a_value_that_did_not_hold_at_the_reference_time_is_open_where_it_states_no_date() {
    let open = [run("a", None, None)];
    reads(&[held(), say("a").reference(midnight(7, 1))], &open);
    reads(&[held(), say("a").reference(midnight(6, 1))], &open);
    reads(
        &[
            held(),
            say("b").from(day(4, 1)).until(day(5, 1)),
            say("a").reference(midnight(4, 15)).authority(1),
        ],
        &open,
    );
}

#[test]
fn a_repeat_takes_dates_only_from_what_was_stored_before_it() {
    // By Reference time and Recorded time the undated one comes last.
    let mut history = history(&[
        say("a").reference(midnight(5, 1)).recorded(midnight(8, 1)),
        held().reference(midnight(1, 10)),
    ]);
    reads_at(&history, None, &[run("a", None, None)]);

    // Stored order is the number, not the place in the list.
    history.statements[0].number = 2;
    reads_at(
        &history,
        None,
        &[run("a", Some(day(1, 10)), Some(day(6, 1)))],
    );
}

#[test]
fn a_repeat_takes_dates_only_from_what_counts_at_the_known_at() {
    let undated = say("a")
        .reference(midnight(5, 1))
        .recorded(midnight(5, 1))
        .authority(1);
    let history = history(&[held().recorded(midnight(8, 1)), undated]);
    reads_at(&history, Some(midnight(7, 1)), &[run("a", None, None)]);
    reads_at(
        &history,
        Some(midnight(8, 1)),
        &[run("a", Some(day(1, 10)), Some(day(6, 1)))],
    );
}

#[test]
fn a_repeat_takes_the_dates_of_the_run_and_not_of_one_contribution() {
    // The run ends where the higher `b` starts. The repeat ranks above `b` and
    // would hide it if it took the end that the first Contribution states.
    reads(
        &[
            held(),
            say("b").from(day(4, 1)).until(day(5, 1)),
            say("a").reference(midnight(3, 10)).authority(1),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(4, 1))),
            run("b", Some(day(4, 1)), Some(day(5, 1))),
            run("a", Some(day(5, 1)), Some(day(6, 1))),
        ],
    );
}

#[test]
fn a_repeat_keeps_the_side_it_states_and_takes_the_other() {
    reads(
        &[held(), say("a").from(day(1, 1)).reference(midnight(5, 1))],
        &[run("a", Some(day(1, 1)), Some(day(6, 1)))],
    );
    reads(
        &[held(), say("a").until(day(7, 1)).reference(midnight(5, 1))],
        &[run("a", Some(day(1, 10)), Some(day(7, 1)))],
    );
}

#[test]
fn a_repeat_is_looked_for_inside_the_dates_it_states() {
    let same = [run("a", Some(day(1, 10)), Some(day(6, 1)))];
    // Its Reference time is before its start, so it looks at its start.
    reads(
        &[held(), say("a").from(day(2, 1)).reference(midnight(1, 1))],
        &same,
    );
    // Its Reference time is at or after its end, so it looks just before that.
    for reference in [midnight(6, 1), midnight(9, 1)] {
        reads(
            &[held(), say("a").until(day(6, 1)).reference(reference)],
            &same,
        );
    }
}

#[test]
fn a_repeat_is_looked_for_at_the_finer_date_that_its_vaguer_one_reads_as() {
    // At the start of March the value did not hold yet.
    reads(
        &[
            say("a").from(day(3, 15)).until(day(6, 1)),
            say("a").from(month(3)).reference(midnight(1, 1)),
        ],
        &[run("a", Some(day(3, 15)), Some(day(6, 1)))],
    );
}

#[test]
fn a_date_from_the_reference_time_is_a_stated_date_of_a_repeat() {
    // Were its start not stated, the second would start on 10 January, and hide
    // `b` with its higher Authority.
    reads(
        &[
            say("a").from(day(1, 10)),
            undated_change("a", day(3, 15))
                .reference(midnight(3, 15))
                .authority(1),
            say("b").from(day(2, 1)).until(day(3, 1)),
        ],
        &[
            run("a", Some(day(1, 10)), Some(day(2, 1))),
            run("b", Some(day(2, 1)), Some(day(3, 1))),
            run("a", Some(day(3, 1)), None),
        ],
    );
}

#[test]
fn a_repeat_is_judged_property_by_property() {
    let mut history = history(&[
        held(),
        say("b").of("q").from(day(1, 10)).until(day(6, 1)),
        say("a").reference(midnight(5, 1)),
        say("c").of("q").reference(midnight(5, 1)).authority(1),
    ]);
    // The last two are one write of one Episode.
    history.statements[2].episode = EpisodeId(3);
    history.statements[2].number = 3;
    history.statements[3].position = 1;
    assert_eq!(
        belief(&history, NODE, None).properties,
        BTreeMap::from([
            (
                named("p"),
                vec![run("a", Some(day(1, 10)), Some(day(6, 1)))]
            ),
            (named("q"), vec![run("c", None, None)]),
        ])
    );
}

#[test]
fn the_order_of_the_list_of_statements_changes_nothing() {
    let mut history = history(&[
        held(),
        say("a").from(month(3)),
        say("b").from(day(4, 1)).until(day(5, 1)),
        say("a").reference(midnight(3, 10)).authority(1),
    ]);
    let forwards = belief(&history, NODE, None);
    history.statements.reverse();
    assert_eq!(belief(&history, NODE, None), forwards);
}

#[test]
#[should_panic(expected = "belief about an Edge is #810")]
fn an_edge_is_not_covered_yet() {
    belief(&history(&[]), Place::Edge(EdgeId(1)), None);
}

#[test]
#[should_panic(expected = "a Statement that is not a Contribution of a property")]
fn another_kind_of_statement_is_not_covered_yet() {
    let mut history = history(&[say("a")]);
    history.statements[0].body = Body::Retraction {
        targets: BTreeSet::new(),
    };
    belief(&history, NODE, None);
}
