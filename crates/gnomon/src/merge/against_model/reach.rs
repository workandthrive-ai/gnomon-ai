//! What the generator reaches, counted on one fixed seed. Most rules are
//! switched off by changing the data they read, and a case reaches the rule
//! when that changes what the model believes. The others are seen in a call or
//! in the history.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use gnomon_model::statement::{
    Belief, Body, Call, Date, Episode, EpisodeId, History, Instant, Period, Precision, Property,
    Refusal, Side, Statement, StatementId, Value,
};
use gnomon_model::statement_model;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

use super::generator::{Case, NODES, case};
use super::{Stored, known_ats};

/// The cases that the counts are taken over.
const CASES: u32 = 5_000;

/// The fewest of those cases that reach each thing, other than those in
/// [`RARE`].
const FLOOR: u32 = 100;

/// The fewest that reach each of [`RARE`]. So few are enough because a small
/// fault in each rule there failed the comparison in every run tried.
const RARE_FLOOR: u32 = 20;

/// What calls seldom reach.
const RARE: [&str; 8] = [
    "Correct: NoTime",
    "Correct: a caller saw nothing",
    "MoveDate names what a Correction that stays rejects there",
    "MoveDate: Nothing",
    "Retract: Changed",
    "a date from the Reference time is moved to itself",
    "an erased Statement is named",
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

/// What the model believes now about the first Node.
fn believed(history: &History) -> Belief {
    let mut belief = statement_model::belief(history, NODES[0], None);
    for run in belief.properties.values_mut().flatten() {
        run.from = run.from.filter(|date| *date != limit(Side::From));
        run.to = run.to.filter(|date| *date != limit(Side::To));
    }
    belief
}

fn order(statement: &Statement) -> (u64, u32) {
    (statement.number, statement.position)
}

fn rank(history: &History, s: &Statement) -> Option<(i32, Instant, Instant, (u64, u32))> {
    let episode = history.episodes.get(&s.episode)?;
    Some((episode.authority, episode.reference, s.recorded, order(s)))
}

/// What a history reaches, each by name, and whether it does.
fn rules(history: &History) -> Vec<(&'static str, bool)> {
    let now = believed(history);
    let differs = |other: &History| believed(other) != now;
    let without = |kind: fn(&Body) -> bool| differs(&only(history, |s| !kind(&s.body)));
    let said = all_stated(&only(history, |s| {
        matches!(s.body, Body::Contribution { .. })
    }));
    let mut rules = vec![
        // Only step 3 reads the mark, and a date with it narrows nothing.
        ("a finer date narrows", differs(&marked(history, true))),
        (
            "a date from the Reference time does not narrow",
            differs(&marked(history, false)),
        ),
        ("a repeat takes a date", differs(&all_stated(history))),
        // With Contributions alone and no repeat, it does nothing else.
        (
            "stored order breaks a tie in rank",
            believed(&last_stored_first(&said)) != believed(&said),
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
                let past = statement_model::belief(history, NODES[0], at);
                past != Belief::default() && past != now
            }),
        ),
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
        (
            "the list is not in stored order",
            !history.statements.iter().map(order).is_sorted(),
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
        takes_back_a_finer_end(history),
    ));
    rules.extend(silent(history));
    rules.extend(bounds(history));
    rules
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

/// Whether the Correction `s` says nothing. One more Correction, above all
/// others, names it and a Contribution far after every other date. That one is
/// cut to what it names that has some time, so when `s` has none it starts where
/// the Contribution does.
fn says_nothing(history: &History, s: &Statement, property: &Property) -> bool {
    let alone = EpisodeId(u128::MAX);
    let mark = Value("cut to what it names".into());
    let far = |microsecond: i64| {
        let at = Instant::from_microsecond(Instant::MAX.microsecond() - microsecond);
        Some(Date {
            period: Period::containing(at.expect("a year in range"), Precision::Instant),
            from_reference: false,
        })
    };
    let probe = |position, body| Statement {
        id: StatementId(u128::MAX - u128::from(position)),
        episode: alone,
        number: u64::MAX,
        position,
        body,
        ..s.clone()
    };
    let contribution = probe(
        0,
        Body::Contribution {
            property: property.clone(),
            value: Value("far after the others".into()),
            from: far(2),
            to: far(1),
        },
    );
    let correction = probe(
        1,
        Body::Correction {
            property: property.clone(),
            value: mark.clone(),
            from: None,
            to: None,
            replaces: [s.id, contribution.id].into(),
        },
    );
    let mut history = history.clone();
    let episode = Episode {
        authority: i32::MAX,
        ..history.episodes[&s.episode]
    };
    history.episodes.insert(alone, episode);
    history.statements.extend([contribution, correction]);
    let belief = statement_model::belief(&history, s.place, None);
    let run = (belief.properties[property].iter()).find(|run| run.value == mark);
    run.expect("nothing ranks above it").from == far(2).map(|date| date.period)
}

/// Whether a Correction about the first Node says nothing, and then whether an
/// End or a Contribution of its property was stored after it, and whether a
/// later Correction names it.
fn silent(history: &History) -> [(&'static str, bool); 3] {
    let counted = |s: &&Statement| s.place == NODES[0] && counts_now(history, s);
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

/// Where the first Node's readings change, and to what.
fn changes(history: &History) -> Vec<(Value, Option<Instant>, Option<Instant>)> {
    let runs = believed(history).properties.into_values().flatten();
    runs.map(|run| {
        let [from, to] = [run.from, run.to].map(|date| date.map(Period::start));
        (run.value, from, to)
    })
    .collect()
}

/// Whether a Correction's rejection goes on to a finer end. An end that is an
/// instant has none after it. Each Correction gets a value of its own, so that
/// no other statement narrows its end.
fn takes_back_a_finer_end(history: &History) -> bool {
    let mut history = history.clone();
    for s in &mut history.statements {
        if let Body::Correction { value, .. } = &mut s.body {
            *value = Value(format!("{:?}", s.id));
        }
    }
    let before = changes(&history);
    for s in &mut history.statements {
        if let Body::Correction { to: Some(to), .. } = &mut s.body {
            to.period = Period::containing(to.period.start(), Precision::Instant);
        }
    }
    changes(&history) != before
}

/// What the Bound statements about the first Node that count do to one
/// statement: whether the dates of two would leave it no time, and whether one
/// names the date that it holds, which is from the Reference time.
fn bounds(history: &History) -> [(&'static str, bool); 2] {
    let counted = |s: &&Statement| s.place == NODES[0] && counts_now(history, s);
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
const OUTCOMES: [(&str, &[Refusal]); 5] = {
    use Refusal::{Changed, EpisodeGone, NoTime, Nothing};
    [
        ("Contribute", &[EpisodeGone, NoTime, Nothing]),
        ("Correct", &[EpisodeGone, NoTime, Changed, Nothing]),
        ("Retract", &[EpisodeGone, Nothing, Changed]),
        ("MoveDate", &[EpisodeGone, Changed, Nothing, NoTime]),
        ("End", &[EpisodeGone, Nothing]),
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
        Call::Correct { .. } => "Correct",
        Call::Retract { .. } => "Retract",
        Call::MoveDate { .. } => "MoveDate",
        Call::End { .. } => "End",
        Call::AddAlias { .. } | Call::RetractAlias { .. } | Call::Replace { .. } => {
            unimplemented!("not drawn yet (#809, #810)")
        }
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
        // which cut its dates.
        let mut told = only(history, |s| {
            s.id == correction.id
                || replaces.contains(&s.id)
                || matches!(s.body, Body::Bound { .. })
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
        for (name, holds) in moves(&history, &call, &stored).into_iter().chain([seen]) {
            *reached.entry(name.into()).or_default() |= holds;
        }
    }
    for (name, holds) in rules(&history) {
        reached.insert(name.into(), holds);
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
    println!("{counts:#?}");
}
