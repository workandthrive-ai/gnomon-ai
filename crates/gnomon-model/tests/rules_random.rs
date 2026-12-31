//! PROTOTYPE, see `FINDINGS-RULES.md`. Random histories of two Nodes and two
//! Edges, run through the rough merge and the separate model of `rules`.

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::rules::*;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{RngAlgorithm, TestRng, TestRunner};

const EPISODES: usize = 4;
const NODES: usize = 2;
const PLACES: usize = 4;

#[derive(Debug, Clone)]
struct Pick {
    kind: u32,
    place: usize,
    episode: usize,
    aim: usize,
    from: Option<(Day, Precision)>,
    to: Option<(Day, Precision)>,
    props: u8,
    values: (bool, bool),
    flag: u8,
}

fn precision() -> impl Strategy<Value = Precision> {
    prop_oneof![
        Just(Precision::Month),
        Just(Precision::Week),
        Just(Precision::Day),
    ]
}

fn history() -> impl Strategy<Value = (Vec<Episode>, Vec<Pick>)> {
    let stated = || proptest::option::weighted(0.6, (1..28i64, precision()));
    let pick = (
        (0..20u32, 0..PLACES, 0..EPISODES, any::<usize>()),
        (stated(), stated()),
        (0..3u8, any::<(bool, bool)>(), 0..8u8),
    )
        .prop_map(
            |((kind, place, episode, aim), (from, to), (props, values, flag))| Pick {
                kind,
                place,
                episode,
                aim,
                from,
                to,
                props,
                values,
                flag,
            },
        );
    let episode = (1..28i64, 0..3i64).prop_map(|(reference, authority)| Episode {
        reference,
        authority,
    });
    (
        proptest::collection::vec(episode, EPISODES),
        proptest::collection::vec(pick, 3..11),
    )
}

fn date(d: Option<(Day, Precision)>) -> Option<Date> {
    d.map(|(day, p)| Date {
        at: At::new(day, p),
        from_reference: false,
    })
}

#[derive(Clone, Debug)]
enum Step {
    Call(Op),
    RetractEpisode(usize),
}

/// The call a pick makes after `t` transactions.
fn step(w: &World, log: &[Statement], gone: &Gone, t: usize, p: &Pick) -> Step {
    let reads = merge::read(w, log, gone, t);
    let edge = p.place >= NODES;
    let name = if p.values.0 { "a" } else { "b" };
    let title = if p.values.1 { "x" } else { "y" };
    // The days on which the place holds something, and one of them.
    let held: Vec<Day> = (1..DAYS)
        .filter(|&d| {
            reads[p.place]
                .iter()
                .any(|cells| cells[d as usize].is_some())
        })
        .collect();
    let day = held.get(p.aim % held.len().max(1)).copied();
    let value_of =
        |prop: Property, d: Day| reads[p.place][prop as usize][d as usize].map(|c| c.value);

    let props: Vec<Property> = match p.props {
        0 => vec![Property::Name],
        1 => vec![Property::Title],
        _ => vec![Property::Name, Property::Title],
    };
    let mut values: Vec<(Property, Value)> = props
        .iter()
        .map(|&q| (q, if q == Property::Name { name } else { title }))
        .collect();

    let (mut from, mut to) = (date(p.from), date(p.to));
    if let (Some(a), Some(b)) = (from, to)
        && a.at.day >= b.at.day
    {
        if b.at.day > a.at.day {
            (from, to) = (to, from);
        } else {
            to = None;
        }
    }
    // An undated change starts at the Reference time.
    if p.flag == 0 && from.is_none() {
        let at = At::new(w.episodes[p.episode].reference, Precision::Day);
        if to.is_none_or(|b| at.day < b.at.day) {
            from = Some(Date {
                at,
                from_reference: true,
            });
        }
    }
    let at = from.or(to).unwrap_or(Date {
        at: At::new(9, Precision::Day),
        from_reference: false,
    });
    let with_holds = |mut ps: Vec<Property>| {
        if edge && p.flag < 4 {
            ps = vec![Property::Holds];
        }
        ps
    };
    let (place, episode) = (p.place, p.episode);

    match (p.kind, day) {
        (0..=7, _) => {
            // Half of these restate what is held, so that repeats are common.
            if let Some(d) = day
                && p.kind < 4
            {
                for v in &mut values {
                    if let Some(held) = value_of(v.0, d) {
                        v.1 = held;
                    }
                }
            }
            Step::Call(Op::Contribute {
                place,
                episode,
                values,
                from,
                to,
            })
        }
        (8..=10, Some(day)) => Step::Call(Op::Correct {
            place,
            episode,
            day,
            values,
            from,
            to,
        }),
        (11, Some(day)) => Step::Call(Op::Retract {
            place,
            episode,
            day,
            properties: with_holds(props),
        }),
        (12..=13, Some(day)) => Step::Call(Op::MoveDate {
            place,
            episode,
            day,
            property: with_holds(props)[0],
            side: if p.values.0 { Side::From } else { Side::To },
            at,
        }),
        (14..=15, Some(day)) => Step::Call(Op::End {
            place,
            episode,
            properties: with_holds(props),
            at: Date {
                at: if p.flag % 2 == 0 {
                    At::new(day + 1, Precision::Day)
                } else {
                    at.at
                },
                from_reference: p.flag == 1,
            },
        }),
        (16..=17, _) => {
            let older = NODES + p.place % 2;
            Step::Call(Op::Replace {
                older,
                newer: NODES + (p.place + 1) % 2,
                episode,
            })
        }
        (18, Some(_)) => Step::RetractEpisode(episode),
        _ => Step::Call(Op::Contribute {
            place,
            episode,
            values,
            from,
            to,
        }),
    }
}

fn kind(s: &Step) -> &'static str {
    match s {
        Step::Call(Op::Contribute { .. }) => "Contribute",
        Step::Call(Op::Correct { .. }) => "Correct",
        Step::Call(Op::Retract { .. }) => "Retract",
        Step::Call(Op::MoveDate { .. }) => "MoveDate",
        Step::Call(Op::End { .. }) => "End",
        Step::Call(Op::Replace { .. }) => "Replace",
        Step::RetractEpisode(_) => "Retract Episode",
    }
}

/// A log without the statements `drop` picks, and without their names (#709).
fn without(log: &[Statement], drop: impl Fn(usize, &Statement) -> bool) -> Vec<Statement> {
    let mut new_index = vec![None; log.len()];
    let mut n = 0;
    for (i, s) in log.iter().enumerate() {
        if !drop(i, s) {
            new_index[i] = Some(n);
            n += 1;
        }
    }
    log.iter()
        .enumerate()
        .filter(|(i, _)| new_index[*i].is_some())
        .map(|(_, s)| {
            let mut s = s.clone();
            match &mut s.body {
                Body::Correction { replaces, .. } => {
                    *replaces = replaces.iter().filter_map(|&t| new_index[t]).collect();
                }
                Body::Retraction { targets } => {
                    *targets = targets.iter().filter_map(|&t| new_index[t]).collect();
                }
                Body::Bound { targets, .. } => {
                    *targets = targets
                        .iter()
                        .filter_map(|&(t, side)| Some((new_index[t]?, side)))
                        .collect();
                }
                _ => {}
            }
            s
        })
        .collect()
}

/// A place with no Contribution or Correction left goes, with what is about it
/// and the Replacements that name it (#709).
fn remove_empty_places(log: &[Statement]) -> Vec<Statement> {
    let kept: BTreeSet<usize> = log
        .iter()
        .filter(|s| matches!(s.body, Body::Contribution { .. } | Body::Correction { .. }))
        .map(|s| s.place)
        .collect();
    without(log, |_, s| {
        !kept.contains(&s.place)
            || matches!(s.body, Body::Replacement { newer } if !kept.contains(&newer))
    })
}

/// Only what one property of one place should need (#738): its statements and
/// `Holds`, what names them, and for a Replacement the newer Edge's `Holds`.
fn only(log: &[Statement], place: usize, property: Property, named: bool) -> Vec<Statement> {
    let newer: BTreeSet<usize> = log
        .iter()
        .filter_map(|s| match s.body {
            Body::Replacement { newer } if s.place == place => Some(newer),
            _ => None,
        })
        .collect();
    let claim = |s: &Statement| {
        let p = match s.body {
            Body::Contribution { property, .. }
            | Body::Correction { property, .. }
            | Body::End { property, .. } => property,
            _ => return false,
        };
        (s.place == place && (p == property || p == Property::Holds))
            || (newer.contains(&s.place) && p == Property::Holds)
    };
    let mut keep: Vec<bool> = log.iter().map(&claim).collect();
    if named {
        for i in (0..log.len()).rev() {
            if let Body::Correction { replaces, .. } = &log[i].body
                && keep[i]
            {
                for &x in replaces {
                    keep[x] = true;
                }
            }
        }
    }
    without(log, |i, s| match &s.body {
        Body::Retraction { targets } => !targets.iter().any(|&t| keep[t]),
        Body::Bound { targets, .. } => !targets.iter().any(|&(t, _)| keep[t]),
        Body::Replacement { .. } => s.place != place,
        _ => !keep[i],
    })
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

    fn fail(&mut self, name: &str, text: impl FnOnce() -> String) {
        self.add(name);
        let text = text();
        let best = self
            .smallest
            .entry(name.into())
            .or_insert_with(|| text.clone());
        if text.len() < best.len() {
            *best = text;
        }
    }
}

type Reads = Vec<[Vec<Option<Cell>>; 3]>;

/// The reads with the precision of every date dropped.
fn days_only(r: &Reads) -> Reads {
    let mut r = r.clone();
    for cell in r.iter_mut().flatten().flatten().flatten() {
        for at in [&mut cell.from, &mut cell.to].into_iter().flatten() {
            at.precision = Precision::Day;
        }
    }
    r
}

fn first_difference(a: &Reads, b: &Reads) -> String {
    for place in 0..a.len() {
        for p in Property::ALL {
            for d in 0..DAYS as usize {
                let (x, y) = (a[place][p as usize][d], b[place][p as usize][d]);
                if x != y {
                    return format!("place {place} {p:?} day {d}: {x:?} against {y:?}");
                }
            }
        }
    }
    "none".into()
}

/// Runs the steps from nothing. Returns the log and what is gone.
fn replay(w: &World, steps: &[Step]) -> (Vec<Statement>, Gone) {
    let (mut log, mut gone) = (vec![], Gone::default());
    for (t, s) in steps.iter().enumerate() {
        match s {
            Step::Call(op) => {
                if let Some(new) = merge::store(w, &log, &gone, t, op) {
                    log.extend(new);
                }
            }
            Step::RetractEpisode(e) => gone.retracted.push((*e, t)),
        }
    }
    (log, gone)
}

fn show(w: &World, steps: &[Step]) -> String {
    let (log, _) = replay(w, steps);
    let mut out = format!("episodes {:?}\n", w.episodes);
    for (t, s) in steps.iter().enumerate() {
        out += &format!("  t{t} {s:?}\n");
    }
    out += "statements\n";
    for (i, s) in log.iter().enumerate() {
        out += &format!(
            "  #{i} place {} ep {} t{} {:?}\n",
            s.place, s.episode, s.tx, s.body
        );
    }
    out
}

fn check(w: &World, picks: &[Pick], seen: &mut Seen) {
    let mut steps: Vec<Step> = vec![];
    let (mut log, mut gone) = (vec![], Gone::default());
    for (t, pick) in picks.iter().enumerate() {
        let s = step(w, &log, &gone, t, pick);
        steps.push(s.clone());
        match &s {
            Step::Call(op) => {
                let a = merge::store(w, &log, &gone, t, op);
                let b = model::store(w, &log, &gone, t, op);
                if a != b {
                    seen.fail(&format!("store differs: {}", kind(&s)), || {
                        format!("{}merge {a:?}\nmodel {b:?}", show(w, &steps))
                    });
                }
                if let Some(new) = a {
                    seen.add(&format!("accepted {}", kind(&s)));
                    log.extend(new);
                } else {
                    seen.add(&format!("refused {}", kind(&s)));
                }
            }
            Step::RetractEpisode(e) => gone.retracted.push((*e, t)),
        }
    }
    let len = picks.len();
    seen.add("histories");

    let reads: Vec<Reads> = (0..=len).map(|k| merge::read(w, &log, &gone, k)).collect();
    for k in 0..=len {
        let other = model::read(w, &log, &gone, k);
        if reads[k] != other {
            if days_only(&reads[k]) != days_only(&other) {
                seen.add("read differs beyond precision");
            }
            seen.fail("read differs: merge against model", || {
                format!(
                    "{}k={k}: {}",
                    show(w, &steps),
                    first_difference(&reads[k], &other)
                )
            });
            break;
        }
    }

    // One property of one place reads the same from its own statements (#738).
    let last = &reads[len];
    for place in 0..PLACES {
        for p in [Property::Name, Property::Title] {
            let wider = merge::read(w, &only(&log, place, p, true), &gone, len);
            if wider[place][p as usize] != last[place][p as usize] {
                seen.fail(
                    "one property needs more, even with what its Corrections name",
                    || format!("place {place} {p:?}\n{}", show(w, &steps)),
                );
            }
            let part = merge::read(w, &only(&log, place, p, false), &gone, len);
            if part[place][p as usize] != last[place][p as usize] {
                let mut full = part.clone();
                full[place][p as usize] = last[place][p as usize].clone();
                seen.fail("one property needs more than itself", || {
                    format!("{}{}", show(w, &steps), first_difference(&full, &part))
                });
            }
        }
    }

    for e in 0..EPISODES {
        let kept = without(&log, |_, s| s.episode == e);
        if merge::read(w, &kept, &gone, len)
            != merge::read(w, &remove_empty_places(&kept), &gone, len)
        {
            seen.add("removing emptied places changes a read by itself");
        }
        // Deleting an Episode's statements, and their names, reads as keeping
        // them unstanding.
        let logical = Gone {
            erased: vec![e],
            ..gone.clone()
        };
        let deleted = without(&log, |_, s| s.episode == e);
        for k in 0..=len {
            let a = merge::read(w, &log, &logical, k);
            let b = merge::read(w, &deleted, &gone, k);
            if a != b {
                seen.fail("deleting differs from not standing", || {
                    format!(
                        "erase {e} k={k}\n{}{}",
                        show(w, &steps),
                        first_difference(&a, &b)
                    )
                });
                break;
            }
        }

        // Retract Episode reads as Erase Episode, at every later call too.
        for r in 0..=len {
            let (mut a, mut b) = (vec![], vec![]);
            let (mut ga, mut gb) = (Gone::default(), Gone::default());
            let mut pb = vec![];
            let mut t = 0;
            let mut erased = false;
            let mut removed_differs = false;
            for (i, s) in steps.iter().map(Some).chain([None]).enumerate() {
                if i == r {
                    ga.retracted.push((e, t));
                    b = without(&b, |_, s: &Statement| s.episode == e);
                    pb = remove_empty_places(&without(&pb, |_, s: &Statement| s.episode == e));
                    gb.erased.push(e);
                    erased = true;
                    t += 1;
                }
                let Some(s) = s else { break };
                match s {
                    Step::RetractEpisode(x) => {
                        if !(erased && *x == e) {
                            ga.retracted.push((*x, t));
                            gb.retracted.push((*x, t));
                        }
                    }
                    Step::Call(op) => {
                        let new_a = merge::store(w, &a, &ga, t, op);
                        let new_b = merge::store(w, &b, &gb, t, op);
                        if new_a.is_some() != new_b.is_some() {
                            seen.fail(
                                &format!("retract is not erase, accepted: {}", kind(s)),
                                || format!("episode {e} at {r}\n{}t{t}", show(w, &steps)),
                            );
                        }
                        a.extend(new_a.into_iter().flatten());
                        b.extend(new_b.into_iter().flatten());
                        // The same, with emptied places removed too.
                        let new_p = merge::store(w, &pb, &gb, t, op);
                        pb.extend(new_p.into_iter().flatten());
                    }
                }
                t += 1;
                if erased {
                    let x = merge::read(w, &a, &ga, t);
                    let y = merge::read(w, &b, &gb, t);
                    if x != y {
                        seen.fail("retract is not erase, read", || {
                            format!(
                                "episode {e} at {r} t={t}\n{}{}",
                                show(w, &steps),
                                first_difference(&x, &y)
                            )
                        });
                        break;
                    }
                    if !removed_differs && merge::read(w, &pb, &gb, t) != x {
                        removed_differs = true;
                        seen.fail("retract is not erase once emptied places go", || {
                            format!("episode {e} at {r} t={t}\n{}", show(w, &steps))
                        });
                    }
                }
            }
        }
    }
}

#[test]
fn random_histories() {
    const THREADS: u32 = 16;
    let cases: u32 = std::env::var("GNOMON_MODEL_CASES").map_or(1_600, |v| v.parse().unwrap());
    let parts: Vec<_> = (0..THREADS)
        .map(|n| {
            std::thread::spawn(move || {
                let mut seen = Seen::default();
                let mut seed = [0u8; 32];
                seed[0] = n as u8;
                let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &seed);
                let mut runner = TestRunner::new_with_rng(Default::default(), rng);
                let strategy = history();
                for _ in 0..cases / THREADS {
                    let (episodes, picks) = strategy.new_tree(&mut runner).unwrap().current();
                    let w = World {
                        episodes,
                        nodes: NODES,
                        places: PLACES,
                    };
                    check(&w, &picks, &mut seen);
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
    for (name, n) in &total.counts {
        println!("{n:>9}  {name}");
    }
    for (name, text) in &total.smallest {
        println!("\n=== {name}\n{text}");
    }
}
