//! PROTOTYPE. One worked example of each read of a Node that changes. Each
//! asserts what the reference model reads today and what `said` reads.
//! `said_agreed.rs` and `said_edges_hand.rs` have the Edge examples.

#![allow(clippy::unwrap_used)]

use gnomon_model::one_pass::Op;
use gnomon_model::said::Log;
use gnomon_model::*;

const LAST: u32 = 30;

/// Episodes as (Reference time as a day, Authority), and one Node.
fn case(episodes: &[(i64, i64)], sequence: Vec<Tx>) -> Case {
    Case {
        rule: Rule::Ranked,
        episodes: episodes
            .iter()
            .map(|&(reference, authority)| Episode {
                scope: 0,
                reference,
                authority,
            })
            .collect(),
        node_scopes: vec![0],
        edges: vec![],
        edge_places: vec![],
        sequence,
    }
}

fn write(episode: usize, from: Option<Day>, to: Option<Day>, name: &'static str) -> Tx {
    Tx::Writes(vec![Write {
        node: 0,
        episode,
        valid: ValidTime {
            start: from,
            stop: to,
        },
        values: vec![(Property::Name, Some(name))],
    }])
}

fn repeat(episode: usize, day: Day) -> Tx {
    Tx::Restate {
        node: 0,
        episode,
        day,
        from: None,
        to: None,
    }
}

/// The names held on each of `days`, today and in the new model, once
/// `erased` Episodes are gone. "-" is nothing.
fn reads(c: &Case, erased: &[usize], days: &[Day]) -> (Vec<&'static str>, Vec<&'static str>) {
    let erasures: Vec<Erasure> = erased.iter().map(|&e| Erasure::Episode(e)).collect();
    let today = run(c, &erasures, LAST);
    let mut log = Log::new();
    for (t, tx) in c.sequence.iter().enumerate() {
        assert!(log.store(c, t, &Op::from(tx)), "{t}: {tx:?}");
    }
    let er = erasures
        .iter()
        .fold(Erased::default(), |er, &e| er.erase(e));
    let belief = log.belief(c, &er, c.sequence.len());
    let last = &today.steps.last().unwrap().reads[c.sequence.len() - 1][0];
    let old = days
        .iter()
        .map(|&d| last[d as usize].first().map_or("-", |x| x.1))
        .collect();
    let new = days
        .iter()
        .map(|&d| belief.values(c, 0, d)[0].unwrap_or("-"))
        .collect();
    (old, new)
}

/// A message of day 10 repeats a job stated to run from 20 to 25.
#[test]
fn a_repeat_dated_outside_what_it_repeats_covers_that_time_too() {
    let c = case(
        &[(1, 0), (10, 0)],
        vec![write(0, Some(20), Some(25), "Acme"), repeat(1, 22)],
    );
    let (today, new) = reads(&c, &[], &[10, 22, 27]);
    assert_eq!(today, ["-", "Acme", "-"]);
    // #706: day 10 does not read Acme without this message, so it is no
    // repeat, and its sides are open.
    assert_eq!(new, ["Acme", "Acme", "Acme"]);
}

/// Acme from 16, then Initech from 22 to 24. The Retraction of Initech.
#[test]
fn a_retraction_brings_back_what_was_outranked() {
    let c = case(
        &[(20, 0), (25, 0)],
        vec![
            write(0, Some(16), None, "Acme"),
            write(1, Some(22), Some(24), "Initech"),
            Tx::Retract {
                node: 0,
                episode: 1,
                day: 23,
            },
        ],
    );
    let (today, new) = reads(&c, &[], &[20, 23, 26]);
    assert_eq!(today, ["Acme", "-", "Acme"]);
    assert_eq!(new, ["Acme", "Acme", "Acme"]);
}

/// One statement, cut in two by another. Retracting the early part.
#[test]
fn a_retraction_rejects_a_statement_over_all_its_time() {
    let c = case(
        &[(1, 0), (2, 0), (3, 0)],
        vec![
            write(0, None, None, "Acme"),
            write(1, Some(10), Some(20), "Initech"),
            Tx::Retract {
                node: 0,
                episode: 2,
                day: 5,
            },
        ],
    );
    let (today, new) = reads(&c, &[], &[5, 15, 25]);
    assert_eq!(today, ["-", "Initech", "Acme"]);
    assert_eq!(new, ["-", "Initech", "-"]);
}
