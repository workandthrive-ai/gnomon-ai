//! The merge function against the reference model, on random histories
//! (ADR-0066). The two are written apart from `RULES.md`, so a history on which
//! they differ is settled from that text, and the side that is wrong is fixed.
//!
//! A case is what calls could have stored about two Nodes: each Contribution
//! has some time, those of one call share its dates, an Episode's Retraction is
//! no earlier than its last write, and a date marked as taken from the
//! Reference time contains it. Dates, Reference times and Recorded times each
//! come from a few instants, so that they meet often.
//!
//! `GNOMON_MODEL_CASES` sets how many cases are compared, by default [`CASES`],
//! on a new random seed each run. nextest ends a test after 180 s, so run a long
//! search with `cargo test`:
//! `GNOMON_MODEL_CASES=100000 cargo test -p gnomon --lib merge::against_model`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use gnomon_model::statement::{
    Belief, Body, Date, Episode, EpisodeId, History, Instant, NodeId, Period, Place, Precision,
    Property, PropertyName, Side, Statement, StatementId, Value,
};
use gnomon_model::statement_model;
use jiff::Timestamp;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, RngAlgorithm, TestError, TestRng, TestRunner};

/// The cases compared by default.
const CASES: u32 = 5_000;

const NODES: [Place; 2] = [Place::Node(NodeId(1)), Place::Node(NodeId(2))];

/// The instants that dates and Reference times are drawn from. Each gives a
/// year, a month, a day and an instant. The first of a year or a month gives
/// several that start together, and the others give finer dates inside them.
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
const ARRIVALS: u32 = 3;

fn instant(text: &str) -> Instant {
    let time: Timestamp = text.parse().expect("a timestamp");
    Instant::from_microsecond(time.as_microsecond()).expect("a year in range")
}

fn recorded(tick: u32) -> Instant {
    let first = instant(FIRST_RECORDED).microsecond();
    Instant::from_microsecond(first + i64::from(tick)).expect("a year in range")
}

// ---------------------------------------------------------------------------
// The generator.

#[derive(Clone, Debug)]
struct Case {
    episodes: Vec<DrawnEpisode>,
    writes: Vec<Write>,
}

/// An Episode, and what became of it.
#[derive(Clone, Debug)]
struct DrawnEpisode {
    reference: Instant,
    authority: i32,
    /// It waited to be processed, and arrived this many ticks before its first
    /// write. Its Statements have that Recorded time and not that of the write.
    waited: Option<u32>,
    /// Retracted this many ticks after its last write.
    retracted: Option<u32>,
    erased: Option<Erased>,
}

#[derive(Clone, Copy, Debug)]
enum Erased {
    /// What an Erasure leaves: neither the Episode nor its Statements.
    Whole,
    /// Its Statements are still listed. "What counts" leaves them out.
    EpisodeOnly,
}

/// One write, which takes one number, by the Episode at this index, counted
/// round.
#[derive(Clone, Debug)]
struct Write {
    episode: usize,
    /// The ticks since the write before it.
    after: u32,
    calls: Vec<Contribute>,
}

#[derive(Clone, Debug)]
struct Contribute {
    node: usize,
    values: Vec<(&'static str, &'static str)>,
    from: Option<Stated>,
    to: Option<Stated>,
    /// Where its Statements go in the list, which is in any order.
    listed: u8,
}

#[derive(Clone, Copy, Debug)]
enum Stated {
    InWords(Instant, Precision),
    /// Taken from the Episode's Reference time.
    Reference(Precision),
}

impl Stated {
    fn date(self, reference: Instant) -> Date {
        let (at, precision, from_reference) = match self {
            Stated::InWords(at, precision) => (at, precision, false),
            Stated::Reference(precision) => (reference, precision, true),
        };
        Date {
            period: Period::containing(at, precision),
            from_reference,
        }
    }
}

impl Contribute {
    /// The dates it states. `Contribute` refuses dates that leave no time, so
    /// two in the wrong order are exchanged, and of two that start together only
    /// the start is stated.
    fn dates(&self, reference: Instant) -> (Option<Date>, Option<Date>) {
        let [from, to] = [self.from, self.to].map(|side| side.map(|date| date.date(reference)));
        match (from, to) {
            (Some(a), Some(b)) if a.period.start() > b.period.start() => (to, from),
            (Some(a), Some(b)) if a.period.start() == b.period.start() => (from, None),
            _ => (from, to),
        }
    }
}

impl Case {
    fn history(&self) -> History {
        let count = self.episodes.len();
        let mut now = ARRIVALS;
        let times: Vec<u32> = self
            .writes
            .iter()
            .map(|write| {
                now += write.after;
                now
            })
            .collect();
        let writes_of = |episode: usize| {
            let written = self.writes.iter().zip(&times);
            written
                .filter(move |(write, _)| write.episode % count == episode)
                .map(|(_, time)| *time)
        };

        let mut history = History::default();
        for (index, drawn) in self.episodes.iter().enumerate() {
            if drawn.erased.is_some() {
                continue;
            }
            let last = writes_of(index).next_back().unwrap_or(now);
            history.episodes.insert(
                EpisodeId(index as u128),
                Episode {
                    reference: drawn.reference,
                    authority: drawn.authority,
                    retracted: drawn.retracted.map(|after| recorded(last + after)),
                },
            );
        }

        let mut statements = Vec::new();
        for (number, (write, time)) in (1..).zip(self.writes.iter().zip(&times)) {
            let index = write.episode % count;
            let drawn = &self.episodes[index];
            let first = writes_of(index).next().unwrap_or(*time);
            let said = write.calls.iter().flat_map(|call| {
                let values = call.values.iter();
                values.map(move |value| (call, value))
            });
            for (position, (call, (property, value))) in (0..).zip(said) {
                if matches!(drawn.erased, Some(Erased::Whole)) {
                    continue;
                }
                let (from, to) = call.dates(drawn.reference);
                let statement = Statement {
                    id: StatementId(u128::from(number) << 32 | u128::from(position)),
                    place: NODES[call.node],
                    episode: EpisodeId(index as u128),
                    recorded: recorded(drawn.waited.map_or(*time, |ticks| first - ticks)),
                    number,
                    position,
                    body: Body::Contribution {
                        property: Property::Named(PropertyName((*property).into())),
                        value: Value((*value).into()),
                        from,
                        to,
                    },
                };
                statements.push((call.listed, statement));
            }
        }
        statements.sort_by_key(|(listed, _)| *listed);
        history.statements = statements.into_iter().map(|(_, s)| s).collect();
        history
    }
}

fn case() -> impl Strategy<Value = Case> {
    (
        proptest::collection::vec(drawn_episode(), 1..6),
        proptest::collection::vec(write(), 1..14),
    )
        .prop_map(|(episodes, writes)| Case { episodes, writes })
}

fn drawn_episode() -> impl Strategy<Value = DrawnEpisode> {
    (
        select(&INSTANTS[..]),
        any::<bool>(),
        // 0 is what an Episode with no Authority has.
        prop_oneof![4 => Just(0), 2 => Just(1), 1 => Just(-1)],
        proptest::option::weighted(0.4, 0..=ARRIVALS),
        proptest::option::weighted(0.15, 0..3u32),
        proptest::option::weighted(
            0.1,
            prop_oneof![Just(Erased::Whole), Just(Erased::EpisodeOnly)],
        ),
    )
        .prop_map(
            |(at, just_before, authority, waited, retracted, erased)| DrawnEpisode {
                // Just before a date, a repeat looks at what held until then.
                reference: match just_before {
                    false => instant(at),
                    true => instant(at).just_before(),
                },
                authority,
                waited,
                retracted,
                erased,
            },
        )
}

fn write() -> impl Strategy<Value = Write> {
    let calls = prop_oneof![
        3 => proptest::collection::vec(contribute(), 1),
        1 => proptest::collection::vec(contribute(), 2..4),
    ];
    (0..6usize, 0..3u32, calls).prop_map(|(episode, after, calls)| Write {
        episode,
        after,
        calls,
    })
}

fn contribute() -> impl Strategy<Value = Contribute> {
    // Mostly one value, so that statements often agree.
    let value = || prop_oneof![6 => Just("a"), 2 => Just("b"), 1 => Just("c")];
    (
        prop_oneof![9 => Just(0usize), 1 => Just(1)],
        prop_oneof![
            8 => value().prop_map(|p| vec![("p", p)]),
            1 => value().prop_map(|q| vec![("q", q)]),
            1 => (value(), value()).prop_map(|(p, q)| vec![("p", p), ("q", q)]),
        ],
        proptest::option::weighted(0.65, stated()),
        proptest::option::weighted(0.5, stated()),
        any::<u8>(),
    )
        .prop_map(|(node, values, from, to, listed)| Contribute {
            node,
            values,
            from,
            to,
            listed,
        })
}

fn stated() -> impl Strategy<Value = Stated> {
    let precision = || {
        select(
            &[
                Precision::Year,
                Precision::Month,
                Precision::Day,
                Precision::Instant,
            ][..],
        )
    };
    prop_oneof![
        4 => (select(&INSTANTS[..]), precision())
            .prop_map(|(at, precision)| Stated::InWords(instant(at), precision)),
        1 => precision().prop_map(Stated::Reference),
    ]
}

// ---------------------------------------------------------------------------
// The comparison.

/// Now, and every known-at at which the answer can differ from the one before.
fn known_ats(history: &History) -> Vec<Option<Instant>> {
    let retracted = history.episodes.values().filter_map(|e| e.retracted);
    let times: BTreeSet<Instant> = history
        .statements
        .iter()
        .map(|statement| statement.recorded)
        .chain(retracted)
        .flat_map(|at| [at.just_before(), at])
        .collect();
    std::iter::once(None)
        .chain(times.into_iter().map(Some))
        .collect()
}

fn agrees(history: &History) -> Result<(), TestCaseError> {
    for known_at in known_ats(history) {
        for place in NODES {
            let merged = super::belief(history, place, known_at);
            let model = statement_model::belief(history, place, known_at);
            prop_assert!(
                merged == model,
                "{place:?} at the known-at {}\nthe merge function: {}\nthe model: {}",
                known_at.map_or("now".into(), time_text),
                belief_text(&merged),
                belief_text(&model),
            );
        }
    }
    Ok(())
}

#[test]
fn the_merge_function_believes_what_the_model_does() {
    let cases = std::env::var("GNOMON_MODEL_CASES").ok().map_or(CASES, |v| {
        v.parse()
            .unwrap_or_else(|_| panic!("GNOMON_MODEL_CASES is not a whole number: {v}"))
    });
    let config = Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    };
    match TestRunner::new(config).run(&case(), |case| agrees(&case.history())) {
        Ok(()) => {}
        Err(TestError::Fail(why, case)) => {
            panic!("{why}\n\nstored:\n{}", history_text(&case.history()))
        }
        Err(TestError::Abort(why)) => panic!("{why}"),
    }
}

// ---------------------------------------------------------------------------
// A failing case as text, in the words of the examples in `RULES.md`.

fn time_text(at: Instant) -> String {
    Timestamp::from_microsecond(at.microsecond())
        .expect("a year in range")
        .to_string()
}

fn period_text(period: Period) -> String {
    let mut text = time_text(period.start());
    match period.precision() {
        Precision::Year => text.truncate(4),
        Precision::Month => text.truncate(7),
        Precision::Day => text.truncate(10),
        Precision::Instant => {}
    }
    text
}

fn belief_text(belief: &Belief) -> String {
    let mut text = String::new();
    for (property, runs) in &belief.properties {
        for run in runs {
            let side = |date: Option<Period>| date.map_or("open".into(), period_text);
            let (from, to) = (side(run.from), side(run.to));
            let _ = write!(
                text,
                "\n  {property:?}: {} from {from} until {to}",
                run.value.0
            );
        }
    }
    if text.is_empty() {
        text.push_str("nothing");
    }
    text
}

/// The statements in stored order.
fn history_text(history: &History) -> String {
    let mut statements: Vec<&Statement> = history.statements.iter().collect();
    statements.sort_by_key(|s| (s.number, s.position));
    let mut text = String::new();
    for s in statements {
        let Body::Contribution {
            property,
            value,
            from,
            to,
        } = &s.body
        else {
            continue;
        };
        let _ = write!(
            text,
            "  {}.{} {:?} {property:?}: {}",
            s.number, s.position, s.place, value.0
        );
        for (word, date) in [("from", from), ("until", to)] {
            if let Some(date) = date {
                let mark = match date.from_reference {
                    true => " (Reference time)",
                    false => "",
                };
                let _ = write!(text, " {word} {}{mark}", period_text(date.period));
            }
        }
        let _ = write!(text, ". Recorded {}", time_text(s.recorded));
        let _ = match history.episodes.get(&s.episode) {
            None => writeln!(text, ", Episode {} is gone", s.episode.0),
            Some(episode) => writeln!(
                text,
                ", Episode {}: Authority {}, Reference time {}, retracted {}",
                s.episode.0,
                episode.authority,
                time_text(episode.reference),
                episode.retracted.map_or("never".into(), time_text),
            ),
        };
    }
    text
}

// ---------------------------------------------------------------------------
// What the generator reaches. Each rule is switched off by changing the data it
// reads, and a case reaches the rule when that changes what the model believes.

/// The cases that the counts below are taken over, on one fixed seed.
const REACH_CASES: u32 = 5_000;

/// The fewest of those cases that reach each rule. The rarest, a date from the
/// Reference time that would narrow if it were stated in words, had 225.
const REACH_FLOOR: u32 = 100;

/// The history with the dates of each Contribution changed.
fn redated(history: &History, date: impl Fn(Side, Option<Date>) -> Option<Date>) -> History {
    let mut history = history.clone();
    for statement in &mut history.statements {
        if let Body::Contribution { from, to, .. } = &mut statement.body {
            *from = date(Side::From, *from);
            *to = date(Side::To, *to);
        }
    }
    history
}

fn marked(history: &History, from_reference: bool) -> History {
    redated(history, |_, date| {
        date.map(|date| Date {
            from_reference,
            ..date
        })
    })
}

/// The date that [`all_stated`] gives an open side.
fn limit(side: Side) -> Period {
    let at = match side {
        Side::From => Instant::MIN,
        Side::To => Instant::MAX,
    };
    Period::containing(at, Precision::Instant)
}

/// The history with every open side stated, far outside the other dates, so
/// that step 4 has nothing to work out. [`believed`] reads such a date as open.
fn all_stated(history: &History) -> History {
    redated(history, |side, date| {
        date.or(Some(Date {
            period: limit(side),
            from_reference: false,
        }))
    })
}

fn last_stored_first(history: &History) -> History {
    let mut history = history.clone();
    for statement in &mut history.statements {
        statement.number = u64::MAX - statement.number;
        statement.position = u32::MAX - statement.position;
    }
    history
}

fn with_episodes(history: &History, change: impl Fn(&mut Episode)) -> History {
    let mut history = history.clone();
    history.episodes.values_mut().for_each(change);
    history
}

/// What the model believes now about the first Node.
fn believed(history: &History) -> Belief {
    let mut belief = statement_model::belief(history, NODES[0], None);
    for run in belief.properties.values_mut().flatten() {
        run.from = run.from.filter(|date| *date != limit(Side::From));
        run.to = run.to.filter(|date| *date != limit(Side::To));
    }
    belief
}

/// What a case reaches, each by name, and whether it does.
fn reached(history: &History) -> [(&'static str, bool); 10] {
    let now = believed(history);
    let differs = |other: &History| believed(other) != now;
    let stated = all_stated(history);
    let past = |at| statement_model::belief(history, NODES[0], at);
    let listed = history.statements.iter().map(|s| (s.number, s.position));
    [
        // Only step 3 reads the mark, and a date with it narrows nothing.
        ("a finer date narrows", differs(&marked(history, true))),
        (
            "a date from the Reference time does not narrow",
            differs(&marked(history, false)),
        ),
        ("a repeat takes a date", differs(&stated)),
        // With no repeat, stored order only breaks a tie in rank.
        (
            "stored order breaks a tie in rank",
            believed(&last_stored_first(&stated)) != believed(&stated),
        ),
        (
            "Authority decides",
            differs(&with_episodes(history, |episode| episode.authority = 0)),
        ),
        (
            "a retracted Episode is left out",
            differs(&with_episodes(history, |episode| episode.retracted = None)),
        ),
        (
            "a known-at reads what is not read now",
            known_ats(history).into_iter().any(|at| {
                let past = past(at);
                past != Belief::default() && past != now
            }),
        ),
        (
            "a property reads two values",
            now.properties
                .values()
                .any(|runs| runs.iter().any(|run| run.value != runs[0].value)),
        ),
        (
            "a property reads one value in two runs",
            now.properties.values().any(|runs| {
                let values: BTreeSet<&Value> = runs.iter().map(|run| &run.value).collect();
                values.len() < runs.len()
            }),
        ),
        ("the list is not in stored order", !listed.is_sorted()),
    ]
}

#[test]
fn the_generator_reaches_each_rule() {
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[0; 32]);
    let mut runner = TestRunner::new_with_rng(Config::default(), rng);
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    for _ in 0..REACH_CASES {
        let drawn = case().new_tree(&mut runner).expect("nothing is rejected");
        for (name, reached) in reached(&drawn.current().history()) {
            *counts.entry(name).or_default() += u32::from(reached);
        }
    }
    let rare = counts.values().any(|count| *count < REACH_FLOOR);
    assert!(
        !rare,
        "fewer than {REACH_FLOOR} cases reach a rule: {counts:#?}"
    );
    println!("{counts:#?}");
}
