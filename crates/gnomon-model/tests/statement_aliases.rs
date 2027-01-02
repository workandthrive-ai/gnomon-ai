//! The Aliases of a Node, as the reference model of the new Store core computes
//! them (ADR-0066). Each expected name is worked out by hand from "Aliases" in
//! `src/statement/RULES.md`.

#![cfg(feature = "model")]

mod support;

use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::statement::{History, Instant, NodeId, Place};
use gnomon_model::statement_model::belief;
use support::*;

#[track_caller]
fn known_as<const N: usize>(said: &[Said], names: [&str; N]) {
    known_as_at(&history(said), None, names);
}

#[track_caller]
fn known_as_at<const N: usize>(history: &History, known_at: Option<Instant>, names: [&str; N]) {
    let belief = belief(history, NODE, known_at);
    assert_eq!(belief.aliases, BTreeSet::from(names.map(String::from)));
}

#[test]
fn a_node_is_known_by_every_name_that_was_said() {
    known_as(&[alias("Ada"), alias("Countess")], ["Ada", "Countess"]);
    known_as(&[], []);
    // Of another Node, and a property called `name`.
    let other = alias("Ada").on(Place::Node(NodeId(2)));
    known_as(&[other, say("Ada").of("name")], []);
}

#[test]
fn a_name_is_one_alias_however_it_is_spaced_or_cased() {
    known_as(&[alias("ada"), alias("  Ada\n")], ["Ada"]);
    known_as(&[alias("ÉMILE"), alias("émile")], ["émile"]);
    // Inner spaces count.
    known_as(&[alias("Ada L"), alias("Ada  L")], ["Ada L", "Ada  L"]);
    // The highest-ranked statement spells it, and not the last one.
    known_as(&[alias("ADA").authority(1), alias("ada")], ["ADA"]);
}

#[test]
fn a_retraction_removes_the_statements_of_a_name_within_authority() {
    known_as(&[alias("Ada"), alias("Bea"), retract([0])], ["Bea"]);
    // The spelling is that of what is left.
    known_as(&[alias("ada"), alias("ADA"), retract([1])], ["ada"]);
    known_as(&[alias("Ada").authority(1), retract([0])], ["Ada"]);
    known_as(&[alias("Ada").authority(1), retract([0]).authority(1)], []);
    // Said again, it is an Alias again.
    known_as(&[alias("Ada"), retract([0]), alias("ada")], ["ada"]);
}

#[test]
fn an_alias_depends_on_the_known_at_and_on_no_date() {
    let said = [
        alias("Ada").recorded(midnight(3, 1)),
        alias("Bea")
            .recorded(midnight(4, 1))
            .retracted(midnight(6, 1)),
        retract([0]).recorded(midnight(5, 1)),
    ];
    let history = history(&said);
    let at = |month| Some(midnight(month, 1));
    known_as_at(&history, at(2), []);
    known_as_at(&history, at(3), ["Ada"]);
    known_as_at(&history, at(4), ["Ada", "Bea"]);
    known_as_at(&history, at(5), ["Bea"]);
    known_as_at(&history, at(6), []);
    known_as_at(&history, None, []);
}

#[test]
fn an_alias_and_a_value_leave_each_other_alone() {
    let said = [alias("Ada"), say("a").from(month(3)), retract([0])];
    let belief = belief(&history(&said), NODE, None);
    let p = vec![run("a", Some(month(3)), None)];
    assert_eq!(belief.properties, BTreeMap::from([(named("p"), p)]));
    assert!(belief.aliases.is_empty());
}
