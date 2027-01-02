//! What the generator reaches, counted on one fixed seed. Most rules are
//! switched off by changing the data they read, and a case reaches the rule
//! when that changes what the model believes. The others are seen in a call or
//! in the history.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use gnomon_model::statement::{
    Belief, Body, Call, Date, Episode, EpisodeId, History, Instant, Period, Precision, Refusal,
    Side, Statement, StatementId, Value,
};
use gnomon_model::statement_model;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

use super::generator::{Case, NODES, case};
use super::{Stored, known_ats};

/// The cases that the counts are taken over.
const CASES: u32 = 5_000;

/// The fewest of those cases that reach each thing. The rarest, a MoveDate
/// that is refused with `Nothing`, had 26.
const FLOOR: u32 = 20;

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
    rules.extend(silent(history));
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

/// The history with `statement` alone in an Episode that outranks all others,
/// so that nothing else decides whether it is read.
fn outranking(history: &History, statement: StatementId) -> History {
    let alone = EpisodeId(u128::MAX);
    let mut history = history.clone();
    for s in &mut history.statements {
        if s.id == statement {
            let episode = Episode {
                authority: i32::MAX,
                ..history.episodes[&s.episode]
            };
            history.episodes.insert(alone, episode);
            s.episode = alone;
        }
    }
    history
}

/// Whether a Correction about the first Node says nothing, and then whether an
/// End or a Contribution of its property was stored after it, and whether a
/// later Correction names it.
fn silent(history: &History) -> [(&'static str, bool); 3] {
    let counted = |s: &&Statement| {
        let episode = history.episodes.get(&s.episode);
        s.place == NODES[0] && episode.is_some_and(|episode| episode.retracted.is_none())
    };
    let (mut any, mut followed, mut named) = (false, false, false);
    for s in history.statements.iter().filter(counted) {
        let Body::Correction {
            property: corrected,
            ..
        } = &s.body
        else {
            continue;
        };
        // Up to it, and the Bound statements, which move the dates of both.
        let mut told = only(&outranking(history, s.id), |other| {
            order(other) <= order(s) || matches!(other.body, Body::Bound { .. })
        });
        let mark = says_only(&mut told, s.id);
        let runs = believed(&told).properties.remove(corrected);
        if runs.is_some_and(|runs| runs.iter().any(|run| run.value == mark)) {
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
        for (name, holds) in moves(&history, &call, &stored) {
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
    let rare = counts.values().any(|count| *count < FLOOR);
    assert!(
        !rare,
        "fewer than {FLOOR} cases reach something: {counts:#?}"
    );
    println!("{counts:#?}");
}
