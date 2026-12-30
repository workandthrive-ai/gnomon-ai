//! PROTOTYPE. The one-pass merge against the reference model.

#![allow(clippy::unwrap_used)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::one_pass;
use gnomon_model::*;
use proptest::prelude::*;
use proptest::test_runner::{RngAlgorithm, TestCaseError, TestRng, TestRunner};

mod generator;
use generator::*;

/// The case with each rule change left out: a Kind's rule is fixed.
fn fixed_rule(mut c: Case) -> Case {
    for tx in &mut c.sequence {
        if matches!(tx, Tx::SetRule(_)) {
            *tx = Tx::Writes(vec![]);
        }
    }
    c
}

/// The instants each Episode states anywhere in the case.
fn stated_by(c: &Case) -> Vec<BTreeSet<Day>> {
    let mut out = vec![BTreeSet::new(); c.episodes.len()];
    for tx in &c.sequence {
        match *tx {
            Tx::Writes(ref ws) => {
                for w in ws {
                    out[w.episode].extend([w.valid.start, w.valid.stop].into_iter().flatten());
                }
            }
            Tx::EndValidity { episode, at, .. } | Tx::StateBound { episode, at, .. } => {
                out[episode].insert(at);
            }
            Tx::Restate {
                episode, from, to, ..
            } => out[episode].extend([from, to].into_iter().flatten()),
            Tx::Retract { .. } | Tx::RetractEpisode(_) | Tx::SetRule(_) => {}
        }
    }
    out
}

/// Whether a read changes on a day that no Episode left states.
fn has_residue(c: &Case, step: &Step, er: &Erased) -> bool {
    let left: BTreeSet<Day> = stated_by(c)
        .into_iter()
        .enumerate()
        .filter(|&(e, _)| !er.episode_gone(c, e))
        .flat_map(|(_, days)| days)
        .collect();
    step.reads.iter().flatten().any(|days| {
        (1..days.len())
            .any(|d| days[d] != days[d - 1] && !left.contains(&Day::try_from(d).unwrap()))
    })
}

fn kind(tx: &Tx) -> &'static str {
    match tx {
        Tx::Writes(_) => "write",
        Tx::Retract { .. } => "retraction",
        Tx::EndValidity { .. } => "ending",
        Tx::RetractEpisode(_) => "episode retraction",
        Tx::SetRule(_) => "rule",
        Tx::StateBound { .. } => "bound",
        Tx::Restate { .. } => "repeat",
    }
}

fn each_case(dense: bool, cases: u32, seed: u8, mut f: impl FnMut(&Case, &[Erasure])) {
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[seed; 32]);
    let f = RefCell::new(&mut f);
    TestRunner::new_with_rng(config(cases), rng)
        .run(&either(dense), |g| {
            let c = fixed_rule(g.case);
            (f.borrow_mut())(&c, &g.erasures);
            Ok(())
        })
        .unwrap();
}

/// Histories of one Node with many statements about few values, so that
/// statements of bounds meet, outrank and release each other.
fn dense_case() -> impl Strategy<Value = Generated> {
    let day = || 1..16i64;
    let bound = move || proptest::option::weighted(0.7, day());
    let tx = move || {
        prop_oneof![
            3 => (0..5usize, bound(), 1..8i64, any::<bool>(), 0..2usize).prop_map(
                |(episode, start, len, open, v)| Tx::Writes(vec![Write {
                    node: 0,
                    episode,
                    valid: ValidTime {
                        start,
                        stop: (!open).then_some(start.unwrap_or(1) + len),
                    },
                    values: vec![(Property::Name, Some(["a", "b"][v]))],
                }])
            ),
            5 => (0..5usize, day(), any::<bool>(), day()).prop_map(|(episode, day, from, at)| {
                Tx::StateBound {
                    node: 0,
                    episode,
                    day,
                    side: if from { Side::From } else { Side::To },
                    at,
                }
            }),
            2 => (0..5usize, day(), bound(), bound()).prop_map(|(episode, day, from, to)| {
                Tx::Restate { node: 0, episode, day, from, to }
            }),
            1 => (0..5usize, day()).prop_map(|(episode, at)| Tx::EndValidity { node: 0, episode, at }),
            1 => (0..5usize, day()).prop_map(|(episode, day)| Tx::Retract { node: 0, episode, day }),
            1 => (0..5usize).prop_map(Tx::RetractEpisode),
        ]
    };
    (
        any::<bool>(),
        proptest::collection::vec((1..5i64, 0..3i64), 5),
        proptest::collection::vec(tx(), 3..10),
        Just((0..5).map(Erasure::Episode).collect::<Vec<_>>()).prop_shuffle(),
    )
        .prop_map(|(ranked, episodes, sequence, erasures)| Generated {
            case: Case {
                rule: if ranked {
                    Rule::Ranked
                } else {
                    Rule::LatestWins
                },
                episodes: episodes
                    .into_iter()
                    .map(|(reference, authority)| Episode {
                        scope: 0,
                        reference,
                        authority,
                    })
                    .collect(),
                node_scopes: vec![0],
                edges: vec![],
                edge_places: vec![],
                sequence,
            },
            erasures,
        })
}

fn either(dense: bool) -> BoxedStrategy<Generated> {
    if dense {
        dense_case().boxed()
    } else {
        extended_case().boxed()
    }
}

/// Threads a measurement uses.
const THREADS: u8 = 12;

fn cases() -> u32 {
    std::env::var("GNOMON_MODEL_CASES").map_or(5_000, |v| v.parse().unwrap())
}

/// Prints how often each design differs, and how often each breaks what an
/// Erasure should mean.
#[test]
#[ignore = "a measurement"]
fn measure_usual() {
    measure(false);
}

/// As [`measure_usual`], over [`dense_case`].
#[test]
#[ignore = "a measurement"]
fn measure_dense() {
    measure(true);
}

fn measure(dense: bool) {
    let parts: Vec<_> = (0..THREADS)
        .map(|seed| std::thread::spawn(move || counts(dense, seed)))
        .collect();
    let mut n: BTreeMap<String, u32> = BTreeMap::new();
    for part in parts {
        for (k, v) in part.join().unwrap() {
            *n.entry(k).or_default() += v;
        }
    }
    for (k, v) in n {
        println!("{v:>8}  dense={dense} {k}");
    }
}

fn counts(dense: bool, seed: u8) -> BTreeMap<String, u32> {
    let mut n: BTreeMap<String, u32> = BTreeMap::new();
    each_case(dense, cases() / u32::from(THREADS), seed, |c, erasures| {
        let mut add = |k: String| *n.entry(k).or_default() += 1;
        add("0 cases".into());
        let old = run(c, erasures, LAST_DAY);
        let new = [("new".to_owned(), one_pass::run(c, erasures, LAST_DAY))];
        for (name, new) in &new {
            if let Some(t) = (0..c.sequence.len()).find(|&t| old.accepted[t] != new.accepted[t]) {
                add(format!(
                    "1 {name}: accepts differ, first at {}",
                    kind(&c.sequence[t])
                ));
            } else if old.steps[0].reads != new.steps[0].reads {
                add(format!("2 {name}: reads differ before any Erasure"));
            } else if old.steps != new.steps {
                add(format!("3 {name}: reads differ only after an Erasure"));
            }
        }
        let mut er = Erased::default();
        let mut steps = vec![er.clone()];
        for &e in erasures {
            er = er.erase(e);
            steps.push(er.clone());
        }
        let outcomes = [("old".to_owned(), old)].into_iter().chain(new);
        for (name, outcome) in outcomes {
            if steps
                .iter()
                .zip(&outcome.steps)
                .any(|(er, step)| has_residue(c, step, er))
            {
                add(format!("4 {name}: residue"));
            }
        }
        for e in 0..c.episodes.len() {
            add("5 Episodes erased alone".into());
            let without = c.without_episode(e);
            let gone = [Erasure::Episode(e)];
            let last = |o: Outcome| o.steps[1].reads.last().cloned();
            if last(run(c, &gone, LAST_DAY)) != last(run(&without, &gone, LAST_DAY)) {
                add("6 old: erasing differs from never existing".into());
            }
            let a = last(one_pass::run(c, &gone, LAST_DAY));
            if a != last(one_pass::run(&without, &gone, LAST_DAY)) {
                add("6 new: erasing differs from never existing".into());
            }
        }
    });
    n
}

/// Prints the smallest differing case of each kind.
#[test]
#[ignore = "a search"]
fn shrink() {
    let searches: Vec<_> = [false, true]
        .into_iter()
        .flat_map(|dense| ["accepts", "before", "after"].map(|what| (dense, what)))
        .map(|(dense, what)| std::thread::spawn(move || shrunk(dense, what)))
        .collect();
    for search in searches {
        println!("{}", search.join().unwrap());
    }
}

fn shrunk(dense: bool, what: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    {
        {
            let mut r = config(cases());
            r.max_shrink_iters = 200_000;
            r.max_shrink_time = 15_000;
            let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[2; 32]);
            let result = TestRunner::new_with_rng(r, rng).run(&either(dense), |g| {
                let c = fixed_rule(g.case);
                let old = run(&c, &g.erasures, LAST_DAY);
                let new = one_pass::run(&c, &g.erasures, LAST_DAY);
                let same = match what {
                    "accepts" => old.accepted == new.accepted,
                    "before" => old.accepted != new.accepted || old.steps[0] == new.steps[0],
                    _ => {
                        old.accepted != new.accepted
                            || old.steps[0] != new.steps[0]
                            || old.steps == new.steps
                    }
                };
                prop_assert!(same);
                Ok(())
            });
            if let Err(proptest::test_runner::TestError::Fail(_, g)) = result {
                let c = fixed_rule(g.case);
                writeln!(out, "== dense={dense} {what}: {:?}", c.rule).unwrap();
                for (e, ep) in c.episodes.iter().enumerate() {
                    writeln!(
                        out,
                        "  E{e} scope {} ref {} auth {}",
                        ep.scope, ep.reference, ep.authority
                    )
                    .unwrap();
                }
                for (t, tx) in c.sequence.iter().enumerate() {
                    writeln!(out, "  {t}: {tx:?}").unwrap();
                }
                let old = run(&c, &g.erasures, LAST_DAY);
                let new = one_pass::run(&c, &g.erasures, LAST_DAY);
                writeln!(
                    out,
                    "  accepted old {:?} new {:?}",
                    old.accepted, new.accepted
                )
                .unwrap();
                'found: for (i, (a, b)) in old.steps.iter().zip(&new.steps).enumerate() {
                    for (k, (a, b)) in a.reads.iter().zip(&b.reads).enumerate() {
                        for (n, (a, b)) in a.iter().zip(b).enumerate() {
                            if a != b {
                                writeln!(
                                    out,
                                    "  erased {:?}, after {} txs, node {n}",
                                    &g.erasures[..i],
                                    k + 1
                                )
                                .unwrap();
                                writeln!(out, "    old {}", spans(a)).unwrap();
                                writeln!(out, "    new {}", spans(b)).unwrap();
                                break 'found;
                            }
                        }
                    }
                }
            } else {
                writeln!(out, "== dense={dense} {what}: none").unwrap();
            }
        }
    }
    out
}

/// A place's reads as runs of days.
fn spans(days: &[Read]) -> String {
    let mut out = String::new();
    let mut from = 0;
    for d in 1..=days.len() {
        if d == days.len() || days[d] != days[from] {
            let values: Vec<_> = days[from].iter().map(|&(_, v)| v).collect();
            out += &format!("[{from}..{d}) {values:?}  ");
            from = d;
        }
    }
    out
}

/// Prints what the dense histories reach, and sorts the differences of
/// the one pass by what the reference model holds in the history.
#[test]
#[ignore = "a measurement"]
fn classify() {
    let parts: Vec<_> = (0..THREADS)
        .map(|seed| {
            std::thread::spawn(move || {
                let mut n: BTreeMap<String, u32> = BTreeMap::new();
                let mut shown = vec![];
                each_case(
                    true,
                    cases() / u32::from(THREADS),
                    100 + seed,
                    |c, erasures| {
                        let s = stored(c);
                        let mut er = Erased::default();
                        let mut steps = vec![er.clone()];
                        for &e in erasures {
                            er = er.erase(e);
                            steps.push(er.clone());
                        }
                        let (mut empty, mut lost, mut authority) = (false, false, false);
                        for er in &steps {
                            for k in 1..=c.sequence.len() {
                                let e = groups_held_for_an_empty_valid_time(c, &s, er, k);
                                lost |= groups_held_for_a_bound(c, &s, er, k).len() > e.len();
                                empty |= !e.is_empty();
                            }
                        }
                        for b in s.bounds.iter().filter(|b| !b.borrowed) {
                            let none = Erased::default();
                            authority |= !statement_counts(c, &s, &none, c.sequence.len(), b);
                        }
                        let old = run(c, erasures, LAST_DAY);
                        let new = one_pass::run(c, erasures, LAST_DAY);
                        let class = format!("empty={empty} lost={lost}");
                        let mut add = |k: String| *n.entry(k).or_default() += 1;
                        add("0 histories".into());
                        let real = s.bounds.iter().any(|b| !b.borrowed);
                        if real {
                            add("1 a bound statement is stored".into());
                        }
                        if s.bounds.iter().any(|b| b.borrowed) {
                            add("1 a bound is borrowed".into());
                        }
                        if authority {
                            add("1 a statement is held with nothing erased".into());
                        }
                        if lost {
                            add("1 a group is held for a lost bound at some step".into());
                        }
                        if empty {
                            add("1 a group is held for an empty Valid time at some step".into());
                        }
                        if old != new {
                            let when = if old.accepted != new.accepted {
                                "accepts"
                            } else if old.steps[0] != new.steps[0] {
                                "before an Erasure"
                            } else {
                                "after an Erasure"
                            };
                            add(format!("2 differs, {when}: {class}"));
                            if !empty && shown.len() < 2 {
                                shown.push(describe(c, erasures, &old, &new));
                            }
                        }
                    },
                );
                (n, shown)
            })
        })
        .collect();
    let mut n: BTreeMap<String, u32> = BTreeMap::new();
    let mut all = vec![];
    for part in parts {
        let (m, shown) = part.join().unwrap();
        for (k, v) in m {
            *n.entry(k).or_default() += v;
        }
        all.extend(shown);
    }
    for (k, v) in n {
        println!("{v:>8}  {k}");
    }
    all.sort_by_key(String::len);
    for s in all.iter().take(5) {
        println!("{s}");
    }
}

fn describe(c: &Case, erasures: &[Erasure], old: &Outcome, new: &Outcome) -> String {
    let mut out = format!("-- {:?}\n", c.rule);
    for (e, ep) in c.episodes.iter().enumerate() {
        out += &format!("  E{e} ref {} auth {}\n", ep.reference, ep.authority);
    }
    for (t, tx) in c.sequence.iter().enumerate() {
        out += &format!(
            "  {t}: {tx:?} old {} new {}\n",
            old.accepted[t], new.accepted[t]
        );
    }
    for (i, (a, b)) in old.steps.iter().zip(&new.steps).enumerate() {
        for (k, (a, b)) in a.reads.iter().zip(&b.reads).enumerate() {
            if a != b {
                out += &format!("  erased {:?}, after {} txs\n", &erasures[..i], k + 1);
                out += &format!("    old {}\n    new {}\n", spans(&a[0]), spans(&b[0]));
                return out;
            }
        }
    }
    out
}

/// A day where a read changes is one that an Episode left states.
fn residue(g: &Generated) -> Result<(), TestCaseError> {
    let c = fixed_rule(g.case.clone());
    let plain = one_pass::run(&c, &g.erasures, LAST_DAY);
    let mut er = Erased::default();
    prop_assert!(!has_residue(&c, &plain.steps[0], &er));
    for (&e, step) in g.erasures.iter().zip(&plain.steps[1..]) {
        er = er.erase(e);
        prop_assert!(!has_residue(&c, step, &er), "residue after {er:?}");
    }
    Ok(())
}

#[test]
fn an_erasure_leaves_no_date_only_the_erased_episode_stated() {
    for dense in [false, true] {
        TestRunner::new(config(5_000))
            .run(&either(dense), |g| residue(&g))
            .unwrap();
    }
}
