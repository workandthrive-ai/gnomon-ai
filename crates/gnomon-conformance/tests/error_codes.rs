//! The error-code rule (#322): every stable code of the core is asserted by a
//! conformance case, or is on [`CODES_WITHOUT_A_CASE`] with its reason. A new
//! code fails here until someone decides which way it goes, and a listed code
//! that a case asserts fails too, so the list cannot go stale.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use gnomon::api::ErrorCode;
use gnomon_conformance::{
    CODES_WITHOUT_A_CASE, Expect, bindings_dir, cases_dir, load_cases, tokens_dir,
};

/// The codes some step of some case, or of some token case, expects.
fn asserted() -> BTreeSet<String> {
    [cases_dir(), bindings_dir(), tokens_dir()]
        .iter()
        .flat_map(|dir| load_cases(dir).unwrap())
        .flat_map(|(_, case)| case.steps)
        .filter_map(|step| match step.expect {
            Expect::Error(code) => Some(code),
            Expect::Ok(_) => None,
        })
        .collect()
}

fn listed() -> BTreeSet<&'static str> {
    CODES_WITHOUT_A_CASE.iter().map(|(code, _)| *code).collect()
}

#[test]
fn every_stable_code_is_asserted_by_a_case_or_is_listed() {
    let (asserted, listed) = (asserted(), listed());
    let undecided: Vec<&str> = ErrorCode::ALL
        .iter()
        .map(|code| code.as_str())
        .filter(|code| !asserted.contains(*code) && !listed.contains(code))
        .collect();
    assert_eq!(
        undecided,
        Vec::<&str>::new(),
        "add a case that expects each code, or list it in CODES_WITHOUT_A_CASE with the reason"
    );
}

#[test]
fn no_listed_code_is_asserted_by_a_case() {
    let asserted = asserted();
    let stale: Vec<&str> = listed()
        .into_iter()
        .filter(|code| asserted.contains(*code))
        .collect();
    assert_eq!(
        stale,
        Vec::<&str>::new(),
        "a case expects each of these: take it off CODES_WITHOUT_A_CASE"
    );
}

/// A misspelt or removed code would otherwise stay on the list unnoticed.
#[test]
fn every_listed_code_is_a_stable_code_listed_once_with_a_reason() {
    let stable: BTreeSet<&str> = ErrorCode::ALL.iter().map(|code| code.as_str()).collect();
    for (code, reason) in CODES_WITHOUT_A_CASE {
        assert!(stable.contains(code), "{code} is not a stable code");
        assert!(!reason.trim().is_empty(), "{code} has no reason");
    }
    assert_eq!(
        listed().len(),
        CODES_WITHOUT_A_CASE.len(),
        "a code is listed twice"
    );
}
