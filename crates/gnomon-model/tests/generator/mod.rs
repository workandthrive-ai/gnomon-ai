//! The generator of cases the model's property tests share.

#![allow(dead_code)]

use gnomon_model::*;
use proptest::prelude::*;
use proptest::test_runner::Config;

// ---------------------------------------------------------------------------
// The generator: the shape of `extended_case()` in
// `crates/gnomon/tests/erase_oracle.rs`, with the model aiming the Ends of
// validity. That test also picks how each bound is stated, which the model
// does not see.

/// The Scope of each Node, by index.
const NODE_SCOPES: [usize; 3] = [0, 0, 1];

const SCOPES: usize = 2;

const fn edge(scope: usize, source: usize, target: usize) -> EdgeAt {
    EdgeAt {
        scope,
        source,
        target,
    }
}

const EDGES: [EdgeAt; 3] = [edge(0, 0, 2), edge(1, 2, 1), edge(0, 0, 1)];

/// The last day read. No generated bound is later.
pub const LAST_DAY: u32 = 32;

/// The share of generated Ends of validity aimed at a Version. The Store
/// refuses the rest.
const AIMED: f64 = 0.8;

#[derive(Debug, Clone)]
pub struct Generated {
    pub case: Case,
    /// One of every Episode, and up to three of a Node, an Edge or a Scope.
    pub erasures: Vec<Erasure>,
}

impl Generated {
    /// What is erased before the first Erasure and after each.
    pub fn steps(&self) -> Vec<Erased> {
        let mut steps = vec![Erased::default()];
        for &erasure in &self.erasures {
            steps.push(steps.last().unwrap().clone().erase(erasure));
        }
        steps
    }
}

pub fn case() -> impl Strategy<Value = Generated> {
    (
        any::<bool>(),
        proptest::collection::vec((1..4i64, 0..3i64), 1..4),
        proptest::collection::vec((1..4i64, 0..3i64), 1..4),
    )
        .prop_flat_map(|(ranked, support, billing)| {
            let episodes: Vec<Episode> = support
                .into_iter()
                .map(|t| (0, t))
                .chain(billing.into_iter().map(|t| (1, t)))
                .map(|(scope, (reference, authority))| Episode {
                    scope,
                    reference,
                    authority,
                })
                .collect();
            let n = episodes.len();
            let value = |xs: &'static [&'static str]| {
                prop_oneof![
                    2 => Just(None),
                    1 => Just(Some(None)),
                    4 => proptest::sample::select(xs).prop_map(|s| Some(Some(s))),
                ]
            };
            let in_scope = episodes.clone();
            let write = (
                0..NODE_SCOPES.len(),
                0..2usize,
                proptest::option::weighted(0.8, 1..25i64),
                proptest::option::weighted(0.8, 1..8i64),
                value(&["a", "b", "c"]),
                value(&["x", "y"]),
            )
                .prop_filter_map(
                    "a write states something",
                    move |(node, slot, start, len, name, aliases)| {
                        let values: Vec<_> = [(Property::Name, name), (Property::Aliases, aliases)]
                            .into_iter()
                            .filter_map(|(p, v)| v.map(|v| (p, v)))
                            .collect();
                        if values.is_empty() {
                            return None;
                        }
                        // An Episode of the Node's Scope.
                        let mine: Vec<usize> = (0..in_scope.len())
                            .filter(|&e| in_scope[e].scope == NODE_SCOPES[node])
                            .collect();
                        Some(Write {
                            node,
                            episode: mine[slot % mine.len()],
                            valid: ValidTime {
                                start,
                                stop: len.map(|l| start.unwrap_or(1) + l),
                            },
                            values,
                        })
                    },
                );
            // Every Episode is erased, in some order, among up to three
            // Erasures of a Node, an Edge or a Scope.
            let graph = prop_oneof![
                (0..NODE_SCOPES.len()).prop_map(Erasure::Node),
                (0..EDGES.len()).prop_map(Erasure::Edge),
                (0..SCOPES).prop_map(Erasure::Scope),
            ];
            let erasures = proptest::collection::vec(graph, 0..4).prop_flat_map(move |graph| {
                Just(
                    (0..n)
                        .map(Erasure::Episode)
                        .chain(graph)
                        .collect::<Vec<_>>(),
                )
                .prop_shuffle()
            });
            (
                Just(ranked),
                Just(episodes),
                proptest::collection::vec(proptest::collection::vec(write, 1..4), 1..6),
                erasures,
            )
        })
        .prop_map(|(ranked, episodes, sequence, erasures)| Generated {
            case: Case {
                // A Kind ranks unless it is set to latest-wins.
                rule: if ranked {
                    Rule::default()
                } else {
                    Rule::LatestWins
                },
                episodes,
                node_scopes: NODE_SCOPES.to_vec(),
                edges: EDGES.to_vec(),
                edge_places: vec![],
                sequence: sequence.into_iter().map(Tx::Writes).collect(),
            },
            erasures,
        })
}

/// A statement the extended generator puts among the transactions: an End of
/// validity, aimed or not, with the picks that choose its Node and day and
/// Episode, an Episode Retraction, a change of the Kind's rule, or a statement
/// of a bound of a Version, with the picks that choose its Version and
/// Episode, its side and the day it states, a repeat of a Version, or a
/// Retraction of one, with the picks that choose its Version and Episode.
#[derive(Debug, Clone)]
enum Statement {
    EndOfValidity {
        aimed: bool,
        pick: usize,
        episode: usize,
    },
    EpisodeRetraction(usize),
    SetRule(Rule),
    StateBound {
        pick: usize,
        episode: usize,
        side: Side,
        at: Day,
    },
    Restate {
        pick: usize,
        episode: usize,
        from: Stated,
        to: Stated,
    },
    Retract {
        pick: usize,
        episode: usize,
    },
}

/// What a repeat states of one bound of its Valid time.
#[derive(Debug, Clone, Copy)]
enum Stated {
    /// Nothing, so the bound is borrowed.
    Nothing,
    /// The bound the Version has, so the repeat's own bound is that.
    Held,
    /// A day, which the repeat states over the Version where it can.
    At(Day),
}

/// The cases of [`case`] with one to four Ends of validity, Episode
/// Retractions, rule changes, statements of a bound, repeats and Retractions
/// of a Version put among the transactions.
pub fn extended_case() -> impl Strategy<Value = Generated> {
    case()
        .prop_flat_map(|generated| {
            let n = generated.case.episodes.len();
            let len = generated.case.sequence.len();
            let statement = prop_oneof![
                3 => (1..=len, proptest::bool::weighted(AIMED), any::<(usize, usize)>())
                    .prop_map(|(i, aimed, (pick, episode))| {
                        (i, Statement::EndOfValidity { aimed, pick, episode })
                    }),
                1 => (0..=len, 0..n).prop_map(|(i, e)| (i, Statement::EpisodeRetraction(e))),
                2 => (0..=len, any::<bool>()).prop_map(|(i, ranked)| {
                    let rule = if ranked { Rule::Ranked } else { Rule::LatestWins };
                    (i, Statement::SetRule(rule))
                }),
                3 => (1..=len, any::<(usize, usize, bool)>(), 1..Day::from(LAST_DAY))
                    .prop_map(|(i, (pick, episode, from), at)| {
                        let side = if from { Side::From } else { Side::To };
                        (i, Statement::StateBound { pick, episode, side, at })
                    }),
                4 => (1..=len, any::<(usize, usize)>(), stated(), stated())
                    .prop_map(|(i, (pick, episode), from, to)| {
                        (i, Statement::Restate { pick, episode, from, to })
                    }),
                3 => (1..=len, any::<(usize, usize)>())
                    .prop_map(|(i, (pick, episode))| (i, Statement::Retract { pick, episode })),
            ];
            (Just(generated), proptest::collection::vec(statement, 1..5))
        })
        .prop_map(|(mut generated, mut statements)| {
            // In the order of their places, so that each End of validity is
            // aimed at the sequence before it, statements included.
            statements.sort_by_key(|(i, _)| *i);
            let c = &mut generated.case;
            for (k, (i, statement)) in statements.into_iter().enumerate() {
                let place = i + k;
                // An Episode of the Node's Scope, one not yet retracted where
                // `live` and there is one.
                let cite = |c: &Case, node: usize, live: bool, pick: usize| {
                    let retracted = |e: usize| c.sequence[..place].contains(&Tx::RetractEpisode(e));
                    let mine: Vec<usize> = (0..c.episodes.len())
                        .filter(|&e| c.episodes[e].scope == NODE_SCOPES[node])
                        .collect();
                    let unretracted: Vec<usize> =
                        mine.iter().copied().filter(|&e| !retracted(e)).collect();
                    let from = if live && !unretracted.is_empty() {
                        unretracted
                    } else {
                        mine
                    };
                    from[pick % from.len()]
                };
                let tx = match statement {
                    Statement::EndOfValidity {
                        aimed,
                        pick,
                        episode,
                    } => {
                        let (node, at) = aim(c, place, aimed, pick);
                        Tx::EndValidity {
                            node,
                            episode: cite(c, node, aimed, episode),
                            at,
                        }
                    }
                    Statement::EpisodeRetraction(e) => Tx::RetractEpisode(e),
                    Statement::SetRule(rule) => Tx::SetRule(rule),
                    Statement::StateBound {
                        pick,
                        episode,
                        side,
                        at,
                    } => {
                        let (node, day, at) = aim_bound(c, place, pick, side, at);
                        Tx::StateBound {
                            node,
                            episode: cite(c, node, true, episode),
                            day,
                            side,
                            at,
                        }
                    }
                    Statement::Restate {
                        pick,
                        episode,
                        from,
                        to,
                    } => {
                        let (node, day, _) = aim_bound(c, place, pick, Side::From, 0);
                        let (start, end) = held_bounds(c, place, node, day);
                        let day_of = |s: Stated, held: Option<Day>| match s {
                            Stated::Nothing => None,
                            Stated::Held => held,
                            Stated::At(d) => Some(d),
                        };
                        Tx::Restate {
                            node,
                            episode: cite(c, node, true, episode),
                            day,
                            from: day_of(from, start),
                            to: day_of(to, end),
                        }
                    }
                    Statement::Retract { pick, episode } => {
                        let (node, day, _) = aim_bound(c, place, pick, Side::From, 0);
                        Tx::Retract {
                            node,
                            episode: cite(c, node, true, episode),
                            day,
                        }
                    }
                };
                c.sequence.insert(place, tx);
            }
            generated
        })
}

/// The Node and day of an End of validity placed after the first `place`
/// transactions of the case. The Store accepts one of a Node at day `d` only
/// where one Version of it holds at `d - 1` and at `d`. When `aimed` it picks
/// such a Node and day, and otherwise one where none does, both by `pick`.
/// Where there is none of the kind wanted, it takes one of the other.
fn aim(c: &Case, place: usize, aimed: bool, pick: usize) -> (usize, Day) {
    let so_far = Case {
        sequence: c.sequence[..place].to_vec(),
        ..c.clone()
    };
    let s = stored(&so_far);
    let none = Erased::default();
    let (hit, miss): (Vec<_>, Vec<_>) = (0..NODE_SCOPES.len())
        .flat_map(|n| (1..=Day::from(LAST_DAY)).map(move |d| (n, d)))
        .partition(|&(n, d)| {
            let here = read_at(&so_far, &s, &none, place, n, d);
            !here.is_empty() && here == read_at(&so_far, &s, &none, place, n, d - 1)
        });
    let candidates = match (aimed, hit.is_empty(), miss.is_empty()) {
        (true, false, _) | (false, _, true) => hit,
        _ => miss,
    };
    candidates[pick % candidates.len()]
}

/// What a repeat states of a bound, by weight: most often nothing, the bound
/// the Version has, or a day.
fn stated() -> impl Strategy<Value = Stated> {
    prop_oneof![
        3 => Just(Stated::Nothing),
        3 => Just(Stated::Held),
        2 => (1..Day::from(LAST_DAY)).prop_map(Stated::At),
    ]
}

/// The start and the end of the Version of Node `node` that holds at `day`
/// after the first `place` transactions, `None` where unknown or open.
fn held_bounds(c: &Case, place: usize, node: usize, day: Day) -> (Option<Day>, Option<Day>) {
    let so_far = Case {
        sequence: c.sequence[..place].to_vec(),
        ..c.clone()
    };
    let s = stored(&so_far);
    let none = Erased::default();
    let read = |d: Day| read_at(&so_far, &s, &none, place, node, d);
    let here = read(day);
    (
        (1..=day).rev().find(|&d| read(d - 1) != here),
        (day + 1..=Day::from(LAST_DAY)).find(|&d| read(d) != here),
    )
}

/// The Node, day and stated day of a statement of a bound placed after the
/// first `place` transactions: a day where a Version of the Node holds, picked
/// by `pick`, or day 1 of Node 0 where none does, which the Store refuses.
/// Where `at` is the bound the Version has, it states the next day instead,
/// so the statement changes the bound: the model does not see precision, and
/// the Store takes a statement of the same instant at another precision as a
/// refinement.
fn aim_bound(c: &Case, place: usize, pick: usize, side: Side, at: Day) -> (usize, Day, Day) {
    let so_far = Case {
        sequence: c.sequence[..place].to_vec(),
        ..c.clone()
    };
    let s = stored(&so_far);
    let none = Erased::default();
    let read = |n: usize, d: Day| read_at(&so_far, &s, &none, place, n, d);
    let held: Vec<(usize, Day)> = (0..NODE_SCOPES.len())
        .flat_map(|n| (0..=Day::from(LAST_DAY)).map(move |d| (n, d)))
        .filter(|&(n, d)| !read(n, d).is_empty())
        .collect();
    let Some(&(node, day)) = held.get(pick % held.len().max(1)) else {
        return (0, 1, at);
    };
    let here = read(node, day);
    let old = match side {
        Side::From => (1..=day).rev().find(|&d| read(node, d - 1) != here),
        Side::To => (day + 1..=Day::from(LAST_DAY)).find(|&d| read(node, d) != here),
    };
    (node, day, if old == Some(at) { at + 1 } else { at })
}

// ---------------------------------------------------------------------------
// The properties.

pub fn config(cases: u32) -> Config {
    Config {
        cases,
        // The generator drops a write that states nothing, about one case in
        // two, and proptest's limit on such drops does not grow with `cases`.
        max_local_rejects: cases.saturating_mul(4).max(65_536),
        failure_persistence: None,
        ..Config::default()
    }
}
