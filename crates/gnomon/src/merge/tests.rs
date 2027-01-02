//! Cases worked out by hand from `RULES.md`, most of them its own examples.

mod alias;
mod bound;
mod call;
mod correction;
mod edge;
mod end;
mod replacement;
mod retraction;

use std::collections::BTreeMap;

use gnomon_model::statement::{
    Belief, Body, Date, EdgeId, Episode, EpisodeId, History, Instant, NodeId, Period, Place,
    Precision, Property, PropertyName, Run, Side, Statement, StatementId, Value,
};
use jiff::Timestamp;

use super::belief;

const NODE: Place = Place::Node(NodeId(1));
const EDGE: Place = Place::Edge(EdgeId(1));
/// The Edge that replaces [`EDGE`] in the cases that have a Replacement.
const NEWER: Place = Place::Edge(EdgeId(2));

/// An instant, from a day such as `2024-03-15` or a whole timestamp.
fn instant(text: &str) -> Instant {
    let text = match text.len() {
        10 => format!("{text}T00:00:00Z"),
        _ => text.to_owned(),
    };
    let time: Timestamp = text.parse().expect("a timestamp");
    Instant::from_microsecond(time.as_microsecond()).expect("a year in range")
}

/// A date at the precision it is written with: `2024`, `2024-03`, `2024-03-15`
/// or a whole timestamp.
fn period(text: &str) -> Period {
    let (first, precision) = match text.len() {
        4 => (format!("{text}-01-01"), Precision::Year),
        7 => (format!("{text}-01"), Precision::Month),
        10 => (text.to_owned(), Precision::Day),
        _ => (text.to_owned(), Precision::Instant),
    };
    Period::containing(instant(&first), precision)
}

/// A date at the precision it is written with, as an Episode's words state it.
fn date(text: &str) -> Date {
    Date {
        period: period(text),
        from_reference: false,
    }
}

fn property(name: &str) -> Property {
    Property::Named(PropertyName(name.into()))
}

/// One Statement, in an Episode of its own. The defaults are Authority 0, the
/// property `p`, and no dates.
struct Said {
    kind: Kind,
    property: Property,
    from: Option<Date>,
    to: Option<Date>,
    authority: i32,
    reference: Option<Instant>,
    recorded: Option<Instant>,
    retracted: Option<Instant>,
    place: Place,
}

/// A Statement is named by its place in the history, from 1, which is its ID.
enum Kind {
    Contribution(&'static str),
    Correction(&'static str, Vec<u128>),
    Retraction(Vec<u128>),
    /// Its date is the `from` of [`Said`].
    End,
    /// Its date is the `from` of [`Said`].
    Bound(Vec<(u128, Side)>),
    Alias(&'static str),
    Replacement(EdgeId),
}

/// A Contribution.
fn said(value: &'static str) -> Said {
    of_kind(Kind::Contribution(value))
}

fn corrects(named: impl Into<Vec<u128>>, value: &'static str) -> Said {
    of_kind(Kind::Correction(value, named.into()))
}

fn retracts(named: impl Into<Vec<u128>>) -> Said {
    of_kind(Kind::Retraction(named.into()))
}

/// An End of validity.
fn ended(at: &str) -> Said {
    of_kind(Kind::End).from(at)
}

/// A Bound statement.
fn moves(named: impl Into<Vec<(u128, Side)>>, at: &str) -> Said {
    of_kind(Kind::Bound(named.into())).from(at)
}

fn named(name: &'static str) -> Said {
    of_kind(Kind::Alias(name))
}

/// That an Edge holds, over the dates added to it.
fn held() -> Said {
    said("true").holds()
}

/// That [`NEWER`] replaced [`EDGE`].
fn replaced() -> Said {
    of_kind(Kind::Replacement(EdgeId(2))).about(EDGE)
}

fn of_kind(kind: Kind) -> Said {
    Said {
        kind,
        property: property("p"),
        from: None,
        to: None,
        authority: 0,
        reference: None,
        recorded: None,
        retracted: None,
        place: NODE,
    }
}

impl Said {
    fn from(mut self, text: &str) -> Said {
        self.from = Some(date(text));
        self
    }

    /// Marks its dates as taken from the Reference time.
    fn dated_by_reference(mut self) -> Said {
        for date in [&mut self.from, &mut self.to].into_iter().flatten() {
            date.from_reference = true;
        }
        self
    }

    fn property(self, name: &str) -> Said {
        Said {
            property: property(name),
            ..self
        }
    }

    /// Makes it one of whether an Edge holds.
    fn holds(self) -> Said {
        Said {
            property: Property::Holds,
            ..self
        }
    }

    fn authority(self, authority: i32) -> Said {
        Said { authority, ..self }
    }

    fn reference(mut self, text: &str) -> Said {
        self.reference = Some(instant(text));
        self
    }

    fn recorded(mut self, text: &str) -> Said {
        self.recorded = Some(instant(text));
        self
    }

    fn retracted(mut self, text: &str) -> Said {
        self.retracted = Some(instant(text));
        self
    }

    fn about(self, place: Place) -> Said {
        Said { place, ..self }
    }

    fn to(mut self, text: &str) -> Said {
        self.to = Some(date(text));
        self
    }

    fn body(self) -> Body {
        let property = self.property;
        let (from, to) = (self.from, self.to);
        let at = || from.expect("an End and a Bound statement have a date");
        match self.kind {
            Kind::Contribution(value) => Body::Contribution {
                property,
                value: Value(value.into()),
                from,
                to,
            },
            Kind::Correction(value, named) => Body::Correction {
                property,
                value: Value(value.into()),
                from,
                to,
                replaces: named.into_iter().map(StatementId).collect(),
            },
            Kind::Retraction(named) => Body::Retraction {
                targets: named.into_iter().map(StatementId).collect(),
            },
            Kind::End => Body::End { property, at: at() },
            Kind::Bound(named) => Body::Bound {
                targets: (named.into_iter())
                    .map(|(id, side)| (StatementId(id), side))
                    .collect(),
                at: at(),
            },
            Kind::Alias(name) => Body::Alias { name: name.into() },
            Kind::Replacement(newer) => Body::Replacement { newer },
        }
    }
}

/// The Statements stored in the order given. One that sets no Reference time
/// or Recorded time gets the next day of June 2024, so both follow that order.
fn history(said: impl IntoIterator<Item = Said>) -> History {
    let mut history = History::default();
    for (index, said) in (1u32..).zip(said) {
        let id = u128::from(index);
        let day = instant(&format!("2024-06-{index:02}"));
        history.episodes.insert(
            EpisodeId(id),
            Episode {
                reference: said.reference.unwrap_or(day),
                authority: said.authority,
                retracted: said.retracted,
            },
        );
        history.statements.push(Statement {
            id: StatementId(id),
            place: said.place,
            episode: EpisodeId(id),
            recorded: said.recorded.unwrap_or(day),
            number: u64::from(index),
            position: 0,
            body: said.body(),
        });
    }
    history
}

fn run(value: &str, from: Option<&str>, to: Option<&str>) -> Run {
    Run {
        value: Value(value.into()),
        from: from.map(period),
        to: to.map(period),
    }
}

/// What `p` of the Node reads, now or at a known-at.
fn runs(history: &History, known_at: Option<&str>) -> Vec<Run> {
    belief(history, NODE, known_at.map(instant))
        .properties
        .remove(&property("p"))
        .unwrap_or_default()
}

/// What `p` of the Node reads now.
fn reads(said: impl IntoIterator<Item = Said>) -> Vec<Run> {
    runs(&history(said), None)
}

#[test]
fn a_contribution_reads_over_the_dates_it_states() {
    assert_eq!(
        reads([said("a").from("2024-03").to("2024-05-10")]),
        [run("a", Some("2024-03"), Some("2024-05-10"))]
    );
    assert_eq!(
        reads([said("a").from("2024")]),
        [run("a", Some("2024"), None)]
    );
}

#[test]
fn a_node_nobody_spoke_of_reads_nothing() {
    let other = said("a").about(Place::Node(NodeId(2)));
    assert_eq!(belief(&history([other]), NODE, None), Belief::default());
}

#[test]
fn each_property_is_read_from_its_own_contributions() {
    let history = history([
        said("a").from("2024-03"),
        said("b").from("2024-04").property("q"),
    ]);
    assert_eq!(
        belief(&history, NODE, None).properties,
        BTreeMap::from([
            (property("p"), vec![run("a", Some("2024-03"), None)]),
            (property("q"), vec![run("b", Some("2024-04"), None)]),
        ])
    );
}

#[test]
fn two_statements_of_one_value_that_meet_are_one_run() {
    assert_eq!(
        reads([
            said("a").from("2024-01").to("2024-03"),
            said("a").from("2024-03").to("2024-05"),
        ]),
        [run("a", Some("2024-01"), Some("2024-05"))]
    );
}

#[test]
fn a_higher_ranked_value_cuts_a_lower_one_in_two() {
    let long = || said("a").from("2024-01").to("2024-12");
    let short = || said("b").from("2024-03").to("2024-05");
    let cut = [
        run("a", Some("2024-01"), Some("2024-03")),
        run("b", Some("2024-03"), Some("2024-05")),
        run("a", Some("2024-05"), Some("2024-12")),
    ];
    assert_eq!(reads([long(), short()]), cut);
    assert_eq!(reads([short().authority(1), long()]), cut);
}

#[test]
fn rank_is_authority_then_reference_time_then_recorded_time_then_stored_order() {
    let open = |value| [run(value, None, None)];
    // Each pair gives the winner first, so that stored order alone is wrong,
    // and the loser is higher in everything that counts for less.
    assert_eq!(
        reads([
            said("a")
                .authority(1)
                .reference("2024-06-01")
                .recorded("2024-06-01"),
            said("b").reference("2024-06-02").recorded("2024-06-02"),
        ]),
        open("a")
    );
    assert_eq!(
        reads([
            said("a").reference("2024-06-02").recorded("2024-06-01"),
            said("b").reference("2024-06-01").recorded("2024-06-02"),
        ]),
        open("a")
    );
    assert_eq!(
        reads([
            said("a").reference("2024-06-01").recorded("2024-06-02"),
            said("b").reference("2024-06-01").recorded("2024-06-01"),
        ]),
        open("a")
    );
    let tied = |value| said(value).reference("2024-06-01").recorded("2024-06-01");
    assert_eq!(reads([tied("a"), tied("b")]), open("b"));
}

#[test]
fn of_two_statements_of_one_write_the_later_position_wins() {
    let mut history = history([said("a"), said("b")]);
    history.statements.reverse();
    for (position, statement) in (0..).zip(&mut history.statements) {
        statement.episode = EpisodeId(1);
        statement.recorded = instant("2024-06-01");
        statement.number = 1;
        statement.position = position;
    }
    assert_eq!(runs(&history, None), [run("a", None, None)]);
}

#[test]
fn a_run_takes_the_finest_date_that_starts_or_ends_a_statement_there() {
    // `b` is outranked wherever it holds, and its day still dates the start.
    assert_eq!(
        reads([
            said("a").from("2024-03").to("2024-06").authority(1),
            said("b").from("2024-03-01").to("2024-05"),
        ]),
        [run("a", Some("2024-03-01"), Some("2024-06"))]
    );
}

#[test]
fn where_two_runs_meet_each_keeps_the_date_of_its_own_side() {
    assert_eq!(
        reads([said("a").to("2024-03"), said("b").from("2024-03-01")]),
        [
            run("a", None, Some("2024-03")),
            run("b", Some("2024-03-01"), None),
        ]
    );
}

#[test]
fn a_run_starts_at_a_date_that_starts_a_statement_before_a_finer_one_that_ends_one() {
    assert_eq!(
        reads([said("a").to("2024-03-01"), said("b").from("2024-03")]),
        [
            run("a", None, Some("2024-03-01")),
            run("b", Some("2024-03"), None),
        ]
    );
}

/// No call stores such a Contribution, because `Contribute` refuses dates that
/// leave no time. `RULES.md` takes the date of a run from the dates of all the
/// statements of the property, with no exception for one that has no time.
#[test]
fn a_statement_with_no_time_gives_no_value_and_still_dates_a_run() {
    for end in ["2024-03-01", "2024-02"] {
        assert_eq!(
            reads([
                said("a").from("2024-03").to("2024-06"),
                said("b").from("2024-03-01").to(end),
            ]),
            [run("a", Some("2024-03-01"), Some("2024-06"))]
        );
    }
}

#[test]
fn a_known_at_reads_what_was_recorded_by_then() {
    let history = history([
        said("a").from("2024-01").recorded("2024-06-10"),
        said("b").from("2024-03").recorded("2024-06-20"),
    ]);
    let first = [run("a", Some("2024-01"), None)];
    let both = [
        run("a", Some("2024-01"), Some("2024-03")),
        run("b", Some("2024-03"), None),
    ];
    assert_eq!(runs(&history, Some("2024-06-09T23:59:59.999999Z")), []);
    assert_eq!(runs(&history, Some("2024-06-10")), first);
    assert_eq!(runs(&history, Some("2024-06-19T23:59:59.999999Z")), first);
    assert_eq!(runs(&history, Some("2024-06-20")), both);
    assert_eq!(runs(&history, None), both);
}

#[test]
fn a_retracted_episode_counts_only_at_a_known_at_before_its_retraction() {
    let history = history([said("a").recorded("2024-06-10").retracted("2024-06-20")]);
    let held = [run("a", None, None)];
    assert_eq!(runs(&history, Some("2024-06-10")), held);
    assert_eq!(runs(&history, Some("2024-06-19T23:59:59.999999Z")), held);
    assert_eq!(runs(&history, Some("2024-06-20")), []);
    assert_eq!(runs(&history, None), []);
}

#[test]
fn a_statement_whose_episode_is_gone_does_not_count() {
    let mut history = history([said("a"), said("b")]);
    history.episodes.remove(&EpisodeId(2));
    assert_eq!(runs(&history, None), [run("a", None, None)]);
}

#[test]
fn a_vaguer_date_reads_as_a_finer_one_inside_it() {
    let month = || said("a").from("2024-03");
    let day = || said("a").from("2024-03-15");
    assert_eq!(
        reads([month(), day()]),
        [run("a", Some("2024-03-15"), None)]
    );
    assert_eq!(
        reads([day(), month()]),
        [run("a", Some("2024-03-15"), None)]
    );
    // Without the finer statement, the vaguer one still says what it said.
    assert_eq!(reads([month()]), [run("a", Some("2024-03"), None)]);
}

#[test]
fn a_vaguer_end_reads_as_a_finer_one_inside_it() {
    // `b` ranks between the two, so only the narrowed end reaches 15 March.
    assert_eq!(
        reads([
            said("a").from("2024-02").to("2024-03-15"),
            said("b").from("2024-02").to("2024-06"),
            said("a").from("2024-01").to("2024-03"),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-03-15")),
            run("b", Some("2024-03-15"), Some("2024-06")),
        ]
    );
}

#[test]
fn a_date_outside_the_vaguer_one_narrows_nothing() {
    assert_eq!(
        reads([said("a").from("2024-03"), said("a").from("2024-04-15")]),
        [run("a", Some("2024-03"), None)]
    );
}

#[test]
fn a_vaguer_date_that_starts_in_a_finer_one_does_not_replace_it() {
    assert_eq!(
        reads([
            said("a").from("2024-03-01").dated_by_reference(),
            said("a").from("2024-03").authority(1),
        ]),
        [run("a", Some("2024-03-01"), None)]
    );
}

#[test]
fn a_date_from_the_reference_time_can_be_narrowed_and_narrows_nothing() {
    assert_eq!(
        reads([
            said("a").from("2024-03"),
            said("a").from("2024-03-15").dated_by_reference(),
        ]),
        [run("a", Some("2024-03"), None)]
    );
    assert_eq!(
        reads([
            said("a").from("2024-03").dated_by_reference(),
            said("a").from("2024-03-15"),
        ]),
        [run("a", Some("2024-03-15"), None)]
    );
}

#[test]
fn a_lower_authority_narrows_nothing_and_a_higher_one_does() {
    assert_eq!(
        reads([
            said("a").from("2024-03").authority(1),
            said("a").from("2024-03-15"),
        ]),
        [run("a", Some("2024-03"), None)]
    );
    assert_eq!(
        reads([
            said("a").from("2024-03"),
            said("a").from("2024-03-15").authority(1),
        ]),
        [run("a", Some("2024-03-15"), None)]
    );
}

#[test]
fn another_value_narrows_nothing() {
    assert_eq!(
        reads([
            said("a").from("2024-03"),
            said("b").from("2024-03-15").to("2024-03-20"),
        ]),
        [
            run("a", Some("2024-03"), Some("2024-03-15")),
            run("b", Some("2024-03-15"), Some("2024-03-20")),
            run("a", Some("2024-03-20"), None),
        ]
    );
}

#[test]
fn a_time_that_does_not_overlap_narrows_nothing() {
    assert_eq!(
        reads([
            said("a").from("2024-01-01").to("2024-03"),
            said("a").from("2024-03-11").to("2024-03-14"),
        ]),
        [
            run("a", Some("2024-01-01"), Some("2024-03")),
            run("a", Some("2024-03-11"), Some("2024-03-14")),
        ]
    );
}

#[test]
fn a_time_that_starts_where_the_other_ends_narrows_nothing() {
    // `b` ranks between the two, so a narrowed end would reach 14 March.
    assert_eq!(
        reads([
            said("a").from("2024-03-01").to("2024-03-14"),
            said("b").from("2024-02").to("2024-06"),
            said("a").from("2024-01").to("2024-03"),
        ]),
        [
            run("a", Some("2024-01"), Some("2024-03")),
            run("b", Some("2024-03-01"), Some("2024-06")),
        ]
    );
}

#[test]
fn the_finest_date_narrows_even_when_a_vaguer_one_ranks_higher() {
    assert_eq!(
        reads([
            said("a").from("2024"),
            said("a").from("2024-03").to("2024-03-05").authority(1),
            said("a").from("2024-03-15").to("2024-03-18"),
        ]),
        [
            run("a", Some("2024-03"), Some("2024-03-05")),
            run("a", Some("2024-03-15"), None),
        ]
    );
}

#[test]
fn of_two_equally_fine_dates_the_higher_ranked_one_narrows() {
    assert_eq!(
        reads([
            said("a").from("2024-03"),
            said("a").from("2024-03-20").authority(1),
            said("a").from("2024-03-15").to("2024-03-18"),
        ]),
        [
            run("a", Some("2024-03-15"), Some("2024-03-18")),
            run("a", Some("2024-03-20"), None),
        ]
    );
}

#[test]
fn a_date_that_was_itself_narrowed_narrows_nothing_further() {
    // The second reads as 15 March. The first takes its "March" all the same,
    // and the third, which starts after the first ends, does not reach it.
    assert_eq!(
        reads([
            said("a").from("2024").to("2024-03-10"),
            said("a").from("2024-03"),
            said("a").from("2024-03-15"),
        ]),
        [
            run("a", Some("2024-03"), Some("2024-03-10")),
            run("a", Some("2024-03-15"), None),
        ]
    );
}

/// The value that the repeats below repeat.
fn january_to_june() -> Said {
    said("a")
        .from("2024-01-10")
        .to("2024-06-01")
        .reference("2024-01-10")
}

#[test]
fn a_repeat_takes_the_dates_around_its_reference_time() {
    let held = [run("a", Some("2024-01-10"), Some("2024-06-01"))];
    assert_eq!(
        reads([january_to_june(), said("a").reference("2024-05-01")]),
        held
    );
    // Stored order, and not rank, decides what a repeat can repeat.
    assert_eq!(
        reads([
            january_to_june().authority(1),
            said("a").reference("2024-05-01"),
        ]),
        held
    );
}

#[test]
fn an_undated_value_that_did_not_hold_at_its_reference_time_is_open() {
    assert_eq!(
        reads([january_to_june(), said("a").reference("2024-07-01")]),
        [run("a", None, None)]
    );
    // The first instant at which it no longer held.
    assert_eq!(
        reads([january_to_june(), said("a").reference("2024-06-01")]),
        [run("a", None, None)]
    );
}

#[test]
fn a_repeat_takes_nothing_from_a_statement_stored_later() {
    assert_eq!(
        reads([said("a").reference("2024-05-01"), january_to_june()]),
        [run("a", None, None)]
    );
}

#[test]
fn a_repeat_fills_only_the_side_it_did_not_state() {
    assert_eq!(
        reads([
            january_to_june(),
            said("a").from("2023-12").reference("2024-05-01"),
        ]),
        [run("a", Some("2023-12"), Some("2024-06-01"))]
    );
    assert_eq!(
        reads([
            january_to_june(),
            said("a").to("2024-08").reference("2024-05-01"),
        ]),
        [run("a", Some("2024-01-10"), Some("2024-08"))]
    );
}

#[test]
fn a_repeat_that_starts_after_its_reference_time_looks_where_it_starts() {
    assert_eq!(
        reads([
            january_to_june(),
            said("a").from("2024-07-01").reference("2024-05-01"),
        ]),
        [
            run("a", Some("2024-01-10"), Some("2024-06-01")),
            run("a", Some("2024-07-01"), None),
        ]
    );
}

#[test]
fn a_repeat_that_ends_by_its_reference_time_looks_just_before_its_end() {
    for reference in ["2024-06-01", "2024-07-01"] {
        assert_eq!(
            reads([
                january_to_june(),
                said("a").to("2024-06-01").reference(reference),
            ]),
            [run("a", Some("2024-01-10"), Some("2024-06-01"))]
        );
    }
}

#[test]
fn a_repeat_ends_where_the_reading_changed_to_another_value() {
    assert_eq!(
        reads([
            said("a").from("2024-01-10").reference("2024-01-10"),
            said("b").from("2024-06").reference("2024-04-01"),
            said("a").reference("2024-05-01"),
        ]),
        [
            run("a", Some("2024-01-10"), Some("2024-06")),
            run("b", Some("2024-06"), None),
        ]
    );
}

#[test]
fn a_value_that_was_outranked_at_the_reference_time_is_not_repeated() {
    assert_eq!(
        reads([
            january_to_june(),
            said("b").from("2024-03-01").authority(1),
            said("a").reference("2024-05-01"),
        ]),
        [
            run("a", None, Some("2024-03-01")),
            run("b", Some("2024-03-01"), None),
        ]
    );
}

#[test]
fn a_repeat_looks_from_its_start_as_a_finer_date_narrowed_it() {
    assert_eq!(
        reads([
            said("a").from("2024-03-15").to("2024-06-01"),
            said("a").from("2024-03").reference("2024-03-01"),
        ]),
        [run("a", Some("2024-03-15"), Some("2024-06-01"))]
    );
}

#[test]
fn a_date_from_the_reference_time_is_a_stated_date_of_a_repeat() {
    // Were its start not stated, the second would start on 10 January, and hide
    // `b` with its higher Authority.
    assert_eq!(
        reads([
            said("a").from("2024-01-10"),
            said("a")
                .from("2024-03-15")
                .dated_by_reference()
                .reference("2024-03-15")
                .authority(1),
            said("b").from("2024-02-01").to("2024-03-01"),
        ]),
        [
            run("a", Some("2024-01-10"), Some("2024-02-01")),
            run("b", Some("2024-02-01"), Some("2024-03-01")),
            run("a", Some("2024-03-01"), None),
        ]
    );
}
