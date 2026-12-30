//! PROTOTYPE. `said` against the reference model (today's rules), on that
//! model's own generator. Ranked merge only, since latest-wins goes. Nodes.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use gnomon_model::one_pass::Op;
use gnomon_model::said::Log;
use gnomon_model::*;
use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::{RngAlgorithm, TestRng, TestRunner};

mod generator;
use generator::{LAST_DAY, extended_case};

/// Reads of every Node at every day after `k` transactions.
type Reads = Vec<Vec<Read>>;

fn said(c: &Case, (aimed, later, marked): (bool, bool, bool)) -> (Vec<bool>, Log) {
    let mut log = Log::new();
    log.marked = marked;
    log.whole_correction = marked;
    log.seen_where_aimed = aimed;
    log.from_later_too = later;
    let accepted = c
        .sequence
        .iter()
        .enumerate()
        .map(|(t, tx)| match tx {
            // An empty transaction, which keeps Recorded times aligned.
            Tx::Writes(w) if w.is_empty() => true,
            tx => log.store(c, t, &Op::from(tx)),
        })
        .collect();
    (accepted, log)
}

fn read(c: &Case, log: &Log, er: &Erased, k: usize) -> Reads {
    let belief = log.belief(c, er, k);
    (0..c.places())
        .map(|n| {
            (0..=Day::from(LAST_DAY))
                .map(|d| {
                    if er.node_gone(c, n) {
                        return vec![];
                    }
                    Property::ALL
                        .into_iter()
                        .zip(belief.values(c, n, d))
                        .filter_map(|(p, v)| v.map(|v| (p, v)))
                        .collect()
                })
                .collect()
        })
        .collect()
}

/// The parent model's case with Ranked merge only, and Reference times spread
/// over the days, so that a repeat can fall inside what it repeats.
fn prepare(mut c: Case) -> Case {
    c.rule = Rule::Ranked;
    for tx in &mut c.sequence {
        if matches!(tx, Tx::SetRule(_)) {
            *tx = Tx::Writes(vec![]);
        }
    }
    // The Store refuses a repeat that states an empty Valid time.
    for tx in &mut c.sequence {
        if matches!(tx, Tx::Restate { from: Some(a), to: Some(b), .. } if *a >= *b) {
            *tx = Tx::Writes(vec![]);
        }
    }
    for e in &mut c.episodes {
        e.reference = e.reference * 8 - 4;
    }
    c
}

fn kind(tx: &Tx) -> &'static str {
    match tx {
        Tx::Writes(_) => "write",
        Tx::Retract { .. } => "retraction",
        Tx::EndValidity { .. } => "end of validity",
        Tx::RetractEpisode(_) => "episode retraction",
        Tx::SetRule(_) => "rule",
        Tx::StateBound { .. } => "bound statement",
        Tx::Restate { .. } => "repeat",
    }
}

fn kinds(c: &Case) -> String {
    let mut k: Vec<&str> = c
        .sequence
        .iter()
        .filter(|tx| !matches!(tx, Tx::Writes(w) if w.is_empty()))
        .map(kind)
        .filter(|&k| k != "write")
        .collect();
    k.sort_unstable();
    k.dedup();
    k.join(" + ")
}

#[derive(Default)]
struct Seen {
    counts: BTreeMap<String, u32>,
    smallest: BTreeMap<String, String>,
}

impl Seen {
    fn add(&mut self, name: &str) {
        *self.counts.entry(name.into()).or_default() += 1;
    }
    fn example(&mut self, name: &str, text: String) {
        self.add(name);
        let best = self
            .smallest
            .entry(name.into())
            .or_insert_with(|| text.clone());
        if text.len() < best.len() {
            *best = text;
        }
    }
}

fn check(c: &Case, aimed: (bool, bool, bool), seen: &mut Seen) {
    let len = c.sequence.len();
    let parent = run(c, &[], LAST_DAY);
    let (accepted, log) = said(c, aimed);
    seen.add("histories");
    let none = Erased::default();
    let first = (1..=len).find(|&k| read(c, &log, &none, k) != parent.steps[0].reads[k - 1]);
    if accepted != parent.accepted {
        seen.add("histories where a write is accepted differently");
    }
    if let Some(k) = first {
        seen.add("histories that read differently from today");
        let ours = read(c, &log, &none, k);
        let theirs = &parent.steps[0].reads[k - 1];
        let (n, d) = (0..c.places())
            .flat_map(|n| (0..=LAST_DAY as usize).map(move |d| (n, d)))
            .find(|&(n, d)| ours[n][d] != theirs[n][d])
            .unwrap();
        seen.example(
            &format!("first differs after a {}", kind(&c.sequence[k - 1])),
            format!(
                "episodes {:?}\n  {:?}\n  after {k}, node {n} day {d}: today {:?}, new {:?}",
                c.episodes
                    .iter()
                    .map(|e| (e.reference, e.authority))
                    .collect::<Vec<_>>(),
                &c.sequence[..k],
                theirs[n][d],
                ours[n][d]
            ),
        );
    }

    for e in 0..c.episodes.len() {
        let gone = none.erase_episode(e);
        let without = prepare_without(c, e);
        let today = run(c, &[Erasure::Episode(e)], LAST_DAY);
        let never = run(&without, &[], LAST_DAY);
        seen.add("Episodes erased");
        if today.steps[1].reads[len - 1] != never.steps[0].reads[len - 1] {
            seen.add("today: erased differs from never existed");
        }
        let (never_accepted, never) = said(&without, aimed);
        let after = read(c, &log, &gone, len);
        // A write that the history without the Episode would have refused.
        let refused = (0..len).any(|t| accepted[t] && !never_accepted[t]);
        if after != read(&without, &never, &none, len) {
            if refused {
                seen.add("new: erased differs from never existed");
            } else {
                seen.example(
                    "new: erased differs from never existed",
                    format!("erase {e} of {:?}: {:?}", c.episodes.len(), c.sequence),
                );
            }
        }
        if first.is_none() && after != today.steps[1].reads[len - 1] {
            seen.add("same as today until an Erasure, then differs");
        }
    }
    if !kinds(c).contains("repeat") && first.is_some() {
        seen.add("differs from today with no repeat in the history");
    }
}

/// The case as if Episode `e` never existed.
fn prepare_without(c: &Case, e: usize) -> Case {
    c.without_episode(e)
}

#[test]
fn against_the_reference_model() {
    const THREADS: u32 = 16;
    let cases: u32 = std::env::var("GNOMON_MODEL_CASES").map_or(8_000, |v| v.parse().unwrap());
    for aimed in [
        (false, false, true),
        (false, false, false),
        (true, false, true),
        (true, false, false),
    ] {
        let parts: Vec<_> = (0..THREADS)
            .map(|n| {
                std::thread::spawn(move || {
                    let mut seen = Seen::default();
                    let mut seed = [7u8; 32];
                    seed[0] = n as u8;
                    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &seed);
                    let mut runner = TestRunner::new_with_rng(Default::default(), rng);
                    let strategy = extended_case();
                    let mut done = 0;
                    while done < cases / THREADS {
                        let Ok(tree) = strategy.new_tree(&mut runner) else {
                            continue;
                        };
                        check(&prepare(tree.current().case), aimed, &mut seen);
                        done += 1;
                    }
                    seen
                })
            })
            .collect();
        let mut total = Seen::default();
        for part in parts {
            let seen = part.join().unwrap();
            for (name, n) in seen.counts {
                *total.counts.entry(name).or_default() += n;
            }
            for (name, text) in seen.smallest {
                let best = total.smallest.entry(name).or_insert_with(|| text.clone());
                if text.len() < best.len() {
                    *best = text;
                }
            }
        }
        println!(
            "\n=== {}; a repeat stands at {} ===",
            if aimed.2 { "#703" } else { "#706" },
            if aimed.0 {
                "the day it is aimed at"
            } else {
                "its Reference time"
            },
        );
        for (name, n) in &total.counts {
            println!("{n:>9}  {name}");
        }
        for (name, text) in &total.smallest {
            println!("\n{name}:\n  {text}");
        }
    }
}
