//! What the generator reaches, counted on one fixed seed. Most rules are
//! switched off by changing the data they read, and a case reaches the rule
//! when that changes what the model believes. The others are seen in a call or
//! in the history.

mod aliases;
mod edges;
mod repeats;

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use gnomon_model::statement::{
    Body, Call, Date, EdgeId, Episode, EpisodeId, History, Instant, NodeId, Period, Place,
    Precision, Property, Refusal, Run, Side, Statement, StatementId, Value,
};
use gnomon_model::statement_model;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

use super::generator::{Case, case};
use super::{Stored, known_ats};

/// What most calls are about, which the counts are about too.
const NODE: Place = Place::Node(NodeId(1));
const EDGE: Place = Place::Edge(EdgeId(1));

/// The cases that the counts are taken over.
const CASES: u32 = 5_000;

/// The fewest of those cases that reach each thing, other than those in
/// [`RARE`].
const FLOOR: u32 = 100;

/// The fewest that reach each of [`RARE`]. So few are enough because a small
/// fault in each rule there failed the comparison in every run tried.
const RARE_FLOOR: u32 = 20;

/// What calls seldom reach.
const RARE: [&str; 27] = [
    "Correct: NoTime",
    "MoveDate names a start and an end",
    "MoveDate names what a Correction that stays rejects there",
    "MoveDate: NoTime for a statement where the run has time",
    "MoveDate: Nothing",
    "Recorded time decides an Alias",
    "Reference time decides an Alias",
    "Replace is stored where every start of the newer Edge is rejected",
    "Replace: an Edge by itself",
    "Retract: Changed",
    "a Bound statement moves the start of a newer Edge",
    "a Correction names one that says nothing",
    "a Correction of a newer Edge says nothing and gives its start",
    "a Correction rejects the start of a newer Edge",
    "a Retraction rejects the start of a newer Edge",
    "a date from the Reference time does not narrow",
    "a date from the Reference time is moved to itself",
    "a later Correction would mark a date that a repeat takes",
    "a repeat looks at an ending of its Edge that a later rejection moves",
    "a repeat looks at an End that a later rejection moves",
    "a repeat looks past a lower End of its Edge",
    "a repeat looks past a lower Replacement of its Edge",
    "an Edge holds again after a Replacement",
    "an Edge with an open start was there from the Reference time",
    "an erased Statement is named",
    "two Edges replace one",
    "two moved dates would leave no time",
];

/// The history with the dates that its Statements state changed.
fn redated(history: &History, change: impl Fn(&mut Date)) -> History {
    let mut history = history.clone();
    for statement in &mut history.statements {
        match &mut statement.body {
            Body::Contribution { from, to, .. } | Body::Correction { from, to, .. } => {
                [from, to].into_iter().flatten().for_each(&change);
            }
            Body::End { at, .. } | Body::Bound { at, .. } => change(at),
            _ => {}
        }
    }
    history
}

fn marked(history: &History, from_reference: bool) -> History {
    redated(history, |date| date.from_reference = from_reference)
}

/// The date that [`all_stated`] gives an open side.
fn limit(side: Side) -> Period {
    let at = match side {
        Side::From => Instant::MIN,
        Side::To => Instant::MAX,
    };
    Period::containing(at, Precision::Instant)
}

/// The history with every open side of a Contribution stated, far outside the
/// other dates, so that no repeat takes a date. [`believed`] reads such a date
/// as open.
fn all_stated(history: &History) -> History {
    let stated = |side| {
        Some(Date {
            period: limit(side),
            from_reference: false,
        })
    };
    let mut history = history.clone();
    for statement in &mut history.statements {
        if let Body::Contribution { from, to, .. } = &mut statement.body {
            *from = from.or(stated(Side::From));
            *to = to.or(stated(Side::To));
        }
    }
    history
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

fn only(history: &History, kept: impl Fn(&Statement) -> bool) -> History {
    let mut history = history.clone();
    history.statements.retain(kept);
    history
}

/// What the model believes now about a place, other than its Aliases.
fn believed(history: &History, place: Place) -> BTreeMap<Property, Vec<Run>> {
    let mut properties = statement_model::belief(history, place, None).properties;
    for run in properties.values_mut().flatten() {
        run.from = run.from.filter(|date| *date != limit(Side::From));
        run.to = run.to.filter(|date| *date != limit(Side::To));
    }
    properties
}

fn order(statement: &Statement) -> (u64, u32) {
    (statement.number, statement.position)
}

fn rank(history: &History, s: &Statement) -> Option<(i32, Instant, Instant, (u64, u32))> {
    let episode = history.episodes.get(&s.episode)?;
    Some((episode.authority, episode.reference, s.recorded, order(s)))
}

/// What a history reaches about a place, each by name, and whether it does.
fn rules(history: &History, place: Place) -> Vec<(&'static str, bool)> {
    let now = believed(history, place);
    let differs = |other: &History| believed(other, place) != now;
    let without = |kind: fn(&Body) -> bool| differs(&only(history, |s| !kind(&s.body)));
    let said = all_stated(&only(history, |s| {
        matches!(s.body, Body::Contribution { .. })
    }));
    // A Replacement looks at whether a start of a Contribution is open.
    let not_replaced = only(history, |s| !matches!(s.body, Body::Replacement { .. }));
    let mut rules = vec![
        // Only step 3 reads the mark, and a date with it narrows nothing.
        ("a finer date narrows", differs(&marked(history, true))),
        (
            "a date from the Reference time does not narrow",
            differs(&marked(history, false)),
        ),
        (
            "a repeat takes a date",
            believed(&all_stated(&not_replaced), place) != believed(&not_replaced, place),
        ),
        // With Contributions alone and no repeat, it does nothing else.
        (
            "stored order breaks a tie in rank",
            believed(&last_stored_first(&said), place) != believed(&said, place),
        ),
        (
            "Recorded time decides",
            differs(&{
                let mut history = history.clone();
                for statement in &mut history.statements {
                    statement.recorded = Instant::MIN;
                }
                history
            }),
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
                let past = statement_model::belief(history, place, at).properties;
                !past.is_empty() && past != now
            }),
        ),
        (
            "a property reads two values",
            now.values()
                .any(|runs| runs.iter().any(|run| run.value != runs[0].value)),
        ),
        (
            "a property reads one value in two runs",
            now.values().any(|runs| {
                let values: BTreeSet<&Value> = runs.iter().map(|run| &run.value).collect();
                values.len() < runs.len()
            }),
        ),
        (
            "a Correction changes belief",
            without(|body| matches!(body, Body::Correction { .. })),
        ),
        (
            "a Retraction changes belief",
            without(|body| matches!(body, Body::Retraction { .. })),
        ),
        (
            "an End changes belief",
            without(|body| matches!(body, Body::End { .. })),
        ),
        (
            "a Bound statement changes belief",
            without(|body| matches!(body, Body::Bound { .. })),
        ),
    ];
    rules.push((
        "a Correction takes back a finer end",
        takes_back_a_finer_end(history, place),
    ));
    rules.extend(silent(history, place));
    rules.extend(bounds(history, place));
    rules.extend(repeats::rules(history, place));
    rules
}

/// What a history holds, wherever it is, each by name.
fn holds(history: &History) -> [(&'static str, bool); 3] {
    [
        (
            "a Statement of an erased Episode is listed",
            (history.statements.iter()).any(|s| !history.episodes.contains_key(&s.episode)),
        ),
        (
            "an erased Statement is named",
            (history.statements.iter().flat_map(|s| named(&s.body)))
                .any(|id| history.statements.iter().all(|s| s.id != id)),
        ),
        (
            "the list is not in stored order",
            !history.statements.iter().map(order).is_sorted(),
        ),
    ]
}

/// The Statements that one names.
fn named(body: &Body) -> Vec<StatementId> {
    match body {
        Body::Correction { replaces, .. } => replaces.iter().copied().collect(),
        Body::Retraction { targets } => targets.iter().copied().collect(),
        Body::Bound { targets, .. } => targets.iter().map(|(id, _)| *id).collect(),
        _ => Vec::new(),
    }
}

/// The history in which an Edge holds at every instant, above all others. Its
/// value is its own, so that it is no repeat. A Node stays as it is.
fn held_throughout(history: &History, place: Place) -> History {
    let mut history = history.clone();
    let Place::Edge(_) = place else {
        return history;
    };
    let alone = EpisodeId(u128::MAX - 2);
    let episode = Episode {
        authority: i32::MAX,
        reference: Instant::MAX,
        retracted: None,
    };
    history.episodes.insert(alone, episode);
    history.statements.push(Statement {
        id: StatementId(u128::MAX - 2),
        place,
        episode: alone,
        recorded: Instant::MAX,
        number: u64::MAX,
        position: 0,
        body: Body::Contribution {
            property: Property::Holds,
            value: Value("everywhere".into()),
            from: None,
            to: None,
        },
    });
    history
}

/// An instant far after every date that is drawn.
fn far(before_the_last: i64) -> Date {
    let at = Instant::from_microsecond(Instant::MAX.microsecond() - before_the_last);
    Date {
        period: Period::containing(at.expect("a year in range"), Precision::Instant),
        from_reference: false,
    }
}

/// The run of one more Correction of a property, above all others and with no
/// dates, that names this statement and `also`, which is stored just before it.
/// So its dates are those after step 4 of what it names that has some time.
fn cut_to(
    history: &History,
    place: Place,
    property: &Property,
    named: StatementId,
    also: Option<Body>,
) -> Run {
    let alone = EpisodeId(u128::MAX);
    let mark = Value("cut to what it names".into());
    // A property reads only where its Edge holds.
    let mut history = match property {
        Property::Named(_) => held_throughout(history, place),
        Property::Holds => history.clone(),
    };
    let episode = Episode {
        authority: i32::MAX,
        reference: Instant::MAX,
        retracted: None,
    };
    history.episodes.insert(alone, episode);
    let id = |position: u32| StatementId(u128::MAX - 10 - u128::from(position));
    let replaces = (also.iter().map(|_| id(1))).chain([named]).collect();
    let correction = Body::Correction {
        property: property.clone(),
        value: mark.clone(),
        from: None,
        to: None,
        replaces,
    };
    for (position, body) in also
        .map(|body| (1, body))
        .into_iter()
        .chain([(2, correction)])
    {
        history.statements.push(Statement {
            id: id(position),
            place,
            episode: alone,
            recorded: Instant::MAX,
            number: u64::MAX,
            position,
            body,
        });
    }
    let belief = statement_model::belief(&history, place, None);
    let run = (belief.properties[property].iter()).find(|run| run.value == mark);
    run.expect("nothing ranks above it").clone()
}

/// The history in which a Contribution states these dates on the sides that it
/// left open.
fn taking(history: &History, contribution: StatementId, dates: &Run) -> History {
    let taken = |own: Option<Date>, taken: Option<Period>, side| {
        own.or(Some(Date {
            period: taken.unwrap_or(limit(side)),
            from_reference: false,
        }))
    };
    let mut history = history.clone();
    for s in (history.statements.iter_mut()).filter(|s| s.id == contribution) {
        if let Body::Contribution { from, to, .. } = &mut s.body {
            *from = taken(*from, dates.from, Side::From);
            *to = taken(*to, dates.to, Side::To);
        }
    }
    history
}

/// Whether the Correction `s` says nothing. A Contribution far after every other
/// date is named with it, so when `s` has no time the cut starts there.
fn says_nothing(history: &History, s: &Statement, property: &Property) -> bool {
    let contribution = Body::Contribution {
        property: property.clone(),
        value: Value("far after the others".into()),
        from: Some(far(2)),
        to: Some(far(1)),
    };
    cut_to(history, s.place, property, s.id, Some(contribution)).from == Some(far(2).period)
}

/// Whether a Correction about the place says nothing, and then whether an
/// End or a Contribution of its property was stored after it, and whether a
/// later Correction names it.
fn silent(history: &History, place: Place) -> [(&'static str, bool); 3] {
    let counted = |s: &&Statement| s.place == place && counts_now(history, s);
    let (mut any, mut followed, mut named) = (false, false, false);
    for s in history.statements.iter().filter(counted) {
        let Body::Correction {
            property: corrected,
            ..
        } = &s.body
        else {
            continue;
        };
        if !says_nothing(history, s, corrected) {
            continue;
        }
        any = true;
        let later = history.statements.iter().filter(counted);
        for other in later.filter(|other| order(other) > order(s)) {
            match &other.body {
                Body::End { property, .. } | Body::Contribution { property, .. } => {
                    followed |= property == corrected;
                }
                Body::Correction { replaces, .. } => named |= replaces.contains(&s.id),
                _ => {}
            }
        }
    }
    [
        ("a Correction says nothing", any),
        (
            "an End or a Contribution follows a Correction that says nothing",
            followed,
        ),
        ("a Correction names one that says nothing", named),
    ]
}

fn counts_now(history: &History, statement: &Statement) -> bool {
    let episode = history.episodes.get(&statement.episode);
    episode.is_some_and(|episode| episode.retracted.is_none())
}

/// Where the readings of a place change, and to what.
fn changes(history: &History, place: Place) -> Vec<(Value, Option<Instant>, Option<Instant>)> {
    let runs = believed(history, place).into_values().flatten();
    runs.map(|run| {
        let [from, to] = [run.from, run.to].map(|date| date.map(Period::start));
        (run.value, from, to)
    })
    .collect()
}

/// Whether a Correction's rejection goes on to a finer end. An end that is an
/// instant has none after it. Each Correction gets a value of its own, so that
/// no other statement narrows its end.
fn takes_back_a_finer_end(history: &History, place: Place) -> bool {
    let mut history = history.clone();
    for s in &mut history.statements {
        if let Body::Correction { value, .. } = &mut s.body {
            *value = Value(format!("{:?}", s.id));
        }
    }
    let before = changes(&history, place);
    for s in &mut history.statements {
        if let Body::Correction { to: Some(to), .. } = &mut s.body {
            to.period = Period::containing(to.period.start(), Precision::Instant);
        }
    }
    changes(&history, place) != before
}

/// What the Bound statements about the place that count do to one
/// statement: whether the dates of two would leave it no time, and whether one
/// names the date that it holds, which is from the Reference time.
fn bounds(history: &History, place: Place) -> [(&'static str, bool); 2] {
    let counted = |s: &&Statement| s.place == place && counts_now(history, s);
    let moves: Vec<(StatementId, Side, Date)> = (history.statements.iter().filter(counted))
        .filter_map(|s| match &s.body {
            Body::Bound { targets, at } => Some(targets.iter().map(|(id, side)| (*id, *side, *at))),
            _ => None,
        })
        .flatten()
        .collect();
    let no_time = moves.iter().any(|(id, side, from)| {
        *side == Side::From
            && (moves.iter()).any(|(other, side, to)| {
                other == id && *side == Side::To && from.period.start() >= to.period.start()
            })
    });
    let held = |id: StatementId, side: Side| {
        let named = history.statements.iter().find(|s| s.id == id)?;
        match (&named.body, side) {
            (Body::Contribution { from, .. } | Body::Correction { from, .. }, Side::From) => *from,
            (Body::Contribution { to, .. } | Body::Correction { to, .. }, Side::To) => *to,
            _ => None,
        }
    };
    let to_itself = moves.iter().any(|(id, side, at)| {
        !at.from_reference
            && held(*id, *side).is_some_and(|own| own.from_reference && own.period == at.period)
    });
    [
        ("two moved dates would leave no time", no_time),
        (
            "a date from the Reference time is moved to itself",
            to_itself,
        ),
    ]
}

/// Each call, and each refusal that `RULES.md` gives for it. They are counted
/// from 0, so that one never reached fails the test.
const OUTCOMES: [(&str, &[Refusal]); 8] = {
    use Refusal::{Changed, EpisodeGone, NoTime, Nothing};
    [
        ("Contribute", &[EpisodeGone, NoTime, Nothing]),
        ("AddAlias", &[EpisodeGone, Nothing]),
        ("Correct", &[EpisodeGone, NoTime, Changed, Nothing]),
        ("Retract", &[EpisodeGone, Nothing, Changed]),
        ("RetractAlias", &[EpisodeGone, Changed]),
        ("MoveDate", &[EpisodeGone, Changed, Nothing, NoTime]),
        ("End", &[EpisodeGone, Nothing]),
        ("Replace", &[EpisodeGone, Nothing]),
    ]
};

fn refused(call: &str, refusal: Refusal) -> String {
    format!("{call}: {refusal:?}")
}

fn stored(call: &str) -> String {
    format!("{call} is stored")
}

/// What a call stored or why it was refused, by name.
fn outcome(call: &Call, answer: &Stored) -> String {
    let call = match call {
        Call::Contribute { .. } => "Contribute",
        Call::AddAlias { .. } => "AddAlias",
        Call::Correct { .. } => "Correct",
        Call::Retract { .. } => "Retract",
        Call::RetractAlias { .. } => "RetractAlias",
        Call::MoveDate { .. } => "MoveDate",
        Call::End { .. } => "End",
        Call::Replace { .. } => "Replace",
    };
    match answer {
        Ok(_) => stored(call),
        Err(refusal) => refused(call, *refusal),
    }
}

/// Whether a caller that saw nothing is refused because a value is read.
fn saw_nothing(call: &Call, answer: &Stored) -> bool {
    let Call::Correct { values, .. } = call else {
        return false;
    };
    *answer == Err(Refusal::Changed) && values.values().all(|value| value.saw.is_none())
}

/// Whether a MoveDate is refused for a statement that it would name alone: the
/// run that the caller looks at has time with the new date.
fn leaves_the_run_time(history: &History, call: &Call, answer: &Stored) -> bool {
    let Call::MoveDate {
        place,
        at,
        property,
        side,
        to,
        ..
    } = call
    else {
        return false;
    };
    let belief = believed(history, *place);
    let run = (belief.get(property).into_iter().flatten()).find(|run| {
        run.from.is_none_or(|from| from.start() <= *at) && run.to.is_none_or(|to| *at < to.start())
    });
    let has_time = run.is_some_and(|run| {
        let (from, to) = match side {
            Side::From => (Some(to.period), run.to),
            Side::To => (run.from, Some(to.period)),
        };
        from.zip(to)
            .is_none_or(|(from, to)| from.start() < to.start())
    });
    *answer == Err(Refusal::NoTime) && has_time
}

/// What a stored MoveDate names, each by name, and whether it does.
fn moves(history: &History, call: &Call, stored: &Stored) -> [(&'static str, bool); 2] {
    let targets = match stored.as_deref() {
        Ok([only]) => match &only.body {
            Body::Bound { targets, .. } => targets.clone(),
            _ => BTreeSet::new(),
        },
        _ => BTreeSet::new(),
    };
    let sides: BTreeSet<Side> = targets.iter().map(|(_, side)| *side).collect();
    [
        ("MoveDate names a start and an end", sides.len() == 2),
        (
            "MoveDate names what a Correction that stays rejects there",
            (targets.iter()).any(|target| stays(history, call, &targets, *target)),
        ),
    ]
}

/// Whether a Correction that does not move with the call hides the statement
/// named, just inside the date that the call moves.
fn stays(
    history: &History,
    call: &Call,
    targets: &BTreeSet<(StatementId, Side)>,
    (target, side): (StatementId, Side),
) -> bool {
    let Call::MoveDate { saw, .. } = call else {
        return false;
    };
    let inside = match side {
        Side::From => saw.start(),
        Side::To => saw.start().just_before(),
    };
    history.statements.iter().any(|correction| {
        let Body::Correction {
            property, replaces, ..
        } = &correction.body
        else {
            return false;
        };
        if !replaces.contains(&target) || targets.contains(&(correction.id, side)) {
            return false;
        }
        // It rejects no statement of another property, and none above it.
        let can_reject = history.statements.iter().any(|s| {
            s.id == target
                && matches!(&s.body, Body::Contribution { property: of, .. }
                    | Body::Correction { property: of, .. } if of == property)
                && rank(history, s) < rank(history, correction)
        });
        if !can_reject {
            return false;
        }
        // The two alone, with the other statements that the Correction names,
        // which cut its dates. A property reads only where its Edge holds.
        let held = held_throughout(history, correction.place);
        let mut told = only(&held, |s| {
            s.id == correction.id
                || replaces.contains(&s.id)
                || matches!(s.body, Body::Bound { .. })
                || (s.number == u64::MAX && *property != Property::Holds)
        });
        let mark = says_only(&mut told, correction.id);
        let belief = statement_model::belief(&told, correction.place, None);
        let mut runs = belief.properties.get(property).into_iter().flatten();
        runs.any(|run| {
            let date = match side {
                Side::From => run.from,
                Side::To => run.to,
            };
            run.value == mark
                && run.from.is_none_or(|from| from.start() <= inside)
                && run.to.is_none_or(|to| inside < to.start())
                && date.is_none_or(|date| date.start() != saw.start())
        })
    })
}

/// Gives a Correction a value of its own, and returns it.
fn says_only(history: &mut History, correction: StatementId) -> Value {
    let mark = Value("only it says this".into());
    for s in &mut history.statements {
        match &mut s.body {
            Body::Correction { value, .. } if s.id == correction => *value = mark.clone(),
            _ => {}
        }
    }
    mark
}

/// Counts what one case reaches, each once.
fn count(case: &Case, counts: &mut BTreeMap<String, u32>) {
    let mut reached: BTreeMap<String, bool> = BTreeMap::new();
    let mut calls = Vec::new();
    let Ok(history) = case.run(
        |history, place| Ok::<_, Infallible>(statement_model::belief(history, place, None)),
        |history, call| {
            let stored = statement_model::call(history, call);
            calls.push((history.clone(), call.clone(), stored.clone()));
            Ok(stored)
        },
    );
    for (history, call, stored) in calls {
        reached.insert(outcome(&call, &stored), true);
        let seen = ("Correct: a caller saw nothing", saw_nothing(&call, &stored));
        let seen = (moves(&history, &call, &stored).into_iter())
            .chain([
                seen,
                (
                    "MoveDate: NoTime for a statement where the run has time",
                    leaves_the_run_time(&history, &call, &stored),
                ),
                (
                    "Correct: the Edge does not hold there",
                    edges::does_not_hold(&history, &call, &stored),
                ),
            ])
            .chain(edges::replaces(&history, &call, &stored))
            .chain(aliases::retracts(&history, &call, &stored));
        for (name, holds) in seen {
            *reached.entry(name.into()).or_default() |= holds;
        }
    }
    let rules = (rules(&history, NODE).into_iter())
        .chain(rules(&history, EDGE))
        .chain(holds(&history))
        .chain(edges::rules(&history))
        .chain(aliases::rules(&history));
    for (name, holds) in rules {
        *reached.entry(name.into()).or_default() |= holds;
    }
    for (name, holds) in reached {
        *counts.entry(name).or_default() += u32::from(holds);
    }
}

#[test]
fn the_generator_reaches_each_rule_call_and_refusal() {
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[0; 32]);
    let mut runner = TestRunner::new_with_rng(Config::default(), rng);
    let mut counts = BTreeMap::new();
    for (call, refusals) in OUTCOMES {
        counts.insert(stored(call), 0);
        counts.extend(refusals.iter().map(|refusal| (refused(call, *refusal), 0)));
    }
    for _ in 0..CASES {
        let drawn = case().new_tree(&mut runner).expect("nothing is rejected");
        count(&drawn.current(), &mut counts);
    }
    println!("{counts:#?}");
    for name in RARE {
        assert!(counts.contains_key(name), "nothing is counted as {name}");
    }
    let floor = |name: &str| match RARE.contains(&name) {
        true => RARE_FLOOR,
        false => FLOOR,
    };
    let few: Vec<_> = (counts.iter())
        .filter(|(name, count)| **count < floor(name))
        .collect();
    assert!(
        few.is_empty(),
        "too few cases reach {few:#?}\nof {counts:#?}"
    );
}
