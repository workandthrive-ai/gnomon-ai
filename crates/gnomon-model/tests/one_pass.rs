//! PROTOTYPE. The one-pass merge against the reference model.

#![allow(clippy::unwrap_used)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::one_pass::{self, Taking};
use gnomon_model::*;
use proptest::prelude::*;
use proptest::test_runner::{RngAlgorithm, TestCaseError, TestRng, TestRunner};

mod generator;
use generator::*;

const BOTH: [Taking; 2] = [Taking::Rows, Taking::Instant];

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
        let new = BOTH.map(|t| (format!("{t:?}"), one_pass::run(c, t, erasures, LAST_DAY)));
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
            for t in BOTH {
                let a = last(one_pass::run(c, t, &gone, LAST_DAY));
                if a != last(one_pass::run(&without, t, &gone, LAST_DAY)) {
                    add(format!("6 {t:?}: erasing differs from never existing"));
                }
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
        .flat_map(|dense| BOTH.map(|t| (dense, t)))
        .flat_map(|(dense, t)| ["accepts", "before", "after"].map(|what| (dense, t, what)))
        .map(|(dense, t, what)| std::thread::spawn(move || shrunk(dense, t, what)))
        .collect();
    for search in searches {
        println!("{}", search.join().unwrap());
    }
}

fn shrunk(dense: bool, taking: Taking, what: &str) -> String {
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
                let new = one_pass::run(&c, taking, &g.erasures, LAST_DAY);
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
                writeln!(out, "== dense={dense} {taking:?} {what}: {:?}", c.rule).unwrap();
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
                let new = one_pass::run(&c, taking, &g.erasures, LAST_DAY);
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
                writeln!(out, "== dense={dense} {taking:?} {what}: none").unwrap();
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
/// [`Taking::Instant`] by what the reference model holds in the history.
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
                        let new = one_pass::run(c, Taking::Instant, erasures, LAST_DAY);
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

/// An Episode Retraction reads as an Erasure of the Episode, from then on, and
/// a day where a read changes is one that an Episode left states.
fn retraction_and_residue(g: &Generated) -> Result<(), TestCaseError> {
    let c = fixed_rule(g.case.clone());
    let len = c.sequence.len();
    let plain = one_pass::run(&c, Taking::Instant, &g.erasures, LAST_DAY);
    let mut er = Erased::default();
    prop_assert!(!has_residue(&c, &plain.steps[0], &er));
    for (&e, step) in g.erasures.iter().zip(&plain.steps[1..]) {
        er = er.erase(e);
        prop_assert!(!has_residue(&c, step, &er), "residue after {er:?}");
    }
    for (t, tx) in c.sequence.iter().enumerate() {
        let Tx::RetractEpisode(e) = *tx else { continue };
        let erased = one_pass::run(&c, Taking::Instant, &[Erasure::Episode(e)], LAST_DAY);
        for k in t..len {
            prop_assert_eq!(&erased.steps[0].reads[k], &erased.steps[1].reads[k]);
        }
    }
    Ok(())
}

#[test]
fn retract_episode_reads_as_erasure_and_erasure_leaves_no_date() {
    for dense in [false, true] {
        TestRunner::new(config(5_000))
            .run(&either(dense), |g| retraction_and_residue(&g))
            .unwrap();
    }
}

// ---------------------------------------------------------------------------
// Two Edges. The reference model has none that take a bound from each other,
// so these state what `crates/gnomon/tests/borrowed_bound.rs` and
// `add_episode_contradiction.rs` pin for the Store.

/// Two Edges, places 2 and 3, that Episode 0 wrote. It states 1 to 2 for each,
/// so nothing it states is in the days read below, and `holds` over all time
/// is ended by the Store's own patch, which here is a null of Episode 0.
mod two_edges {
    use super::*;
    use gnomon_model::one_pass::{Log, Op, log};

    const A: usize = 2;
    const B: usize = 3;
    const NAME: (Property, Value) = (Property::Name, Some("works at"));

    fn world() -> Case {
        let edge = EdgeAt {
            scope: 0,
            source: 0,
            target: 1,
        };
        Case {
            rule: Rule::Ranked,
            episodes: (0..6)
                .map(|reference| Episode {
                    scope: 0,
                    reference,
                    authority: 0,
                })
                .collect(),
            node_scopes: vec![0, 0],
            edges: vec![edge, edge],
            edge_places: vec![0, 1],
            sequence: vec![],
        }
    }

    fn write(node: usize, episode: usize, start: Option<Day>, stop: Option<Day>) -> Write {
        Write {
            node,
            episode,
            valid: ValidTime { start, stop },
            values: vec![NAME],
        }
    }

    /// Episode 0 says that neither Edge holds, then the operations.
    fn stored(ops: Vec<Op>) -> (Case, Log) {
        let c = world();
        let none = [A, B]
            .map(|node| Write {
                node,
                episode: 0,
                valid: ValidTime {
                    start: None,
                    stop: None,
                },
                values: vec![(Property::Name, None), (Property::Holds, None)],
            })
            .to_vec();
        let mut all = vec![Op::Tx(Tx::Writes(none))];
        all.extend(ops);
        let (accepted, log) = log(&c, Taking::Instant, &all);
        assert!(accepted.iter().all(|&ok| ok), "{accepted:?}");
        (c, log)
    }

    /// Checks the days a place holds a value after every set of the Episodes
    /// 1 to 3 is erased. `expected` is told which of them stand.
    fn in_every_order(
        ops: Vec<Op>,
        place: usize,
        days: &[Day],
        expected: impl Fn([bool; 3], Day) -> bool,
    ) {
        let (c, log) = stored(ops);
        for gone in 0..8usize {
            let stands = [0, 1, 2].map(|i| gone & (1 << i) == 0);
            let er = Erased {
                episodes: (0..3).filter(|&i| !stands[i]).map(|i| i + 1).collect(),
                ..Erased::default()
            };
            let len = 20;
            let step = log.read(&c, &er, len, 40);
            let held: Vec<Day> = days
                .iter()
                .copied()
                .filter(|&d| !step.reads[len - 1][place][usize::try_from(d).unwrap()].is_empty())
                .collect();
            let want: Vec<Day> = days
                .iter()
                .copied()
                .filter(|&d| expected(stands, d))
                .collect();
            assert_eq!(held, want, "standing {stands:?}");
        }
    }

    /// Edge A from 24, as Episode 1 states, and the older Edge B from 16, as
    /// Episode 2 states, which ends where A starts.
    fn an_older_edge() -> Vec<Op> {
        vec![
            Op::Tx(Tx::Writes(vec![write(A, 1, Some(24), None)])),
            Op::WriteUntil {
                write: write(B, 2, Some(16), None),
                other: A,
                day: 25,
            },
        ]
    }

    #[test]
    fn an_older_edge_ends_at_the_start_of_another_while_an_episode_states_it() {
        in_every_order(an_older_edge(), B, &[12, 20, 26], |[e1, e2, _], d| {
            e2 && d >= 16 && (d < 24 || !e1)
        });
    }

    #[test]
    fn a_repeat_of_the_older_edge_holds_in_every_order() {
        let mut ops = an_older_edge();
        ops.push(Op::Tx(Tx::Restate {
            node: B,
            episode: 3,
            day: 20,
            from: None,
            to: None,
        }));
        in_every_order(ops, B, &[12, 20, 26], |[e1, e2, e3], d| {
            (d < 24 || !e1) && (e2 && d >= 16 || e3 && (d >= 16 || !e2))
        });
    }

    /// The Store differs here: Episode 3 states A's start again and does not
    /// supply B's end, so erasing Episode 1 leaves B open. Here it still ends.
    #[test]
    fn a_later_episode_that_states_the_start_keeps_the_older_edges_end() {
        let mut ops = an_older_edge();
        ops.push(Op::Tx(Tx::Writes(vec![write(A, 3, Some(24), None)])));
        in_every_order(ops, B, &[12, 20, 26], |[e1, e2, e3], d| {
            e2 && d >= 16 && (d < 24 || !(e1 || e3))
        });
    }

    /// `a_repeated_older_edge_keeps_the_end_it_took_from_an_episode_that_is_gone`
    /// pins a gap in the Store: B, open, is repeated by Episode 3 as the older
    /// of two, and its end stays once Episode 1 is gone. Here it goes with it.
    #[test]
    fn a_repeated_older_edge_loses_the_end_with_the_episode_that_stated_it() {
        let ops = vec![
            Op::Tx(Tx::Writes(vec![write(A, 1, Some(24), None)])),
            Op::Tx(Tx::Writes(vec![write(B, 2, Some(16), None)])),
            Op::Tx(Tx::Restate {
                node: B,
                episode: 3,
                day: 20,
                from: None,
                to: None,
            }),
            Op::EndAtStart {
                node: B,
                episode: 3,
                day: 20,
                other: A,
                other_day: 25,
            },
        ];
        in_every_order(ops, B, &[12, 20, 26], |[e1, e2, e3], d| {
            let ended = e1 && e3 && d >= 24;
            !ended && (e2 && d >= 16 || e3 && (d >= 16 || !e2))
        });
    }

    /// ADR-0058 leaves this open: the older Edge's Episode stated a later end
    /// than the one it took, and the Store loses it.
    #[test]
    fn an_older_edge_falls_back_to_the_later_end_its_episode_stated() {
        let ops = vec![
            Op::Tx(Tx::Writes(vec![write(A, 1, Some(24), None)])),
            Op::WriteUntil {
                write: write(B, 2, Some(16), Some(30)),
                other: A,
                day: 25,
            },
        ];
        in_every_order(ops, B, &[12, 20, 26, 32], |[e1, e2, _], d| {
            e2 && d >= 16 && d < if e1 { 24 } else { 30 }
        });
    }
}
