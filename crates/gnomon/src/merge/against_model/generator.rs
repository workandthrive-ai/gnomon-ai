//! Random cases, and the history that running one stores.

use std::collections::BTreeMap;
use std::ops::Range;

use gnomon_model::statement::{
    Belief, Body, Call, Corrected, Date, Episode, EpisodeId, History, Instant, NewStatement,
    NodeId, Period, Place, Precision, Property, PropertyName, Run, Side, Statement, StatementId,
    Value,
};
use jiff::Timestamp;
use proptest::prelude::*;
use proptest::sample::{select, subsequence};

use super::Stored;

pub(super) const NODES: [Place; 2] = [Place::Node(NodeId(1)), Place::Node(NodeId(2))];

/// The instants that dates, Reference times and looks are drawn from. Each
/// gives a year, a month, a day and an instant. The first of a year or a month
/// gives several that start together, and the others give finer dates inside
/// them.
const INSTANTS: [&str; 7] = [
    "2024-01-01T00:00:00Z",
    "2024-01-15T00:00:00Z",
    "2024-01-15T12:00:00Z",
    "2024-02-01T00:00:00Z",
    "2024-02-10T00:00:00Z",
    "2024-03-01T00:00:00Z",
    "2023-12-31T00:00:00Z",
];

/// Recorded time 0. The others are whole microseconds after it, so a read at
/// each is also a read just before the next.
const FIRST_RECORDED: &str = "2024-06-01T00:00:00Z";

/// The ticks before the first write, at which a waiting Episode can arrive.
const ARRIVALS: u32 = 6;

fn instant(text: &str) -> Instant {
    let time: Timestamp = text.parse().expect("a timestamp");
    Instant::from_microsecond(time.as_microsecond()).expect("a year in range")
}

fn recorded(tick: u32) -> Instant {
    let first = instant(FIRST_RECORDED).microsecond();
    Instant::from_microsecond(first + i64::from(tick)).expect("a year in range")
}

fn property(name: &str) -> Property {
    Property::Named(PropertyName(name.into()))
}

// ---------------------------------------------------------------------------
// What is drawn. A call says what a caller would do with what it reads, so the
// call itself is made from belief when the case runs.

#[derive(Clone, Debug)]
pub(super) struct Case {
    episodes: Vec<DrawnEpisode>,
    writes: Vec<Write>,
}

/// An Episode, and what became of it.
#[derive(Clone, Debug)]
struct DrawnEpisode {
    reference: Instant,
    authority: i32,
    waited: Option<Waited>,
    gone: Option<Gone>,
}

/// It waited to be processed. The Statements of the writes that processed it
/// have the Recorded time of its arrival, and those of any later write the time
/// of that write.
#[derive(Clone, Copy, Debug)]
struct Waited {
    /// It arrived this many ticks before its first write.
    ticks: u32,
    /// The writes that processed it.
    writes: usize,
}

#[derive(Clone, Copy, Debug)]
struct Gone {
    /// After this many of the case's writes, counted round. Its own later calls
    /// are refused.
    after: usize,
    how: How,
}

#[derive(Clone, Copy, Debug)]
enum How {
    Retracted,
    /// What an Erasure leaves: neither the Episode nor its Statements, and
    /// nothing that names them.
    Erased,
    /// Other Statements still name the erased ones. "What counts" computes them
    /// as if they did not.
    ErasedStillNamed,
    /// Its Statements are still listed. "What counts" leaves them out.
    ErasedStillListed,
}

/// One write, which takes one number, by the Episode at this index, counted
/// round.
#[derive(Clone, Debug)]
struct Write {
    episode: usize,
    /// The ticks since the write before it.
    after: u32,
    calls: Vec<Drawn>,
}

#[derive(Clone, Debug)]
struct Drawn {
    node: usize,
    asks: Asks,
    /// Where its Statements go in the list, which is in any order.
    listed: usize,
}

type Values = Vec<(&'static str, &'static str)>;

#[derive(Clone, Debug)]
enum Asks {
    Contribute {
        values: Values,
        time: Time,
    },
    Correct {
        look: Look,
        values: Values,
        time: Time,
    },
    Retract {
        look: Look,
        properties: Vec<&'static str>,
    },
    MoveDate {
        look: Look,
        property: &'static str,
        side: Side,
        to: Stated,
    },
    End {
        properties: Vec<&'static str>,
        at: Stated,
    },
}

/// Where a caller looks, and what it saw there.
#[derive(Clone, Copy, Debug)]
struct Look {
    at: At,
    saw: Saw,
}

/// What a caller saw. Unless it is what is believed, something was stored since
/// it read.
#[derive(Clone, Copy, Debug)]
enum Saw {
    WhatIsBelieved,
    /// Another value, or a value where nothing is read now.
    Another,
    /// Nothing, whatever is read now. A caller that moves a date saw it on the
    /// other side.
    Nothing,
}

#[derive(Clone, Copy, Debug)]
enum At {
    Instant(Instant),
    /// Just inside one of the dates that the first property named reads,
    /// counted round. With no such date, at the first of [`INSTANTS`].
    Inside(usize),
}

#[derive(Clone, Copy, Debug)]
struct Time {
    from: Option<Stated>,
    to: Option<Stated>,
    /// The dates are put in order, so that they leave some time.
    ordered: bool,
}

#[derive(Clone, Copy, Debug)]
enum Stated {
    InWords(Instant, Precision),
    /// Taken from the Episode's Reference time.
    Reference(Precision),
    /// Where the first property named reads a date, counted round, as a caller
    /// says that saw it. With no such date, at the first of [`INSTANTS`].
    Read(usize, Precision),
}

impl Stated {
    fn date(self, reference: Instant, read: &[Instant]) -> Date {
        let (at, precision, from_reference) = match self {
            Stated::InWords(at, precision) => (at, precision, false),
            Stated::Reference(precision) => (reference, precision, true),
            Stated::Read(nth, precision) => (nth_of(read, nth), precision, false),
        };
        Date {
            period: Period::containing(at, precision),
            from_reference,
        }
    }
}

/// The nth, counted round. With none, the first of [`INSTANTS`].
fn nth_of(instants: &[Instant], nth: usize) -> Instant {
    match instants.len() {
        0 => instant(INSTANTS[0]),
        count => instants[nth % count],
    }
}

impl Time {
    fn dates(self, reference: Instant, read: &[Instant]) -> (Option<Date>, Option<Date>) {
        let [from, to] =
            [self.from, self.to].map(|side| side.map(|date| date.date(reference, read)));
        match (from, to) {
            (Some(a), Some(b)) if self.ordered && a.period.start() >= b.period.start() => {
                match a.period.start() == b.period.start() {
                    true => (from, None),
                    false => (to, from),
                }
            }
            _ => (from, to),
        }
    }
}

// ---------------------------------------------------------------------------
// From what is drawn to calls and Statements.

impl Case {
    /// The history that the calls of the case store. `believe` reads belief now,
    /// which the callers look at, and `store` gives what a call stores.
    /// The first error of either ends the run.
    pub(super) fn run<E>(
        &self,
        believe: impl Fn(&History, Place) -> Result<Belief, E>,
        mut store: impl FnMut(&History, &Call) -> Result<Stored, E>,
    ) -> Result<History, E> {
        let mut history = History {
            episodes: (0..)
                .map(EpisodeId)
                .zip(self.episodes.iter().map(|drawn| Episode {
                    reference: drawn.reference,
                    authority: drawn.authority,
                    retracted: None,
                }))
                .collect(),
            statements: Vec::new(),
        };
        // The arrival of each Episode, and how many writes it has made.
        let mut written: BTreeMap<usize, (u32, usize)> = BTreeMap::new();
        let mut now = ARRIVALS;
        for (number, write) in (1u64..).zip(&self.writes) {
            now += write.after;
            let index = write.episode % self.episodes.len();
            let drawn = &self.episodes[index];
            let waited = drawn.waited.unwrap_or(Waited {
                ticks: 0,
                writes: 0,
            });
            let (arrived, writes) = written.entry(index).or_insert((now - waited.ticks, 0));
            let time = match *writes < waited.writes {
                true => *arrived,
                false => now,
            };
            *writes += 1;

            let mut position = 0;
            for asked in &write.calls {
                let place = NODES[asked.node];
                let belief = believe(&history, place)?;
                let episode = EpisodeId(index as u128);
                let call = asked.call(episode, drawn.reference, &belief);
                let Ok(added) = store(&history, &call)? else {
                    continue;
                };
                let listed = asked.listed % (history.statements.len() + 1);
                let stored = added.into_iter().map(|NewStatement { place, body }| {
                    let statement = Statement {
                        id: id(number, position),
                        place,
                        episode,
                        recorded: recorded(time),
                        number,
                        position,
                        body,
                    };
                    position += 1;
                    statement
                });
                let stored: Vec<Statement> = stored.collect();
                history.statements.splice(listed..listed, stored);
            }

            for (index, drawn) in self.episodes.iter().enumerate() {
                match drawn.gone {
                    Some(gone) if gone.after % self.writes.len() + 1 == number as usize => {
                        gone.how.apply(&mut history, index, now);
                    }
                    _ => {}
                }
            }
        }
        Ok(history)
    }
}

/// An ID is opaque, so its order is not the stored order. [`stored_at`] is the
/// inverse.
pub(super) fn id(number: u64, position: u32) -> StatementId {
    StatementId((u128::from(number) << 32 | u128::from(position)).reverse_bits())
}

/// The number and the position of a Statement.
pub(super) fn stored_at(id: StatementId) -> (u128, u128) {
    let key = id.0.reverse_bits();
    (key >> 32, key & u128::from(u32::MAX))
}

impl How {
    fn apply(self, history: &mut History, index: usize, now: u32) {
        let id = EpisodeId(index as u128);
        if let How::Retracted = self {
            let episode = history.episodes.get_mut(&id).expect("gone once");
            episode.retracted = Some(recorded(now));
            return;
        }
        history.episodes.remove(&id);
        if let How::ErasedStillListed = self {
            return;
        }
        let (gone, mut left): (Vec<Statement>, _) =
            (history.statements.drain(..)).partition(|statement| statement.episode == id);
        if let How::Erased = self {
            let kept = |id: &StatementId| gone.iter().all(|statement| statement.id != *id);
            for statement in &mut left {
                match &mut statement.body {
                    Body::Correction { replaces, .. } => replaces.retain(kept),
                    Body::Retraction { targets } => targets.retain(kept),
                    Body::Bound { targets, .. } => targets.retain(|(id, _)| kept(id)),
                    _ => {}
                }
            }
        }
        history.statements = left;
    }
}

impl Drawn {
    /// The call that a caller makes who reads `belief`.
    fn call(&self, episode: EpisodeId, reference: Instant, belief: &Belief) -> Call {
        let place = NODES[self.node];
        let name = self.asks.first_property();
        let read = &dates_read(belief, name);
        match &self.asks {
            Asks::Contribute { values, time } => {
                let (from, to) = time.dates(reference, read);
                let value = |(name, value): &(&str, &str)| {
                    (PropertyName((*name).into()), Value((*value).into()))
                };
                Call::Contribute {
                    place,
                    episode,
                    values: values.iter().map(value).collect(),
                    from,
                    to,
                }
            }
            Asks::Correct { look, values, time } => {
                let (from, to) = time.dates(reference, read);
                let at = look.at(belief, name);
                let corrected = |(name, value): &(&str, &str)| {
                    let corrected = Corrected {
                        saw: look.saw(belief, name, at),
                        value: Value((*value).into()),
                    };
                    (PropertyName((*name).into()), corrected)
                };
                Call::Correct {
                    place,
                    episode,
                    at,
                    values: values.iter().map(corrected).collect(),
                    from,
                    to,
                }
            }
            Asks::Retract { look, properties } => {
                let at = look.at(belief, name);
                // A caller cannot name a property that it saw read nothing.
                let saw = |name: &&str| Some((property(name), look.saw(belief, name, at)?));
                Call::Retract {
                    place,
                    episode,
                    at,
                    saw: properties.iter().filter_map(saw).collect(),
                }
            }
            Asks::MoveDate { look, side, to, .. } => {
                let at = look.at(belief, name);
                let run = run_at(belief, name, at);
                let seen = |side| run.and_then(|run| date_on(run, side));
                // The other side when this one is open.
                let (side, seen) = match (seen(*side), seen(other(*side))) {
                    (None, Some(date)) => (other(*side), Some(date)),
                    (date, _) => (*side, date),
                };
                let seen = seen.unwrap_or(Period::containing(at, Precision::Day));
                let (side, saw) = match look.saw {
                    Saw::WhatIsBelieved => (side, seen),
                    Saw::Another => {
                        // The same start, at another precision.
                        let precision = match seen.precision() {
                            Precision::Day => Precision::Instant,
                            _ => Precision::Day,
                        };
                        (side, Period::containing(seen.start(), precision))
                    }
                    // The side it names has another date or is open.
                    Saw::Nothing => (other(side), seen),
                };
                Call::MoveDate {
                    place,
                    episode,
                    at,
                    property: property(name),
                    side,
                    saw,
                    to: to.date(reference, read),
                }
            }
            Asks::End { properties, at } => Call::End {
                place,
                episode,
                properties: properties.iter().map(|name| property(name)).collect(),
                at: at.date(reference, read),
            },
        }
    }
}

impl Asks {
    fn first_property(&self) -> &'static str {
        let first = match self {
            Asks::Contribute { values, .. } | Asks::Correct { values, .. } => {
                values.first().map(|(name, _)| *name)
            }
            Asks::Retract { properties, .. } | Asks::End { properties, .. } => {
                properties.first().copied()
            }
            Asks::MoveDate { property, .. } => Some(*property),
        };
        first.unwrap_or("p")
    }
}

/// The starts of the dates that a property reads.
fn dates_read(belief: &Belief, name: &str) -> Vec<Instant> {
    let dates = runs(belief, name).iter().flat_map(|run| [run.from, run.to]);
    dates.flatten().map(Period::start).collect()
}

fn other(side: Side) -> Side {
    match side {
        Side::From => Side::To,
        Side::To => Side::From,
    }
}

fn date_on(run: &Run, side: Side) -> Option<Period> {
    match side {
        Side::From => run.from,
        Side::To => run.to,
    }
}

fn runs<'a>(belief: &'a Belief, name: &str) -> &'a [Run] {
    (belief.properties.get(&property(name))).map_or(&[], Vec::as_slice)
}

fn run_at<'a>(belief: &'a Belief, name: &str, at: Instant) -> Option<&'a Run> {
    runs(belief, name).iter().find(|run| {
        run.from.is_none_or(|from| from.start() <= at) && run.to.is_none_or(|to| at < to.start())
    })
}

impl Look {
    fn at(&self, belief: &Belief, name: &str) -> Instant {
        let nth = match self.at {
            At::Instant(at) => return at,
            At::Inside(nth) => nth,
        };
        let inside = runs(belief, name).iter().flat_map(|run| {
            let last = run.to.map(|to| to.start().just_before());
            run.from.map(Period::start).into_iter().chain(last)
        });
        nth_of(&inside.collect::<Vec<_>>(), nth)
    }

    /// What the caller saw there.
    fn saw(&self, belief: &Belief, name: &str, at: Instant) -> Option<Value> {
        match self.saw {
            Saw::WhatIsBelieved => run_at(belief, name, at).map(|run| run.value.clone()),
            Saw::Another => Some(Value("stale".into())),
            Saw::Nothing => None,
        }
    }
}

// ---------------------------------------------------------------------------
// The strategies.

pub(super) fn case() -> impl Strategy<Value = Case> {
    let any_calls = proptest::collection::vec(write(asks().boxed(), 15), 1..14);
    let contributions = proptest::collection::vec(write(contribute().boxed(), 9), 1..14);
    let writes = prop_oneof![
        2 => (write(contribute().boxed(), 15), any_calls).prop_map(|(first, mut writes)| {
            writes.insert(0, first);
            writes
        }),
        1 => contributions,
    ];
    let in_any_order =
        (drawn_episodes(1..7, 1), writes).prop_map(|(episodes, writes)| Case { episodes, writes });
    prop_oneof![1 => in_any_order, 1 => aimed()]
}

/// A call about the property `p`, for the lists in [`aimed`].
#[derive(Clone, Copy, Debug)]
enum Step {
    /// A value, its start and its end.
    Contribute(&'static str, On, On),
    Correct(&'static str, On, On),
    /// Of what is read after every date.
    Retract,
    /// The side moved, and the new date.
    MoveDate(Side, On),
    /// The start of what is read after every date, and the new date.
    MoveLast(On),
    /// Its date.
    End(On),
}

/// A side in a [`Step`].
#[derive(Clone, Copy, Debug)]
enum On {
    Open,
    /// Stated half the time, or always where a call needs a date.
    Any,
    /// The nth of the three instants that the dates of a list are from, or the
    /// day it is in.
    Nth(usize),
    /// The Episode's Reference time, or the day it is in.
    Reference,
    /// A date that is read, or the day it is in.
    Read,
    /// The month or the year of a date that is read.
    Around,
}

/// A list of calls, each with the Authority of its Episode, if the list needs
/// one.
#[derive(Clone, Debug)]
struct Steps {
    calls: Vec<(Option<i32>, Step)>,
    /// The Episode of this call is retracted after the last one.
    retracted: Option<usize>,
}

/// Lists of calls, each for something that calls in any order rarely reach.
/// Each call is by an Episode of its own. The dates in words are from three
/// instants, earliest first, so that they meet.
fn aimed() -> impl Strategy<Value = Case> {
    use On::{Any, Around, Nth, Open, Read, Reference};
    use Side::{From, To};
    use Step::{Contribute, Correct, End, MoveDate, MoveLast, Retract};
    let steps = |calls| Steps {
        calls,
        retracted: None,
    };
    let of_any_authority = |calls: Vec<Step>| steps(calls.into_iter().map(|s| (None, s)).collect());
    // A run that ends only because a retracted Correction rejects up to there
    // has no date to move.
    let ended_by_a_rejection = of_any_authority(vec![
        Contribute("a", Any, Open),
        Correct("b", Nth(2), Open),
        Retract,
        MoveDate(To, Any),
    ]);
    // A statement is behind the reading, and a Correction that stays rejects it
    // on the date moved.
    let behind_the_reading = of_any_authority(vec![
        Contribute("a", Any, Nth(1)),
        Contribute("a", Nth(1), Open),
        Correct("b", Nth(0), Nth(2)),
        Contribute("a", Nth(1), Open),
        MoveLast(Any),
    ]);
    // A Correction that says nothing, and then an End or a repeat.
    let says_nothing = of_any_authority(vec![
        Contribute("a", Any, Any),
        Correct("b", Any, Any),
        Correct("b", Any, Any),
        End(Any),
        End(Any),
        Contribute("b", Open, Open),
    ]);
    // A later Correction names one that says nothing once a date has moved. The
    // second End is a finer end of that one alone, which is in no base, so the
    // first End does not take its date (#808).
    let named_and_then_says_nothing = steps(vec![
        (Some(1), Contribute("a", Nth(0), Open)),
        (Some(-1), Correct("a", Open, Nth(1))),
        (Some(0), End(Any)),
        (Some(0), End(Nth(2))),
        (Some(1), Correct("b", Open, Nth(2))),
        (Some(1), MoveDate(From, Nth(1))),
    ]);
    // Two Ends inside the end of a Correction that does not take them back: one
    // ranks above it, and the other is later.
    let ends_that_stay = steps(vec![
        (Some(0), Contribute("a", Open, Open)),
        (Some(2), End(Any)),
        (Some(1), Correct("b", Open, Any)),
        (Some(0), End(Any)),
    ]);
    // The end is moved and moved back, and then the start is moved to where the
    // second move put the end. Without the move back, those two would leave no
    // time, so the lower one does nothing, and the first move sets the end.
    let moves_that_leave_no_time = Steps {
        retracted: Some(3),
        ..steps(vec![
            (Some(0), Contribute("a", Nth(0), Nth(2))),
            (Some(0), MoveDate(To, Any)),
            (Some(0), MoveDate(To, Nth(1))),
            (Some(0), MoveDate(To, Nth(2))),
            (Some(0), MoveDate(From, Nth(1))),
        ])
    };
    // The end is moved to where the start was before it was moved. Without the
    // move of the start, the end goes back to the date held, and the first move
    // of it is not tried again.
    let goes_back = Steps {
        retracted: Some(2),
        ..steps(vec![
            (Some(0), Contribute("a", Nth(1), Nth(2))),
            (Some(0), MoveDate(To, Any)),
            (Some(0), MoveDate(From, Nth(0))),
            (Some(0), MoveDate(To, Nth(1))),
        ])
    };
    // A date from the Reference time is moved to itself, in words. It keeps its
    // mark, so the vaguer date does not read as it.
    let moved_to_itself = steps(vec![
        (Some(0), Contribute("a", Reference, Open)),
        (Some(0), MoveDate(From, Read)),
        (Some(0), Contribute("a", Around, Open)),
    ]);
    // A Correction takes back two finer ends, and then a repeat leaves the End
    // out of its base.
    let two_finer_ends = steps(vec![
        (Some(0), Contribute("a", Open, Nth(2))),
        (Some(0), End(Nth(1))),
        (Some(0), Correct("b", Open, Around)),
        (Some(1), Contribute("a", Any, Any)),
    ]);
    // The same, where the finer end is an End that was moved.
    let moved_end_taken_back = steps(vec![
        (Some(0), Contribute("a", Open, Open)),
        (Some(0), End(Nth(1))),
        (Some(0), MoveDate(To, Any)),
        (Some(0), Correct("b", Open, Around)),
        (Some(1), Contribute("a", Open, Any)),
    ]);
    // The same again. A named value starts where the Correction's stated end
    // starts, so it stays rejected there, and it does not go with a move of that
    // end.
    let taken_back_past_a_start = steps(vec![
        (Some(0), Contribute("a", Open, Open)),
        (Some(0), Contribute("a", Nth(0), Open)),
        (Some(0), End(Nth(1))),
        (Some(0), Correct("b", Open, Around)),
        (Some(0), MoveDate(To, Any)),
    ]);
    // A date that is rejected only because the rejection goes on to it does not
    // narrow a later one.
    let taken_back_narrows_nothing = steps(vec![
        (Some(0), Contribute("a", Open, Nth(1))),
        (Some(0), Correct("b", Open, Around)),
        (Some(0), Contribute("a", Open, Around)),
    ]);
    // A Correction is cut by two dates that start together, the finer of lower
    // Authority, so that the other does not read as it.
    let cut_by_the_finest = steps(vec![
        (Some(1), Contribute("a", Nth(0), Nth(2))),
        (Some(0), Contribute("a", Nth(0), Nth(2))),
        (Some(1), Correct("b", Open, Open)),
    ]);
    // An End lasts until an End of lower Authority, and a value that starts
    // there ranks between the two.
    let end_before_a_lower_end = steps(vec![
        (Some(0), Contribute("a", Any, Open)),
        (Some(0), End(Nth(2))),
        (Some(1), End(Nth(1))),
        (Some(0), Contribute("b", Nth(2), Open)),
    ]);
    let lists = prop_oneof![
        3 => Just(ended_by_a_rejection),
        3 => Just(behind_the_reading),
        2 => Just(says_nothing),
        5 => Just(named_and_then_says_nothing),
        3 => Just(ends_that_stay),
        3 => Just(moves_that_leave_no_time),
        2 => Just(goes_back),
        2 => Just(moved_to_itself),
        2 => Just(two_finer_ends),
        2 => Just(moved_end_taken_back),
        3 => Just(taken_back_past_a_start),
        2 => Just(taken_back_narrows_nothing),
        2 => Just(cut_by_the_finest),
        1 => Just(end_before_a_lower_end),
    ];
    let instants = subsequence(INSTANTS.to_vec(), 3);
    let writes = (lists, instants).prop_flat_map(|(steps, mut instants)| {
        instants.sort_unstable();
        let writes = steps
            .calls
            .into_iter()
            .enumerate()
            .map(|(episode, (by, step))| {
                (0..3u32, step.asks(&instants), any::<usize>()).prop_map(
                    move |(after, asks, listed)| {
                        let write = Write {
                            episode,
                            after,
                            calls: vec![Drawn {
                                node: 0,
                                asks,
                                listed,
                            }],
                        };
                        (by, write)
                    },
                )
            });
        (writes.collect::<Vec<_>>(), Just(steps.retracted))
    });
    (drawn_episodes(6..7, 5), writes).prop_map(|(mut episodes, (writes, retracted))| {
        for (episode, (by, _)) in episodes.iter_mut().zip(&writes) {
            episode.authority = by.unwrap_or(episode.authority);
        }
        if let Some(call) = retracted {
            episodes[call].gone = Some(Gone {
                after: writes.len() - 1,
                how: How::Retracted,
            });
        }
        Case {
            episodes,
            writes: writes.into_iter().map(|(_, write)| write).collect(),
        }
    })
}

/// After every date, by a caller that saw what is believed.
const LAST: Look = Look {
    at: At::Instant(Instant::MAX),
    saw: Saw::WhatIsBelieved,
};

impl Step {
    fn asks(self, instants: &[&'static str]) -> BoxedStrategy<Asks> {
        let time = |from: On, to: On| {
            (from.stated(instants), to.stated(instants)).prop_map(|(from, to)| Time {
                from,
                to,
                ordered: true,
            })
        };
        match self {
            Step::Contribute(value, from, to) => time(from, to)
                .prop_map(move |time| Asks::Contribute {
                    values: vec![("p", value)],
                    time,
                })
                .boxed(),
            Step::Correct(value, from, to) => (aimed_look(), time(from, to))
                .prop_map(move |(look, time)| Asks::Correct {
                    look,
                    values: vec![("p", value)],
                    time,
                })
                .boxed(),
            Step::Retract => Just(Asks::Retract {
                look: LAST,
                properties: vec!["p"],
            })
            .boxed(),
            Step::MoveDate(side, to) => {
                move_date(aimed_look(), Just("p"), Just(side), to.date(instants)).boxed()
            }
            Step::MoveLast(to) => {
                move_date(Just(LAST), Just("p"), Just(Side::From), to.date(instants)).boxed()
            }
            Step::End(at) => (at.date(instants))
                .prop_map(|at| Asks::End {
                    properties: vec!["p"],
                    at,
                })
                .boxed(),
        }
    }
}

impl On {
    fn stated(self, instants: &[&'static str]) -> BoxedStrategy<Option<Stated>> {
        match self {
            On::Open => Just(None).boxed(),
            On::Any => proptest::option::of(self.date(instants)).boxed(),
            On::Nth(_) | On::Reference | On::Read | On::Around => {
                self.date(instants).prop_map(Some).boxed()
            }
        }
    }

    fn date(self, instants: &[&'static str]) -> BoxedStrategy<Stated> {
        let fine = select(vec![Precision::Day, Precision::Instant]);
        let read =
            |precision| (any::<usize>(), precision).prop_map(|(nth, at)| Stated::Read(nth, at));
        match self {
            On::Open | On::Any => stated(instants).boxed(),
            On::Nth(nth) => {
                let at = instant(instants[nth]);
                fine.prop_map(move |precision| Stated::InWords(at, precision))
                    .boxed()
            }
            On::Reference => fine.prop_map(Stated::Reference).boxed(),
            On::Read => read(fine).boxed(),
            On::Around => read(select(vec![Precision::Year, Precision::Month])).boxed(),
        }
    }
}

/// The higher `alike` is, the more Episodes share one Reference time, have no
/// Authority and stay, so that the Recorded time and the stored order decide.
fn drawn_episodes(count: Range<usize>, alike: u32) -> impl Strategy<Value = Vec<DrawnEpisode>> {
    any_instant().prop_flat_map(move |shared| {
        let reference = prop_oneof![alike => Just(shared), 1 => any_instant()];
        proptest::collection::vec(drawn_episode(reference, alike), count.clone())
    })
}

fn drawn_episode(
    reference: impl Strategy<Value = Instant>,
    alike: u32,
) -> impl Strategy<Value = DrawnEpisode> {
    let waited = (0..=ARRIVALS, 1..3usize).prop_map(|(ticks, writes)| Waited { ticks, writes });
    let how = prop_oneof![
        3 => Just(How::Retracted),
        1 => Just(How::Erased),
        1 => Just(How::ErasedStillNamed),
        1 => Just(How::ErasedStillListed),
    ];
    let gone = (0..14usize, how).prop_map(|(after, how)| Gone { after, how });
    (
        reference,
        // 0 is what an Episode with no Authority has.
        prop_oneof![4 * alike => Just(0), 2 => Just(1), 1 => Just(-1)],
        proptest::option::weighted(0.4, waited),
        proptest::option::weighted(0.25 / f64::from(alike), gone),
    )
        .prop_map(|(reference, authority, waited, gone)| DrawnEpisode {
            reference,
            authority,
            waited,
            gone,
        })
}

/// One of [`INSTANTS`], or the instant just before it. There a repeat looks at
/// what held until then.
fn any_instant() -> impl Strategy<Value = Instant> {
    (select(&INSTANTS[..]), any::<bool>()).prop_map(|(at, just_before)| match just_before {
        false => instant(at),
        true => instant(at).just_before(),
    })
}

/// One to three calls, all but one in `second` of them about the first Node.
fn write(asks: BoxedStrategy<Asks>, second: u32) -> impl Strategy<Value = Write> {
    let node = prop_oneof![second - 1 => Just(0usize), 1 => Just(1)];
    let drawn = (node, asks, any::<usize>())
        .prop_map(|(node, asks, listed)| Drawn { node, asks, listed })
        .boxed();
    let calls = prop_oneof![
        3 => proptest::collection::vec(drawn.clone(), 1),
        1 => proptest::collection::vec(drawn, 2..4),
    ];
    (0..7usize, 0..3u32, calls).prop_map(|(episode, after, calls)| Write {
        episode,
        after,
        calls,
    })
}

/// Any of the calls.
fn asks() -> impl Strategy<Value = Asks> {
    prop_oneof![
        5 => contribute(),
        3 => (look(), values(), time(ANY, &INSTANTS))
            .prop_map(|(look, values, time)| Asks::Correct { look, values, time }),
        1 => (look(), properties())
            .prop_map(|(look, properties)| Asks::Retract { look, properties }),
        3 => move_date(look(), one_property(), select(&[Side::From, Side::To][..]), stated(&INSTANTS)),
        2 => (properties(), stated(&INSTANTS)).prop_map(|(properties, at)| Asks::End { properties, at }),
    ]
}

fn contribute() -> impl Strategy<Value = Asks> {
    (values(), time(ANY, &INSTANTS)).prop_map(|(values, time)| Asks::Contribute { values, time })
}

fn move_date(
    look: impl Strategy<Value = Look>,
    property: impl Strategy<Value = &'static str>,
    side: impl Strategy<Value = Side>,
    to: impl Strategy<Value = Stated>,
) -> impl Strategy<Value = Asks> {
    (look, property, side, to).prop_map(|(look, property, side, to)| Asks::MoveDate {
        look,
        property,
        side,
        to,
    })
}

/// Mostly "a", so that Statements often agree.
fn value() -> impl Strategy<Value = &'static str> {
    prop_oneof![6 => Just("a"), 2 => Just("b"), 1 => Just("c")]
}

fn values() -> impl Strategy<Value = Values> {
    prop_oneof![
        32 => value().prop_map(|p| vec![("p", p)]),
        4 => value().prop_map(|q| vec![("q", q)]),
        4 => (value(), value()).prop_map(|(p, q)| vec![("p", p), ("q", q)]),
        1 => Just(vec![]),
    ]
}

fn one_property() -> impl Strategy<Value = &'static str> {
    prop_oneof![9 => Just("p"), 1 => Just("q")]
}

fn properties() -> impl Strategy<Value = Vec<&'static str>> {
    prop_oneof![
        32 => one_property().prop_map(|name| vec![name]),
        6 => Just(vec!["p", "q"]),
        1 => Just(vec![]),
    ]
}

/// One caller in 12 saw something else than what is believed.
fn look() -> impl Strategy<Value = Look> {
    let at = prop_oneof![
        2 => any_instant().prop_map(At::Instant),
        // After every date.
        1 => Just(At::Instant(Instant::MAX)),
        3 => any::<usize>().prop_map(At::Inside),
    ];
    let saw = prop_oneof![
        22 => Just(Saw::WhatIsBelieved),
        1 => Just(Saw::Another),
        1 => Just(Saw::Nothing),
    ];
    (at, saw).prop_map(|(at, saw)| Look { at, saw })
}

/// Mostly just inside a date that is read, by a caller that saw what is
/// believed.
fn aimed_look() -> impl Strategy<Value = Look> {
    let at = prop_oneof![
        1 => any_instant().prop_map(At::Instant),
        4 => any::<usize>().prop_map(At::Inside),
    ];
    at.prop_map(|at| Look {
        at,
        saw: Saw::WhatIsBelieved,
    })
}

/// How often each side is stated, mostly.
const ANY: [f64; 2] = [0.6, 0.5];

/// A start and an end, each stated as often as `sides` says.
fn time([from, to]: [f64; 2], instants: &[&'static str]) -> impl Strategy<Value = Time> + use<> {
    (
        proptest::option::weighted(from, stated(instants)),
        proptest::option::weighted(to, stated(instants)),
        proptest::bool::weighted(0.9),
    )
        .prop_map(|(from, to, ordered)| Time { from, to, ordered })
}

/// A date in words is at one of `instants`.
fn stated(instants: &[&'static str]) -> impl Strategy<Value = Stated> + use<> {
    prop_oneof![
        16 => (select(instants.to_vec()), precision())
            .prop_map(|(at, precision)| Stated::InWords(instant(at), precision)),
        // One microsecond before another date.
        1 => select(instants.to_vec())
            .prop_map(|at| Stated::InWords(instant(at).just_before(), Precision::Instant)),
        4 => precision().prop_map(Stated::Reference),
        4 => (any::<usize>(), precision()).prop_map(|(nth, at)| Stated::Read(nth, at)),
    ]
}

fn precision() -> impl Strategy<Value = Precision> {
    select(vec![
        Precision::Year,
        Precision::Month,
        Precision::Day,
        Precision::Instant,
    ])
}
