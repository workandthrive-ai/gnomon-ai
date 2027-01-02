//! Random cases, and the history that running one stores.

use std::collections::BTreeMap;
use std::ops::Range;

use gnomon_model::statement::{
    Belief, Body, Call, Corrected, Date, EdgeId, Episode, EpisodeId, History, Instant,
    NewStatement, NodeId, Period, Place, Precision, Property, PropertyName, Run, Side, Statement,
    StatementId, Value,
};
use jiff::Timestamp;
use proptest::prelude::*;
use proptest::sample::{select, subsequence};

use super::Stored;

/// What the calls are about, each named by its index here. Most are about the
/// first Node, or about the first two Edges, of which one can replace the other.
pub(super) const PLACES: [Place; 5] = [
    Place::Node(NodeId(1)),
    Place::Node(NodeId(2)),
    Place::Edge(EdgeId(1)),
    Place::Edge(EdgeId(2)),
    Place::Edge(EdgeId(3)),
];
const NODE: usize = 0;
const EDGE: usize = 2;
const NEWER: usize = 3;

/// Stands for [`Property::Holds`] among the names of properties.
const HOLDS: &str = "Holds";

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

/// Names, each row with spellings of one Alias or with names that look alike and
/// are not one. The blank ones are no name.
const NAMES: [&[&str]; 5] = [
    &["Ada", "ada", " ADA ", "\tAda\n", "aDa"],
    // The last is spelled with a combining accent, which makes it another name.
    &[
        "Émile",
        "émile",
        "\u{a0}ÉMILE",
        "éMILE\u{3000}",
        "E\u{301}mile",
    ],
    // In lower case a capital sigma at the end of a word is another letter than
    // one that stands alone, so the last is another name.
    &["ΟΔΟΣ", " οδος", "Οδος ", "οδοσ"],
    // The capitals of ß are two letters, which are another name.
    &["Straße", "STRAẞE", " straße", "STRASSE"],
    &["", "  ", "\u{3000}\t"],
];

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
    match name {
        HOLDS => Property::Holds,
        _ => Property::Named(PropertyName(name.into())),
    }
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
    /// Of [`PLACES`].
    place: usize,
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
    AddAlias(&'static str),
    RetractAlias(Called),
    Replace(By),
}

/// What replaced an Edge.
#[derive(Clone, Copy, Debug)]
enum By {
    /// The other of the first two Edges.
    TheOther,
    /// The third, which mostly never holds.
    TheThird,
    Itself,
}

/// The name that a caller says a Node was never known by.
#[derive(Clone, Copy, Debug)]
enum Called {
    /// Whether or not the Node has it.
    Name(&'static str),
    /// One that it has, counted round, as it is or in another spelling. With
    /// none, the first of [`NAMES`].
    Known(usize, Spelling),
}

#[derive(Clone, Copy, Debug)]
enum Spelling {
    AsItIs,
    /// In capitals, and with outer spaces.
    Another,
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
                let place = PLACES[asked.place];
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
        let place = PLACES[self.place];
        let name = self.asks.first_property(place);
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
            Asks::AddAlias(name) => Call::AddAlias {
                node: node(place),
                episode,
                name: (*name).into(),
            },
            Asks::RetractAlias(called) => Call::RetractAlias {
                node: node(place),
                episode,
                name: called.name(belief),
            },
            Asks::Replace(newer) => Call::Replace {
                older: edge(place),
                newer: edge(match newer {
                    By::TheOther if self.place == EDGE => PLACES[NEWER],
                    By::TheOther => PLACES[EDGE],
                    By::TheThird => PLACES[NEWER + 1],
                    By::Itself => place,
                }),
                episode,
            },
        }
    }
}

fn node(place: Place) -> NodeId {
    match place {
        Place::Node(node) => node,
        Place::Edge(_) => panic!("an Alias is drawn for an Edge"),
    }
}

fn edge(place: Place) -> EdgeId {
    match place {
        Place::Edge(edge) => edge,
        Place::Node(_) => panic!("a Replacement is drawn for a Node"),
    }
}

impl Called {
    fn name(self, belief: &Belief) -> String {
        let (nth, spelling) = match self {
            Called::Name(name) => return name.into(),
            Called::Known(nth, spelling) => (nth, spelling),
        };
        let known = belief.aliases.iter().nth(nth % belief.aliases.len().max(1));
        let name = known.map_or(NAMES[0][0], String::as_str);
        match spelling {
            Spelling::AsItIs => name.into(),
            Spelling::Another => format!(" {}\t", name.to_uppercase()),
        }
    }
}

impl Asks {
    /// The property that a caller looks at. With none named, that is whether an
    /// Edge holds.
    fn first_property(&self, place: Place) -> &'static str {
        let first = match self {
            Asks::Contribute { values, .. } | Asks::Correct { values, .. } => {
                values.first().map(|(name, _)| *name)
            }
            Asks::Retract { properties, .. } | Asks::End { properties, .. } => {
                properties.first().copied()
            }
            Asks::MoveDate { property, .. } => Some(*property),
            Asks::AddAlias(_) | Asks::RetractAlias(_) | Asks::Replace(_) => None,
        };
        first.unwrap_or(match place {
            Place::Node(_) => "p",
            Place::Edge(_) => HOLDS,
        })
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
    prop_oneof![
        4 => in_any_order(drawn_episodes(1..7, 1), about_nodes()),
        5 => in_any_order(drawn_episodes(1..7, 1), about_edges()),
        7 => in_any_order(alias_episodes(), about_aliases()),
        22 => aimed(),
    ]
}

fn in_any_order(
    episodes: impl Strategy<Value = Vec<DrawnEpisode>>,
    writes: impl Strategy<Value = Vec<Write>>,
) -> impl Strategy<Value = Case> {
    (episodes, writes).prop_map(|(episodes, writes)| Case { episodes, writes })
}

/// Mostly alike, so that often the Recorded time decides.
fn alias_episodes() -> impl Strategy<Value = Vec<DrawnEpisode>> {
    prop_oneof![1 => drawn_episodes(1..7, 1), 2 => drawn_episodes(1..7, 6)]
}

/// Mostly about the first Node. All but one in `second` are.
fn a_node(second: u32) -> impl Strategy<Value = usize> {
    prop_oneof![second - 1 => Just(NODE), 1 => Just(NODE + 1)]
}

fn about_nodes() -> impl Strategy<Value = Vec<Write>> {
    let any_calls = proptest::collection::vec(write(a_node(15), asks(Of::Node)), 1..14);
    let contributions = proptest::collection::vec(write(a_node(9), contribute(Of::Node)), 1..14);
    prop_oneof![
        2 => (write(a_node(15), contribute(Of::Node)), any_calls).prop_map(|(first, mut writes)| {
            writes.insert(0, first);
            writes
        }),
        1 => contributions,
    ]
}

/// The first two Edges are each said to hold, and then come any calls.
fn about_edges() -> impl Strategy<Value = Vec<Write>> {
    let any_edge = prop_oneof![7 => Just(EDGE), 5 => Just(NEWER), 1 => Just(NEWER + 1)];
    (
        write(Just(EDGE), contribute(Of::Edge)),
        write(Just(NEWER), contribute(Of::Edge)),
        proptest::collection::vec(write(any_edge, asks(Of::Edge)), 1..13),
    )
        .prop_map(|(first, second, writes)| [first, second].into_iter().chain(writes).collect())
}

/// So many that several are of one name, and now and then another call.
fn about_aliases() -> impl Strategy<Value = Vec<Write>> {
    let asks = prop_oneof![12 => alias(), 1 => asks(Of::Node)];
    proptest::collection::vec(write(a_node(15), asks), 7..16)
}

/// A call about one property, for the lists in [`aimed`].
#[derive(Clone, Copy, Debug)]
enum Step {
    /// A value, its start and its end.
    Contribute(&'static str, On, On),
    Correct(&'static str, On, On),
    /// The same, of what is read there.
    CorrectAt(Look, &'static str, On, On),
    /// Of what is read after every date.
    Retract,
    /// The side moved, and the new date.
    MoveDate(Side, On),
    /// The start of what is read after every date, and the new date.
    MoveLast(On),
    /// Its date.
    End(On),
    Replace(By),
}

/// The index in [`PLACES`] of what a call is about, and the property.
type About = (usize, &'static str);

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
    /// The month or the year of the nth of the three instants.
    AroundNth(usize),
}

/// A list of calls, each with the Authority of its Episode, if the list needs
/// one.
#[derive(Clone, Debug)]
struct Steps {
    calls: Vec<(Option<i32>, About, Step)>,
    /// What becomes of the Episode of this call after the last one.
    gone: Option<(usize, How)>,
    /// That happens before the last call instead. The Episode of the last call
    /// had then waited, since before the others were written.
    gone_before_the_last: bool,
    /// The Reference time of every Episode, if the list needs one.
    reference: Option<&'static str>,
}

/// Before and after every date in [`INSTANTS`].
const BEFORE: &str = "2023-06-01T00:00:00Z";
const AFTER: &str = "2024-05-01T00:00:00Z";

/// Lists of calls, each for something that calls in any order rarely reach.
/// Each call is by an Episode of its own. The dates in words are from three
/// instants, earliest first, so that they meet.
fn aimed() -> impl Strategy<Value = Case> {
    use By::{TheOther, TheThird};
    use On::{Any, Around, AroundNth, Nth, Open, Read, Reference};
    use Side::{From, To};
    use Step::{Contribute, Correct, CorrectAt, End, MoveDate, MoveLast, Replace, Retract};
    let steps = |calls: Vec<(Option<i32>, Step)>| Steps {
        calls: (calls.into_iter())
            .map(|(by, step)| (by, (NODE, "p"), step))
            .collect(),
        gone: None,
        gone_before_the_last: false,
        reference: None,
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
    // An End inside the end of a Correction that is stored before it and ranks
    // above it, so only the stored order says that it is not taken back.
    let end_after_the_correction = steps(vec![
        (Some(0), Contribute("a", Open, Open)),
        (Some(1), Correct("b", Open, AroundNth(1))),
        (Some(0), End(Nth(1))),
    ]);
    // The end is moved and moved back, and then the start is moved to where the
    // second move put the end. Without the move back, those two would leave no
    // time, so the lower one does nothing, and the first move sets the end. The
    // end held is not that of the first move, so belief tells which one sets it.
    let moves_that_leave_no_time = Steps {
        gone: Some((3, How::Retracted)),
        ..steps(vec![
            (Some(0), Contribute("a", Nth(0), Nth(1))),
            (Some(0), MoveDate(To, Nth(2))),
            (Some(0), MoveDate(To, Nth(1))),
            (Some(0), MoveDate(To, Nth(2))),
            (Some(0), MoveDate(From, Nth(1))),
        ])
    };
    // The end is moved to where the start was before it was moved. Without the
    // move of the start, the end goes back to the date held, and the first move
    // of it is not tried again.
    let goes_back = Steps {
        gone: Some((2, How::Retracted)),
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
    // A Correction takes back an end that what it names has only after step 4,
    // because an earlier Correction was cut to it.
    let taken_back_after_a_cut = steps(vec![
        (Some(0), Contribute("a", Any, Nth(1))),
        (Some(0), Correct("b", Open, Open)),
        (Some(0), Correct("b", Open, Around)),
    ]);
    // A repeat takes a start, and then its source is corrected (#811). The
    // Correction names both and is cut to the start that the repeat took.
    let source_corrected_later = Steps {
        reference: Some(AFTER),
        ..steps(vec![
            (Some(0), Contribute("a", Nth(0), Open)),
            (Some(0), Contribute("a", Open, Open)),
            (Some(0), CorrectAt(LAST, "b", Any, Open)),
        ])
    };
    // The same with an end.
    let end_corrected_later = Steps {
        reference: Some(BEFORE),
        ..steps(vec![
            (Some(0), Contribute("a", Open, Nth(2))),
            (Some(0), Contribute("a", Open, Open)),
            (Some(0), Correct("b", Open, Any)),
        ])
    };
    // The same with a Retraction, which the repeat ranks above.
    let source_retracted_later = Steps {
        reference: Some(AFTER),
        ..steps(vec![
            (Some(0), Contribute("a", Nth(0), Any)),
            (Some(1), Contribute("a", Open, Open)),
            (Some(0), Retract),
        ])
    };
    // A source is retracted before the repeat and again after it, which takes
    // that the first Retraction is itself gone by then. The second has an
    // earlier Recorded time than that. So at a known-at before it, both reject
    // the source, and the first leaves the repeat nothing to take.
    let source_retracted_twice = Steps {
        gone: Some((1, How::Retracted)),
        gone_before_the_last: true,
        reference: Some(AFTER),
        ..steps(vec![
            (Some(0), Contribute("a", Nth(0), Open)),
            (Some(0), Retract),
            (Some(1), Contribute("a", Open, Open)),
            (Some(1), Contribute("a", Open, Open)),
            (Some(0), Retract),
        ])
    };
    // An End lasts until the value that is then repeated. Once the first
    // statement of that value is rejected, the End has no end in belief, and it
    // would hide the value where the repeat looks.
    let end_then_corrected = Steps {
        reference: Some(AFTER),
        ..steps(vec![
            (Some(0), Contribute("a", Nth(0), Open)),
            (Some(0), Contribute("b", Nth(2), Open)),
            (Some(0), End(Nth(1))),
            (Some(0), Contribute("b", Open, Open)),
            (Some(0), CorrectAt(LAST, "c", Open, Open)),
        ])
    };
    let end_then_retracted = Steps {
        reference: Some(AFTER),
        ..steps(vec![
            (Some(0), Contribute("a", Nth(0), Open)),
            (Some(0), Contribute("b", Nth(2), Open)),
            (Some(1), End(Nth(1))),
            (Some(1), Contribute("b", Open, Open)),
            (Some(0), Retract),
        ])
    };
    // A repeat starts where another value stops, in a month. A later Correction
    // of that value starts at the same instant, on a day. So it says nothing,
    // and marks the day.
    let marked_later = Steps {
        reference: Some(AFTER),
        ..steps(vec![
            (Some(0), Contribute("a", Open, Open)),
            (Some(0), Contribute("b", Open, AroundNth(1))),
            (Some(1), Contribute("a", Open, Open)),
            (Some(0), CorrectAt(FIRST, "c", Read, Open)),
        ])
    };
    // A Bound statement or a Retraction names two statements, and one of them is
    // erased. It still does what it says to the other.
    let names_an_erased_one = |last| Steps {
        gone: Some((0, How::ErasedStillNamed)),
        ..steps(vec![
            (Some(0), Contribute("a", Nth(0), Open)),
            (Some(0), Contribute("a", Nth(0), Open)),
            (Some(0), last),
        ])
    };
    let of_one_property = prop_oneof![
        4 => Just(ended_by_a_rejection),
        13 => Just(behind_the_reading),
        13 => Just(says_nothing),
        5 => Just(named_and_then_says_nothing),
        3 => Just(ends_that_stay),
        2 => Just(end_after_the_correction),
        6 => Just(moves_that_leave_no_time),
        2 => Just(goes_back),
        4 => Just(moved_to_itself),
        4 => Just(two_finer_ends),
        7 => Just(moved_end_taken_back),
        3 => Just(taken_back_past_a_start),
        2 => Just(taken_back_narrows_nothing),
        2 => Just(cut_by_the_finest),
        2 => Just(end_before_a_lower_end),
        12 => Just(taken_back_after_a_cut),
        8 => Just(source_corrected_later),
        2 => Just(end_corrected_later),
        3 => Just(source_retracted_later),
        3 => Just(source_retracted_twice),
        5 => Just(end_then_corrected),
        5 => Just(end_then_retracted),
        7 => Just(marked_later),
        1 => Just(names_an_erased_one(MoveDate(From, Nth(1)))),
        1 => Just(names_an_erased_one(Retract)),
    ];
    let of_one_property = (of_one_property, any::<bool>()).prop_map(|(steps, on_an_edge)| {
        if on_an_edge {
            steps.on_an_edge()
        } else {
            steps
        }
    });
    const HELD: About = (EDGE, HOLDS);
    const BY: About = (NEWER, HOLDS);
    let about_edges = |calls| Steps {
        calls,
        gone: None,
        gone_before_the_last: false,
        reference: None,
    };
    // A repeat of a property leaves a lower End of its Edge out of its base, and
    // so takes the start that the property had until then. The last call makes
    // the Edge hold before that start, where a repeat with an open one reads.
    let past_a_lower_end = Steps {
        reference: Some(AFTER),
        ..about_edges(vec![
            (Some(0), (EDGE, "p"), Contribute("a", Nth(1), Open)),
            (Some(0), HELD, End(Nth(2))),
            (Some(1), (EDGE, "p"), Contribute("a", Open, Open)),
            (Some(1), HELD, Contribute("", Nth(0), Open)),
        ])
    };
    // The same with a lower Replacement.
    let past_a_lower_replacement = Steps {
        reference: Some(AFTER),
        ..about_edges(vec![
            (Some(0), (EDGE, "p"), Contribute("a", Nth(1), Open)),
            (Some(0), BY, Contribute("", Nth(2), Open)),
            (Some(0), HELD, Replace(TheOther)),
            (Some(1), (EDGE, "p"), Contribute("a", Open, Open)),
            (Some(1), HELD, Contribute("", Nth(0), Open)),
        ])
    };
    // A Correction of the newer Edge that ends where that Edge starts says
    // nothing, and the older Edge still ends at the start that it states.
    let start_of_one_that_says_nothing = Steps {
        reference: Some(BEFORE),
        ..about_edges(vec![
            (Some(0), HELD, Contribute("", Open, Open)),
            (Some(0), BY, Contribute("", Nth(1), Any)),
            (Some(0), HELD, Replace(TheOther)),
            (Some(0), BY, Correct("", Nth(0), Nth(1))),
        ])
    };
    // The start of the newer Edge is moved, corrected or retracted, before or
    // after the Replacement is said.
    let moved_start = about_edges(vec![
        (Some(0), HELD, Contribute("", Nth(0), Open)),
        (Some(0), BY, Contribute("", Nth(1), Any)),
        (Some(0), HELD, Replace(TheOther)),
        (Some(0), BY, MoveDate(From, Any)),
    ]);
    let corrected_start = about_edges(vec![
        (Some(0), HELD, Contribute("", Nth(0), Open)),
        (Some(0), BY, Contribute("", Nth(1), Any)),
        (Some(0), HELD, Replace(TheOther)),
        (None, BY, Correct("", Any, Open)),
        (Some(0), BY, Contribute("", Any, Any)),
    ]);
    let corrected_before = about_edges(vec![
        (Some(0), HELD, Contribute("", Nth(0), Any)),
        (Some(0), BY, Contribute("", Nth(1), Open)),
        (Some(0), BY, Correct("", Open, Any)),
        (Some(0), HELD, Replace(TheOther)),
        (Some(0), BY, Contribute("", Any, Any)),
    ]);
    let retracted_start = about_edges(vec![
        (Some(0), HELD, Contribute("", Nth(0), Open)),
        (Some(0), BY, Contribute("", Nth(1), Open)),
        (Some(0), HELD, Replace(TheOther)),
        (None, BY, Retract),
        (Some(0), BY, Contribute("", Any, Any)),
    ]);
    // The older Edge stops holding and then holds again, and the Replacement
    // lasts only until one of those.
    let holds_again = Steps {
        reference: Some(BEFORE),
        ..about_edges(vec![
            (Some(0), HELD, Contribute("", Open, Nth(1))),
            (Some(0), HELD, Contribute("", Nth(2), Any)),
            (Some(0), BY, Contribute("", Any, Any)),
            (Some(0), BY, Contribute("", Nth(0), Open)),
            (Some(0), HELD, Replace(TheOther)),
        ])
    };
    let replaced_twice = about_edges(vec![
        (Some(0), HELD, Contribute("", Nth(0), Open)),
        (Some(0), BY, Contribute("", Nth(2), Open)),
        (Some(0), (NEWER + 1, HOLDS), Contribute("", Nth(1), Open)),
        (None, HELD, Replace(TheOther)),
        (Some(0), HELD, Replace(TheThird)),
        (None, (EDGE, "p"), Contribute("a", Any, Open)),
    ]);
    let replaced_by_each_other = about_edges(vec![
        (Some(0), HELD, Contribute("", Nth(0), Open)),
        (Some(0), BY, Contribute("", Nth(1), Open)),
        (Some(0), HELD, Replace(TheOther)),
        (Some(0), BY, Replace(TheOther)),
        (Some(0), HELD, Contribute("", Nth(2), Any)),
    ]);
    // A rejection of a start of the newer Edge goes on to the end of the same
    // statement.
    let start_taken_back = Steps {
        reference: Some(BEFORE),
        ..about_edges(vec![
            (Some(0), HELD, Contribute("", Open, Open)),
            (Some(0), BY, Contribute("", Open, Nth(0))),
            (Some(0), BY, Contribute("", Nth(0), Nth(1))),
            (Some(0), HELD, Replace(TheOther)),
            (Some(0), BY, Correct("", Open, Around)),
        ])
    };
    // A retracted statement still says since when the older Edge was there.
    let there_since_a_retracted_start = about_edges(vec![
        (Some(0), HELD, Contribute("", Nth(0), Open)),
        (Some(0), HELD, Retract),
        (Some(0), HELD, Contribute("", Nth(2), Open)),
        (Some(0), BY, Contribute("", Nth(1), Open)),
        (Some(0), HELD, Replace(TheOther)),
    ]);
    // A Replacement lasts until an End of lower Authority, and the Edge is said
    // to hold again from there.
    let replaced_before_a_lower_end = about_edges(vec![
        (Some(0), HELD, Contribute("", Nth(0), Open)),
        (Some(0), HELD, End(Nth(2))),
        (Some(0), BY, Contribute("", Nth(1), Open)),
        (Some(1), HELD, Replace(TheOther)),
        (Some(0), HELD, Contribute("", Nth(2), Open)),
    ]);
    // A Correction of whether the Edge holds takes back an End, and a repeat of
    // a property leaves that End out of its base.
    let end_of_the_edge_taken_back = Steps {
        reference: Some(AFTER),
        ..about_edges(vec![
            (Some(0), (EDGE, "p"), Contribute("a", Open, Open)),
            (Some(0), HELD, End(Nth(1))),
            (Some(0), HELD, Correct("", Open, Around)),
            (Some(1), (EDGE, "p"), Contribute("a", Any, Any)),
            (Some(1), HELD, Contribute("", Nth(0), Open)),
        ])
    };
    // The newer Edge has two starts at one instant. The finer one can be of lower
    // Authority, so that the other does not read as it.
    let two_starts_at_once = about_edges(vec![
        (Some(0), HELD, Contribute("", Nth(0), Open)),
        (Some(1), BY, Contribute("", Nth(1), Open)),
        (Some(0), BY, Contribute("", Nth(1), Open)),
        (Some(0), HELD, Replace(TheOther)),
    ]);
    // A repeat ends where a Replacement starts. Then the start of the newer Edge
    // is retracted, so in belief the Replacement says nothing, and so is the
    // first statement that the older Edge holds.
    let replaced_until_a_retraction = Steps {
        reference: Some(BEFORE),
        ..about_edges(vec![
            (Some(0), HELD, Contribute("", Nth(0), Open)),
            (Some(0), BY, Contribute("", Nth(1), Open)),
            (Some(1), HELD, Replace(TheOther)),
            (Some(1), HELD, Contribute("", Nth(0), Open)),
            (Some(0), BY, Retract),
            (Some(0), HELD, Retract),
        ])
    };
    // A Replacement lasts until the older Edge holds again, and that is said
    // again. Once the first statement of it is retracted, the Replacement has no
    // end in belief.
    let replaced_for_good_by_a_retraction = Steps {
        reference: Some(AFTER),
        ..about_edges(vec![
            (Some(0), HELD, Contribute("", Nth(0), Open)),
            (Some(0), HELD, Retract),
            (Some(0), HELD, Contribute("", Nth(2), Open)),
            (Some(0), BY, Contribute("", Nth(1), Open)),
            (Some(1), HELD, Replace(TheOther)),
            (Some(1), HELD, Contribute("", Open, Open)),
            (Some(0), HELD, Retract),
        ])
    };
    // A property is said again while its Edge holds. Then that the Edge holds is
    // retracted, and said again from an earlier date.
    let held_until_a_retraction = Steps {
        reference: Some(AFTER),
        ..about_edges(vec![
            (Some(0), HELD, Contribute("", Any, Open)),
            (Some(0), (EDGE, "p"), Contribute("a", Nth(1), Open)),
            (Some(0), (EDGE, "p"), Contribute("a", Open, Open)),
            (Some(0), HELD, Retract),
            (Some(0), HELD, Contribute("", Nth(0), Open)),
        ])
    };
    // The same for a repeat of a property, which reads only until the Edge was
    // then replaced. Its own source is retracted too.
    let property_until_a_retraction = Steps {
        reference: Some(BEFORE),
        ..about_edges(vec![
            (Some(0), HELD, Contribute("", Nth(0), Open)),
            (Some(0), BY, Contribute("", Nth(1), Open)),
            (Some(1), HELD, Replace(TheOther)),
            (Some(0), (EDGE, "p"), Contribute("a", Nth(0), Open)),
            (Some(1), (EDGE, "p"), Contribute("a", Nth(0), Open)),
            (Some(0), BY, Retract),
            (Some(0), (EDGE, "p"), Retract),
        ])
    };
    let of_edges = prop_oneof![
        5 => Just(property_until_a_retraction),
        4 => Just(replaced_until_a_retraction),
        3 => Just(replaced_for_good_by_a_retraction),
        3 => Just(held_until_a_retraction),
        2 => Just(past_a_lower_end),
        2 => Just(past_a_lower_replacement),
        3 => Just(start_of_one_that_says_nothing),
        6 => Just(moved_start),
        1 => Just(corrected_start),
        2 => Just(corrected_before),
        2 => Just(retracted_start),
        4 => Just(holds_again),
        2 => Just(replaced_twice),
        4 => Just(replaced_by_each_other),
        1 => Just(start_taken_back),
        1 => Just(there_since_a_retracted_start),
        1 => Just(replaced_before_a_lower_end),
        1 => Just(end_of_the_edge_taken_back),
        2 => Just(two_starts_at_once),
    ];
    let lists = prop_oneof![1 => of_one_property, 1 => of_edges];
    let instants = subsequence(INSTANTS.to_vec(), 3);
    let writes =
        (lists, instants).prop_flat_map(|(steps, mut instants)| {
            instants.sort_unstable();
            let writes = steps.calls.into_iter().enumerate().map(
                |(episode, (by, (place, property), step))| {
                    (0..3u32, step.asks(property, &instants), any::<usize>()).prop_map(
                        move |(after, asks, listed)| {
                            let write = Write {
                                episode,
                                after,
                                calls: vec![Drawn {
                                    place,
                                    asks,
                                    listed,
                                }],
                            };
                            (by, write)
                        },
                    )
                },
            );
            (
                writes.collect::<Vec<_>>(),
                Just((steps.gone, steps.gone_before_the_last, steps.reference)),
            )
        });
    (drawn_episodes(7..8, 5), writes).prop_map(
        |(mut episodes, (writes, (gone, before_the_last, reference)))| {
            if let Some(reference) = reference {
                for episode in &mut episodes {
                    episode.reference = instant(reference);
                }
            }
            for (episode, (by, _)) in episodes.iter_mut().zip(&writes) {
                episode.authority = by.unwrap_or(episode.authority);
            }
            if before_the_last {
                episodes[writes.len() - 1].waited = Some(Waited {
                    ticks: ARRIVALS,
                    writes: 1,
                });
            }
            if let Some((call, how)) = gone {
                episodes[call].gone = Some(Gone {
                    after: writes.len() - 1 - usize::from(before_the_last),
                    how,
                });
            }
            Case {
                episodes,
                writes: writes.into_iter().map(|(_, write)| write).collect(),
            }
        },
    )
}

/// After every date, by a caller that saw what is believed.
const LAST: Look = Look {
    at: At::Instant(Instant::MAX),
    saw: Saw::WhatIsBelieved,
};

/// The same before every date.
const FIRST: Look = Look {
    at: At::Instant(Instant::MIN),
    saw: Saw::WhatIsBelieved,
};

impl Steps {
    /// The same about a property of an Edge, which was first said to hold.
    fn on_an_edge(self) -> Steps {
        let holds = Step::Contribute("", On::Open, On::Open);
        let calls = (self.calls.into_iter()).map(|(by, _, step)| (by, (EDGE, "p"), step));
        Steps {
            calls: [(Some(0), (EDGE, HOLDS), holds)]
                .into_iter()
                .chain(calls)
                .collect(),
            gone: self.gone.map(|(call, how)| (call + 1, how)),
            gone_before_the_last: self.gone_before_the_last,
            reference: self.reference,
        }
    }
}

impl Step {
    fn asks(self, property: &'static str, instants: &[&'static str]) -> BoxedStrategy<Asks> {
        // That an Edge holds is said with no value.
        let values = move |value| match property {
            HOLDS => vec![],
            _ => vec![(property, value)],
        };
        let time = |from: On, to: On| {
            (from.stated(instants), to.stated(instants)).prop_map(|(from, to)| Time {
                from,
                to,
                ordered: true,
            })
        };
        let correct = |look: BoxedStrategy<Look>, value, from, to| {
            (look, time(from, to))
                .prop_map(move |(look, time)| Asks::Correct {
                    look,
                    values: values(value),
                    time,
                })
                .boxed()
        };
        match self {
            Step::Contribute(value, from, to) => time(from, to)
                .prop_map(move |time| Asks::Contribute {
                    values: values(value),
                    time,
                })
                .boxed(),
            Step::Correct(value, from, to) => correct(aimed_look().boxed(), value, from, to),
            Step::CorrectAt(look, value, from, to) => correct(Just(look).boxed(), value, from, to),
            Step::Retract => Just(Asks::Retract {
                look: LAST,
                properties: vec![property],
            })
            .boxed(),
            Step::MoveDate(side, to) => {
                move_date(aimed_look(), Just(property), Just(side), to.date(instants)).boxed()
            }
            Step::MoveLast(to) => move_date(
                Just(LAST),
                Just(property),
                Just(Side::From),
                to.date(instants),
            )
            .boxed(),
            Step::End(at) => (at.date(instants))
                .prop_map(move |at| Asks::End {
                    properties: vec![property],
                    at,
                })
                .boxed(),
            Step::Replace(newer) => Just(Asks::Replace(newer)).boxed(),
        }
    }
}

impl On {
    fn stated(self, instants: &[&'static str]) -> BoxedStrategy<Option<Stated>> {
        match self {
            On::Open => Just(None).boxed(),
            On::Any => proptest::option::of(self.date(instants)).boxed(),
            On::Nth(_) | On::Reference | On::Read | On::Around | On::AroundNth(_) => {
                self.date(instants).prop_map(Some).boxed()
            }
        }
    }

    fn date(self, instants: &[&'static str]) -> BoxedStrategy<Stated> {
        let fine = select(vec![Precision::Day, Precision::Instant]);
        let vague = select(vec![Precision::Year, Precision::Month]);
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
            On::Around => read(vague).boxed(),
            On::AroundNth(nth) => {
                let at = instant(instants[nth]);
                vague
                    .prop_map(move |precision| Stated::InWords(at, precision))
                    .boxed()
            }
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

/// One to three calls.
fn write(
    place: impl Strategy<Value = usize> + 'static,
    asks: impl Strategy<Value = Asks> + 'static,
) -> impl Strategy<Value = Write> {
    let drawn = (place, asks, any::<usize>())
        .prop_map(|(place, asks, listed)| Drawn {
            place,
            asks,
            listed,
        })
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

/// What a call is about.
#[derive(Clone, Copy, Debug)]
enum Of {
    Node,
    Edge,
}

/// Any of the calls.
fn asks(of: Of) -> impl Strategy<Value = Asks> {
    let of_either = prop_oneof![
        5 => contribute(of),
        3 => (look(), values(of), time(ANY, &INSTANTS))
            .prop_map(|(look, values, time)| Asks::Correct { look, values, time }),
        2 => (look(), properties(of))
            .prop_map(|(look, properties)| Asks::Retract { look, properties }),
        3 => move_date(look(), one_property(of), select(&[Side::From, Side::To][..]), stated(&INSTANTS)),
        2 => (properties(of), stated(&INSTANTS))
            .prop_map(|(properties, at)| Asks::End { properties, at }),
    ];
    match of {
        Of::Node => prop_oneof![14 => of_either, 1 => alias()].boxed(),
        Of::Edge => prop_oneof![14 => of_either, 4 => replace()].boxed(),
    }
}

fn contribute(of: Of) -> impl Strategy<Value = Asks> {
    (values(of), time(ANY, &INSTANTS)).prop_map(|(values, time)| Asks::Contribute { values, time })
}

fn replace() -> impl Strategy<Value = Asks> {
    prop_oneof![10 => Just(By::TheOther), 1 => Just(By::TheThird), 1 => Just(By::Itself)]
        .prop_map(Asks::Replace)
}

fn alias() -> impl Strategy<Value = Asks> {
    let spelling = select(&[Spelling::AsItIs, Spelling::Another][..]);
    let called = prop_oneof![
        3 => (any::<usize>(), spelling).prop_map(|(nth, spelling)| Called::Known(nth, spelling)),
        1 => name().prop_map(Called::Name),
    ];
    prop_oneof![3 => name().prop_map(Asks::AddAlias), 1 => called.prop_map(Asks::RetractAlias)]
}

fn name() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        6 => select(NAMES[0]),
        4 => select(NAMES[1]),
        2 => select(NAMES[2]),
        2 => select(NAMES[3]),
        1 => select(NAMES[4]),
    ]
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

fn values(of: Of) -> impl Strategy<Value = Values> {
    // With no value, a call about an Edge says only that it holds.
    let none = match of {
        Of::Node => 2,
        Of::Edge => 32,
    };
    prop_oneof![
        32 => value().prop_map(|p| vec![("p", p)]),
        4 => value().prop_map(|q| vec![("q", q)]),
        4 => (value(), value()).prop_map(|(p, q)| vec![("p", p), ("q", q)]),
        none => Just(vec![]),
    ]
}

fn one_property(of: Of) -> impl Strategy<Value = &'static str> {
    match of {
        Of::Node => prop_oneof![9 => Just("p"), 1 => Just("q")].boxed(),
        Of::Edge => prop_oneof![9 => Just(HOLDS), 9 => Just("p"), 1 => Just("q")].boxed(),
    }
}

fn properties(of: Of) -> impl Strategy<Value = Vec<&'static str>> {
    let several = match of {
        Of::Node => vec!["p", "q"],
        Of::Edge => vec!["p", HOLDS],
    };
    prop_oneof![
        32 => one_property(of).prop_map(|name| vec![name]),
        6 => Just(several),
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
