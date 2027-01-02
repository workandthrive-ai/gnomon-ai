//! The merge function against the reference model, on random histories
//! (ADR-0066). The two are written apart from `RULES.md`, so a history on which
//! they differ is settled from that text, and the side that is wrong is fixed.
//!
//! A case is a list of calls about two Nodes or about three Edges that can
//! replace each other, by Episodes that can wait to be processed and can be
//! retracted or erased between two calls. Each call is made from what is
//! believed when its turn comes, as a caller makes it, so the history holds only
//! what calls can store. Dates, Reference times and Recorded times each come
//! from a few instants, and Aliases from a few names, so that they meet often.
//!
//! At each call, both sides are asked for belief now about its Node or Edge, and
//! for what the call stores or why it is refused. After the last call they are
//! asked for belief about every Node and Edge at every known-at where it can
//! change.
//!
//! `GNOMON_MODEL_CASES` sets how many cases are compared, by default [`CASES`],
//! on a new random seed each run. nextest ends a test after 180 s, so run a long
//! search with `cargo test`:
//! `GNOMON_MODEL_CASES=100000 cargo test -p gnomon --lib merge::against_model`.

mod generator;
mod reach;
mod text;

use std::collections::BTreeSet;

use gnomon_model::statement::{Belief, Call, History, Instant, NewStatement, Place, Refusal};
use gnomon_model::statement_model;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestError, TestRunner};

use generator::{Case, PLACES, case};

/// The cases compared by default.
const CASES: u32 = 5_000;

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

fn agree_on_belief(
    history: &History,
    place: Place,
    known_at: Option<Instant>,
) -> Result<Belief, TestCaseError> {
    let merged = super::belief(history, place, known_at);
    let model = statement_model::belief(history, place, known_at);
    prop_assert!(
        merged == model,
        "{place:?} at the known-at {}\nthe merge function: {}\nthe model: {}\n\nstored:\n{}",
        known_at.map_or("now".into(), text::time),
        text::belief(&merged),
        text::belief(&model),
        text::history(history),
    );
    Ok(model)
}

type Stored = Result<Vec<NewStatement>, Refusal>;

fn agree_on_call(history: &History, call: &Call) -> Result<Stored, TestCaseError> {
    let merged = super::call::new_statements(history, call);
    let model = statement_model::call(history, call);
    prop_assert!(
        merged == model,
        "{}\nthe merge function: {}\nthe model: {}\n\nstored before the call:\n{}",
        text::call(call),
        text::stored(&merged),
        text::stored(&model),
        text::history(history),
    );
    Ok(model)
}

fn agrees(case: &Case) -> Result<(), TestCaseError> {
    let history = case.run(
        |history, place| agree_on_belief(history, place, None),
        agree_on_call,
    )?;
    for known_at in known_ats(&history) {
        for place in PLACES {
            agree_on_belief(&history, place, known_at)?;
        }
    }
    Ok(())
}

#[test]
fn the_merge_function_believes_and_stores_what_the_model_does() {
    let cases = std::env::var("GNOMON_MODEL_CASES").ok().map_or(CASES, |v| {
        v.parse()
            .unwrap_or_else(|_| panic!("GNOMON_MODEL_CASES is not a whole number: {v}"))
    });
    assert_ne!(cases, 0, "GNOMON_MODEL_CASES=0 compares nothing");
    let config = Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    };
    match TestRunner::new(config).run(&case(), |case| agrees(&case)) {
        Ok(()) => {}
        // The case is for a side that panics, which leaves no history to print.
        Err(TestError::Fail(why, case)) => panic!("{why}\n\ndrawn as:\n{case:?}"),
        Err(TestError::Abort(why)) => panic!("{why}"),
    }
}
