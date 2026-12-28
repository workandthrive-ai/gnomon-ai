//! The model through its public interface, on cases small enough to work out
//! by hand from ADR-0007.

use gnomon_model::Property::{Aliases, Name};
use gnomon_model::*;

type Values = &'static [(Property, Value)];

fn episode(scope: usize, reference: i64, authority: i64) -> Episode {
    Episode {
        scope,
        reference,
        authority,
    }
}

fn write(node: usize, episode: usize, from: Option<Day>, to: Option<Day>, values: Values) -> Write {
    Write {
        node,
        episode,
        valid: ValidTime {
            start: from,
            stop: to,
        },
        values: values.to_vec(),
    }
}

/// A case of one Scope and two Nodes, on latest-wins.
fn case(episodes: Vec<Episode>, sequence: Vec<Tx>) -> Case {
    Case {
        rule: Rule::LatestWins,
        episodes,
        node_scopes: vec![0, 0],
        edges: vec![],
        edge_places: vec![],
        sequence,
    }
}

/// The read of Node 0 after `k` transactions at day `d`, nothing erased.
fn read(c: &Case, k: usize, d: Day) -> Read {
    read_at(c, &stored(c), &Erased::default(), k, 0, d)
}

#[test]
fn a_write_is_read_over_its_half_open_valid_time_from_its_recorded_time_on() {
    let c = case(
        vec![episode(0, 1, 0)],
        vec![Tx::Writes(vec![write(
            0,
            0,
            Some(2),
            Some(5),
            &[(Name, Some("a"))],
        )])],
    );
    assert_eq!(elaborate(&c).0, [true]);
    assert_eq!(read(&c, 1, 1), []);
    assert_eq!(read(&c, 1, 2), [(Name, "a")]);
    assert_eq!(read(&c, 1, 4), [(Name, "a")]);
    assert_eq!(read(&c, 1, 5), []);
    assert_eq!(read(&c, 0, 2), []);
}

#[test]
fn an_unknown_start_reads_as_open_and_no_end_is_the_open_end() {
    let c = case(
        vec![episode(0, 1, 0)],
        vec![Tx::Writes(vec![write(
            0,
            0,
            None,
            None,
            &[(Name, Some("a"))],
        )])],
    );
    assert_eq!(read(&c, 1, -1_000), [(Name, "a")]);
    assert_eq!(read(&c, 1, 1_000), [(Name, "a")]);
}

/// Writes of one property over every day, one per transaction, by Episode.
fn states(statements: &[(usize, &'static str)]) -> Vec<Tx> {
    statements
        .iter()
        .map(|&(e, v)| {
            Tx::Writes(vec![Write {
                values: vec![(Name, Some(v))],
                ..write(0, e, None, None, &[])
            }])
        })
        .collect()
}

#[test]
fn the_later_reference_time_wins_whichever_was_recorded_first() {
    let episodes = vec![episode(0, 1, 0), episode(0, 2, 0)];
    let c = case(episodes.clone(), states(&[(1, "later"), (0, "earlier")]));
    assert_eq!(read(&c, 2, 0), [(Name, "later")]);
    let c = case(episodes, states(&[(0, "earlier"), (1, "later")]));
    assert_eq!(read(&c, 2, 0), [(Name, "later")]);
}

#[test]
fn at_one_reference_time_the_later_recorded_time_wins() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 1, 0)],
        states(&[(0, "first"), (1, "second")]),
    );
    assert_eq!(read(&c, 2, 0), [(Name, "second")]);
}

#[test]
fn within_one_transaction_the_later_write_wins() {
    let c = case(
        vec![episode(0, 1, 0)],
        vec![Tx::Writes(vec![
            write(0, 0, None, None, &[(Name, Some("first"))]),
            write(0, 0, None, None, &[(Name, Some("second"))]),
        ])],
    );
    assert_eq!(read(&c, 1, 0), [(Name, "second")]);
}

/// Only one write can state a property twice, and its two Contributions have
/// one merge key. The model takes the first, as its callers rely on a read
/// being a function of the case.
#[test]
fn of_two_statements_with_one_merge_key_the_first_wins() {
    let c = case(
        vec![episode(0, 1, 0)],
        vec![Tx::Writes(vec![write(
            0,
            0,
            None,
            None,
            &[(Name, Some("first")), (Name, Some("second"))],
        )])],
    );
    assert_eq!(read(&c, 1, 0), [(Name, "first")]);
}

#[test]
fn authority_ranks_first_under_ranked_merge_and_not_at_all_without_it() {
    let c = case(
        vec![episode(0, 1, 2), episode(0, 2, 1)],
        states(&[(0, "authoritative"), (1, "recent")]),
    );
    assert_eq!(read(&c, 2, 0), [(Name, "recent")]);
    let ranked = Case {
        rule: Rule::Ranked,
        ..c
    };
    assert_eq!(read(&ranked, 2, 0), [(Name, "authoritative")]);
}

/// Every Kind ranks by default (ADR-0034), so a person's statement, at
/// Authority 0, stands against a later Note, at -1. With equal Authority the
/// order of values is latest-wins'.
#[test]
fn a_kind_nobody_set_ranks_and_reads_as_latest_wins_where_authority_is_equal() {
    for (authority, chosen) in [(-1, "person"), (0, "note")] {
        let c = Case {
            rule: Rule::default(),
            ..case(
                vec![episode(0, 1, 0), episode(0, 2, authority)],
                states(&[(0, "person"), (1, "note")]),
            )
        };
        assert_eq!(read(&c, 2, 0), [(Name, chosen)], "{authority}");
    }
}

#[test]
fn a_null_ends_the_property_it_states_and_no_other() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0)],
        vec![
            Tx::Writes(vec![write(
                0,
                0,
                None,
                None,
                &[(Name, Some("a")), (Aliases, Some("x"))],
            )]),
            Tx::Writes(vec![write(0, 1, Some(5), None, &[(Name, None)])]),
        ],
    );
    assert_eq!(read(&c, 2, 4), [(Name, "a"), (Aliases, "x")]);
    assert_eq!(read(&c, 2, 5), [(Aliases, "x")]);
}

#[test]
fn an_episode_retraction_drops_the_episodes_contributions_from_its_recorded_time_on() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, None, None, &[(Name, Some("kept"))])]),
            Tx::Writes(vec![write(0, 1, None, None, &[(Name, Some("retracted"))])]),
            Tx::RetractEpisode(1),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true, true]);
    assert_eq!(read(&c, 2, 0), [(Name, "retracted")]);
    assert_eq!(read(&c, 3, 0), [(Name, "kept")]);
}

/// ADR-0028: a retracted Episode takes no new Contribution, and the Store
/// refuses the whole batch.
#[test]
fn a_batch_that_cites_a_retracted_episode_is_refused_whole() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0)],
        vec![
            Tx::RetractEpisode(1),
            Tx::Writes(vec![
                write(0, 0, None, None, &[(Name, Some("a"))]),
                write(1, 1, None, None, &[(Name, Some("b"))]),
            ]),
            // A second Episode Retraction is accepted and changes nothing.
            Tx::RetractEpisode(1),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, false, true]);
    // Neither write of the batch is read, Episode 0's included.
    for k in [2, 3] {
        for node in [0, 1] {
            assert_eq!(read_at(&c, &stored(&c), &Erased::default(), k, node, 0), []);
        }
    }
}

/// Episode 0 states "a" on days [1, 10) and Episode 1 states "a" on [10, 20),
/// so one Version holds "a" on [1, 20). Then Episode 2 ends it at day `at`.
fn ended_at(at: Day) -> Case {
    case(
        vec![episode(0, 1, 0); 3],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(10), &[(Name, Some("a"))])]),
            Tx::Writes(vec![write(0, 1, Some(10), Some(20), &[(Name, Some("a"))])]),
            Tx::EndValidity {
                node: 0,
                episode: 2,
                at,
            },
        ],
    )
}

#[test]
fn an_end_of_validity_ends_the_version_that_holds_across_its_day() {
    let c = ended_at(5);
    assert_eq!(elaborate(&c).0, [true, true, true]);
    assert_eq!(read(&c, 3, 4), [(Name, "a")]);
    // The Version runs past day 10, where one Contribution takes over from
    // another, to day 20, where the value changes.
    assert_eq!(read(&c, 3, 5), []);
    assert_eq!(read(&c, 3, 10), []);
    assert_eq!(read(&c, 3, 19), []);
}

/// The End of validity's nulls run from its day to day 20, where the Version
/// it ends stops. A later write of a lower Reference time loses to them on
/// their days and holds from day 20, and a later Version, from day 30, is
/// left alone.
#[test]
fn an_end_of_validity_stores_nulls_to_the_end_of_the_version_and_no_further() {
    let mut c = ended_at(5);
    c.episodes.push(episode(0, 0, 0));
    c.sequence.insert(
        2,
        Tx::Writes(vec![write(0, 0, Some(30), None, &[(Name, Some("b"))])]),
    );
    c.sequence.push(Tx::Writes(vec![write(
        0,
        3,
        Some(15),
        Some(25),
        &[(Name, Some("c"))],
    )]));
    assert_eq!(elaborate(&c).0, [true, true, true, true, true]);
    assert_eq!(read(&c, 5, 4), [(Name, "a")]);
    assert_eq!(read(&c, 5, 5), []);
    assert_eq!(read(&c, 5, 19), []);
    assert_eq!(read(&c, 5, 20), [(Name, "c")]);
    assert_eq!(read(&c, 5, 30), [(Name, "b")]);
}

#[test]
fn an_end_of_validity_of_a_version_with_no_end_has_none() {
    let c = case(
        vec![episode(0, 1, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), None, &[(Name, Some("a"))])]),
            Tx::EndValidity {
                node: 0,
                episode: 0,
                at: 5,
            },
        ],
    );
    assert_eq!(read(&c, 2, 4), [(Name, "a")]);
    assert_eq!(read(&c, 2, 1_000), []);
}

/// Refused: no Version at the day, one that starts there, and an Episode
/// already retracted.
#[test]
fn an_end_of_validity_needs_a_version_that_holds_across_its_day_and_a_live_episode() {
    for at in [0, 1, 20, 25] {
        assert_eq!(elaborate(&ended_at(at)).0, [true, true, false], "day {at}");
    }
    for at in [2, 10, 19] {
        assert_eq!(elaborate(&ended_at(at)).0, [true, true, true], "day {at}");
    }
    let mut c = ended_at(5);
    c.sequence.insert(2, Tx::RetractEpisode(2));
    assert_eq!(elaborate(&c).0, [true, true, true, false]);
}

/// ADR-0007: with ranked merge on, Authority ranks an End of validity as it
/// ranks values.
#[test]
fn a_lower_authority_end_of_validity_is_held_and_does_not_end_the_value() {
    let c = Case {
        rule: Rule::Ranked,
        ..case(
            vec![episode(0, 1, 2), episode(0, 2, 1)],
            vec![
                Tx::Writes(vec![write(0, 0, Some(1), None, &[(Name, Some("a"))])]),
                Tx::EndValidity {
                    node: 0,
                    episode: 1,
                    at: 5,
                },
            ],
        )
    };
    assert_eq!(elaborate(&c).0, [true, true]);
    assert_eq!(read(&c, 2, 5), [(Name, "a")]);
}

/// Scope 0 holds Nodes 0 and 1 and Episodes 0 and 1, and Scope 1 holds Node 2
/// and Episode 2. Node 0 is stated by Episodes 0 and 1. The first Episode of a
/// Scope wrote its Edges.
fn two_scopes() -> Case {
    let edge = |scope, source, target| EdgeAt {
        scope,
        source,
        target,
    };
    Case {
        rule: Rule::LatestWins,
        episodes: vec![episode(0, 1, 0), episode(0, 2, 0), episode(1, 1, 0)],
        node_scopes: vec![0, 0, 1],
        edges: vec![edge(0, 0, 2), edge(1, 2, 1), edge(0, 0, 1)],
        edge_places: vec![],
        sequence: vec![Tx::Writes(vec![
            write(0, 0, None, None, &[(Name, Some("older"))]),
            write(0, 1, None, None, &[(Name, Some("newer"))]),
            write(1, 0, None, None, &[(Name, Some("one"))]),
            write(2, 2, None, None, &[(Name, Some("two"))]),
        ])],
    }
}

/// The names of the three Nodes of [`two_scopes`] under `erasures`, and which
/// of its Edges remain.
fn after(erasures: &[Erasure]) -> ([Option<&'static str>; 3], Vec<bool>) {
    let c = two_scopes();
    let er = erasures
        .iter()
        .fold(Erased::default(), |er, &e| er.erase(e));
    let names = [0, 1, 2].map(|n| {
        let read = read_at(&c, &stored(&c), &er, 1, n, 0);
        read.first().map(|&(_, v)| v)
    });
    let s = stored(&c);
    (
        names,
        (0..4).map(|i| edge_remains(&c, &s, &er, i)).collect(),
    )
}

#[test]
fn before_any_erasure_every_edge_remains_and_there_is_no_other() {
    let (names, edges) = after(&[]);
    assert_eq!(names, [Some("newer"), Some("one"), Some("two")]);
    assert_eq!(edges, [true, true, true, false]);
}

#[test]
fn erasing_an_episode_merges_again_from_what_remains() {
    let (names, edges) = after(&[Erasure::Episode(1)]);
    assert_eq!(names, [Some("older"), Some("one"), Some("two")]);
    assert_eq!(edges, [true, true, true, false]);
    // Episode 0 wrote the Edges of Scope 0.
    let (names, edges) = after(&[Erasure::Episode(0)]);
    assert_eq!(names, [Some("newer"), None, Some("two")]);
    assert_eq!(edges, [false, true, false, false]);
}

#[test]
fn erasing_a_node_erases_its_reads_and_the_edges_at_it() {
    let (names, edges) = after(&[Erasure::Node(2)]);
    assert_eq!(names, [Some("newer"), Some("one"), None]);
    assert_eq!(edges, [false, false, true, false]);
}

#[test]
fn erasing_an_edge_leaves_its_nodes() {
    let (names, edges) = after(&[Erasure::Edge(1)]);
    assert_eq!(names, [Some("newer"), Some("one"), Some("two")]);
    assert_eq!(edges, [true, false, true, false]);
}

#[test]
fn erasing_a_scope_erases_its_nodes_episodes_and_edges() {
    let (names, edges) = after(&[Erasure::Scope(1)]);
    assert_eq!(names, [Some("newer"), Some("one"), None]);
    assert_eq!(edges, [false, false, true, false]);
    let (names, edges) = after(&[Erasure::Scope(0)]);
    assert_eq!(names, [None, None, Some("two")]);
    assert_eq!(edges, [false, false, false, false]);
}

#[test]
fn a_run_gives_every_read_before_the_first_erasure_and_after_each() {
    let c = Case {
        node_scopes: vec![0],
        edges: vec![EdgeAt {
            scope: 0,
            source: 0,
            target: 0,
        }],
        ..case(
            vec![episode(0, 1, 0)],
            vec![
                Tx::Writes(vec![write(0, 0, Some(1), None, &[(Name, Some("a"))])]),
                Tx::EndValidity {
                    node: 0,
                    episode: 0,
                    at: 2,
                },
            ],
        )
    };
    // `reads[k - 1][node][day]`, days 0 to 2.
    let step = |edge: bool, after_one: [&[(Property, &'static str)]; 3], after_two: [_; 3]| Step {
        edges: vec![edge],
        reads: [after_one, after_two]
            .map(|days| vec![days.map(<[_]>::to_vec).to_vec()])
            .to_vec(),
    };
    let a: &[(Property, &'static str)] = &[(Name, "a")];
    assert_eq!(
        run(&c, &[Erasure::Episode(0), Erasure::Node(0)], 2),
        Outcome {
            accepted: vec![true, true],
            steps: vec![
                step(true, [&[], a, a], [&[], a, &[]]),
                step(false, [&[], &[], &[]], [&[], &[], &[]]),
                step(false, [&[], &[], &[]], [&[], &[], &[]]),
            ],
        }
    );
}

/// As if it never existed, an Episode's writes keep their place with nothing
/// stated and its other transactions become empty batches, so write order and
/// Recorded times stay aligned.
#[test]
fn a_case_without_an_episode_keeps_each_transaction_and_write_in_its_place() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0)],
        vec![
            Tx::Writes(vec![
                write(0, 1, None, None, &[(Name, Some("gone"))]),
                write(0, 0, None, None, &[(Name, Some("a"))]),
            ]),
            Tx::EndValidity {
                node: 0,
                episode: 1,
                at: 2,
            },
            Tx::EndValidity {
                node: 0,
                episode: 0,
                at: 8,
            },
            Tx::RetractEpisode(1),
            Tx::RetractEpisode(0),
        ],
    );
    let without = c.without_episode(1);
    assert_eq!(
        without.sequence,
        [
            Tx::Writes(vec![
                write(0, 1, None, None, &[]),
                write(0, 0, None, None, &[(Name, Some("a"))]),
            ]),
            Tx::Writes(vec![]),
            Tx::EndValidity {
                node: 0,
                episode: 0,
                at: 8,
            },
            Tx::Writes(vec![]),
            Tx::RetractEpisode(0),
        ]
    );
}

// The counter-examples to the naive forms of "Episode Retraction reads as if
// the Episode never existed". Each shows why T1b (`tests/properties.rs`) has
// one of its hypotheses. In each, the Retraction reads as an Erasure of the
// Episode does (T1), and not as the sequence without the Episode.

/// Why T1b asks that no other Episode ended a Version of a Node the Episode
/// contributed to. Episodes 0 and 1 hold one Version together, Episode 2 ends
/// it at day 5, and then Episode 0 is retracted. Without Episode 0 no Version
/// holds across day 5, so the Store would refuse that End of validity.
#[test]
fn without_the_episode_another_episodes_end_of_validity_is_refused() {
    let mut c = ended_at(5);
    c.sequence.push(Tx::RetractEpisode(0));
    assert_eq!(read(&c, 4, 12), []);
    let erased = Erased::default().erase_episode(0);
    assert_eq!(read_at(&c, &stored(&c), &erased, 4, 0, 12), []);

    let without = c.without_episode(0);
    assert_eq!(elaborate(&without).0, [true, true, false, true]);
    assert_eq!(read(&without, 4, 12), [(Name, "a")]);
}

/// Why T1b asks that no later batch cite the Episode. The Store refuses that
/// batch whole (ADR-0028), the other writes in it too, and without the
/// Episode it accepts it.
#[test]
fn without_the_episode_a_batch_that_cites_it_after_its_retraction_is_accepted() {
    let c = case(
        vec![episode(0, 3, 0), episode(0, 3, 0)],
        vec![
            Tx::RetractEpisode(0),
            Tx::Writes(vec![
                write(0, 0, None, None, &[(Aliases, None)]),
                write(1, 1, None, Some(4), &[(Name, Some("a"))]),
            ]),
        ],
    );
    let node_1 = |c: &Case, er: &Erased| read_at(c, &stored(c), er, 2, 1, 0);
    assert_eq!(elaborate(&c).0, [true, false]);
    assert_eq!(node_1(&c, &Erased::default()), []);
    assert_eq!(node_1(&c, &Erased::default().erase_episode(0)), []);

    let without = c.without_episode(0);
    assert_eq!(elaborate(&without).0, [true, true]);
    assert_eq!(node_1(&without, &Erased::default()), [(Name, "a")]);
}

/// ADR-0058: an End of validity stores only its own instant and borrows the
/// end of the Version it ends. Episode 1 wrote "b" over days 2 to 5 and
/// Episode 0 ended it at day 4, so Episode 1's End of validity at day 3 ends
/// where Episode 0's does and borrows that end from Episode 0. Episode 2
/// then writes "c" over days 1 to 8 at a lower Reference time, which the End
/// of validity of Episode 1 outranks wherever it reaches. Retracting or
/// erasing Episode 0 leaves it no end, so it hides "c" on days 5 to 7 too.
/// This is not the history without Episode 0, where the Version it ends runs
/// to day 5 and "c" shows from there, which is why T1b assumes no End of
/// validity of another Episode.
fn borrowed_end() -> Case {
    case(
        vec![episode(0, 3, 0), episode(0, 2, 0), episode(0, 1, 0)],
        vec![
            Tx::Writes(vec![write(
                0,
                1,
                Some(2),
                Some(5),
                &[(Name, Some("b")), (Aliases, Some("y"))],
            )]),
            Tx::EndValidity {
                node: 0,
                episode: 0,
                at: 4,
            },
            Tx::EndValidity {
                node: 0,
                episode: 1,
                at: 3,
            },
            // From day 1, which no ending borrowed: a write from day 4 or 5
            // would supply that end.
            Tx::Writes(vec![write(0, 2, Some(1), Some(8), &[(Name, Some("c"))])]),
            Tx::RetractEpisode(0),
        ],
    )
}

#[test]
fn an_end_of_validity_stores_only_its_instant_and_borrows_the_end() {
    let c = borrowed_end();
    assert_eq!(elaborate(&c).0, [true, true, true, true, true]);
    let s = stored(&c);
    // Episode 1's two nulls, one for each property, start at day 3 and state
    // no end of their own.
    let mine: Vec<usize> = s
        .contributions
        .iter()
        .enumerate()
        .filter(|(_, x)| x.episode == 1 && x.value.is_none())
        .map(|(i, x)| {
            assert_eq!(
                x.valid,
                ValidTime {
                    start: Some(3),
                    stop: None
                }
            );
            i
        })
        .collect();
    assert_eq!(mine.len(), 2);
    // Each holds a borrowed bound statement of the end, owned by Episode 0,
    // the only Episode that stated day 4 as a bound.
    let borrowed: Vec<(usize, usize, Side, Day)> = s
        .bounds
        .iter()
        .filter(|b| mine.contains(&b.contribution))
        .map(|b| {
            assert!(b.borrowed);
            (b.contribution, b.episode, b.side, b.at)
        })
        .collect();
    assert_eq!(
        borrowed,
        [(mine[0], 0, Side::To, 4), (mine[1], 0, Side::To, 4)]
    );
    // Episode 0's own End of validity borrows day 5 from Episode 1, who wrote
    // the Version.
    assert!(s.bounds.iter().any(|b| b.episode == 1 && b.at == 5));
}

/// While every Episode stands, an End of validity reads as it does when the
/// end is copied.
#[test]
fn while_every_episode_stands_an_end_of_validity_reads_as_a_copy() {
    let c = borrowed_end();
    // After Episode 1's End of validity: "b" until day 3, nothing after.
    assert_eq!(read(&c, 3, 2), [(Name, "b"), (Aliases, "y")]);
    assert_eq!(read(&c, 3, 3), []);
    assert_eq!(read(&c, 3, 4), []);
    // "c" shows from day 5, where the two Ends of validity stop.
    assert_eq!(read(&c, 4, 4), []);
    assert_eq!(read(&c, 4, 5), [(Name, "c")]);
    assert_eq!(read(&c, 4, 7), [(Name, "c")]);
    assert_eq!(read(&c, 4, 8), []);
}

/// E1 ends a Version at day 4 and E2 ends it at day 3. Retracting or erasing
/// E1 leaves E2's End of validity with the end it stated, none, and no end E1
/// supplied.
#[test]
fn erasing_or_retracting_the_episode_that_stated_the_end_leaves_the_ending_without_it() {
    let c = borrowed_end();
    let s = stored(&c);
    for k in [4, 5] {
        for (day, expected) in [
            (2, vec![(Name, "b"), (Aliases, "y")]),
            (5, vec![]),
            (7, vec![]),
        ] {
            let erased = Erased::default().erase_episode(0);
            assert_eq!(
                read_at(&c, &s, &erased, k, 0, day),
                expected,
                "erased, k={k}, day {day}"
            );
        }
    }
    // The Retraction reads as the Erasure, from its Recorded time on.
    for day in 0..10 {
        let erased = Erased::default().erase_episode(0);
        assert_eq!(
            read(&c, 5, day),
            read_at(&c, &s, &erased, 5, 0, day),
            "day {day}"
        );
    }
    // The end copied from Episode 0 would show "c" from day 5.
    assert_eq!(read(&c, 5, 6), []);
    // Without Episode 0 the same sequence ends the Version at day 5 instead.
    let without = c.without_episode(0);
    assert_eq!(read(&without, 4, 6), [(Name, "c")]);
}

/// The acceptance case of #622 as the ticket states it: Episode 0 ends the
/// Version at day 4 and Episode 1 ends it at day 3, and nothing else is
/// written. Retracting or erasing Episode 0 then reads, on every day and from
/// every Recorded time, as the history in which it never existed: Episode 1's
/// ending stands from day 3 with the end it stated, none, and none that
/// Episode 0 supplied.
#[test]
fn with_nothing_after_it_the_ending_reads_as_if_its_supplier_never_existed() {
    let mut c = borrowed_end();
    c.sequence.remove(3);
    assert!(matches!(c.sequence[3], Tx::RetractEpisode(0)));
    assert_eq!(elaborate(&c).0, [true, true, true, true]);
    let without = c.without_episode(0);
    assert_eq!(elaborate(&without).0, [true, true, true, true]);
    let s = stored(&c);
    let erased = Erased::default().erase_episode(0);
    for k in 0..=4 {
        for day in 0..10 {
            assert_eq!(
                read_at(&c, &s, &erased, k, 0, day),
                read(&without, k, day),
                "erased, k={k}, day {day}"
            );
        }
    }
    // The Retraction reads so from its Recorded time on.
    for day in 0..10 {
        assert_eq!(read(&c, 4, day), read(&without, 4, day), "day {day}");
    }
    assert_eq!(read(&c, 4, 2), [(Name, "b"), (Aliases, "y")]);
    assert_eq!(read(&c, 4, 3), []);
}

/// A ranked merge never holds a borrowed end. Episode 0 (Authority 1) wrote
/// "b" over days 2 to 5, and Episode 1 (Authority 9) ends it at day 3 and so
/// borrows day 5 from Episode 0, whose Authority is lower than Episode 1's.
/// Episode 2 (Authority 5) then writes "c" over days 6 to 8, which states no
/// borrowed day. If the end were held the End of validity would run on and
/// outrank "c" at day 6.
#[test]
fn a_ranked_merge_never_holds_a_borrowed_end() {
    let c = Case {
        rule: Rule::Ranked,
        ..case(
            vec![episode(0, 1, 1), episode(0, 2, 9), episode(0, 3, 5)],
            vec![
                Tx::Writes(vec![write(0, 0, Some(2), Some(5), &[(Name, Some("b"))])]),
                Tx::EndValidity {
                    node: 0,
                    episode: 1,
                    at: 3,
                },
                Tx::Writes(vec![write(0, 2, Some(6), Some(8), &[(Name, Some("c"))])]),
            ],
        )
    };
    assert_eq!(elaborate(&c).0, [true, true, true]);
    assert_eq!(read(&c, 3, 4), []);
    assert_eq!(read(&c, 3, 6), [(Name, "c")]);
    // With Episode 0 erased the end is unknown, and Episode 1 outranks "c".
    assert_eq!(read_erased(&c, 3, 6, 0), []);
}

/// An End of validity of a Version with no end borrows none.
#[test]
fn an_end_of_validity_of_a_version_with_no_end_borrows_nothing() {
    let c = case(
        vec![episode(0, 1, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), None, &[(Name, Some("a"))])]),
            Tx::EndValidity {
                node: 0,
                episode: 0,
                at: 5,
            },
        ],
    );
    assert!(stored(&c).bounds.is_empty());
}

// ---------------------------------------------------------------------------
// Rule changes and bound statements (ADR-0055).

fn state_end(episode: usize, day: Day, at: Day) -> Tx {
    Tx::StateBound {
        node: 0,
        episode,
        day,
        side: Side::To,
        at,
    }
}

/// ADR-0055: for each property at each day the rule of the latest recorded
/// Contribution in effect there chooses. A rule change reaches a day only once
/// something new is stated there.
#[test]
fn a_rule_change_reaches_a_day_only_once_something_new_is_stated_there() {
    // Episode 0 has the higher Authority and Episode 1 the later Reference
    // time. Both state the name over days 0 to 10 under latest-wins, so
    // Episode 1's value holds.
    let c = case(
        vec![episode(0, 1, 5), episode(0, 2, 0)],
        vec![
            Tx::Writes(vec![write(
                0,
                0,
                Some(0),
                Some(10),
                &[(Name, Some("high"))],
            )]),
            Tx::Writes(vec![write(
                0,
                1,
                Some(0),
                Some(10),
                &[(Name, Some("late"))],
            )]),
            Tx::SetRule(Rule::Ranked),
            // Under ranked merge, Episode 1 again over days 5 to 10.
            Tx::Writes(vec![write(
                0,
                1,
                Some(5),
                Some(10),
                &[(Name, Some("late"))],
            )]),
            // And Aliases over days 0 to 5, another property.
            Tx::Writes(vec![write(0, 1, Some(0), Some(5), &[(Aliases, Some("x"))])]),
        ],
    );
    assert_eq!(read(&c, 3, 2), [(Name, "late")]);
    // Where something new was stated about the name, ranked merge chooses.
    assert_eq!(read(&c, 5, 7), [(Name, "high")]);
    // Elsewhere the name keeps the value latest-wins chose.
    assert_eq!(read(&c, 5, 2), [(Name, "late"), (Aliases, "x")]);
}

/// Three statements of one Version's end. The first two record latest-wins,
/// so the later, of lower Authority, is taken. The third records ranked merge
/// and is held, since its Episode's Authority is below the Contribution's. A
/// held statement does not choose the rule that orders the others: the
/// second statement's latest-wins still does, and its end stays.
#[test]
fn a_held_statement_does_not_choose_the_rule_that_orders_the_others() {
    let c = case(
        vec![
            episode(0, 1, 5),
            episode(0, 2, 3),
            episode(0, 3, 1),
            episode(0, 4, 0),
        ],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(20), &[(Name, Some("a"))])]),
            state_end(1, 5, 10),
            state_end(2, 5, 12),
            Tx::SetRule(Rule::Ranked),
            state_end(3, 5, 15),
        ],
    );
    assert_eq!(elaborate(&c).0, [true; 5]);
    let s = stored(&c);
    assert_eq!(s.bounds.len(), 3);
    assert_eq!(s.bounds[2].rule, Rule::Ranked);
    assert_eq!(read(&c, 5, 11), [(Name, "a")]);
    assert_eq!(read(&c, 5, 12), []);
    // Had the held statement chosen ranked merge, Episode 1's end at 10, of
    // the higher Authority, would be taken and day 11 would read nothing.
}

/// Accepted on purpose (ADR-0055): a statement under ranked merge can make an
/// older statement of higher Authority win over a later one that latest-wins
/// took.
#[test]
fn a_ranked_statement_brings_back_an_older_statement_of_higher_authority() {
    let c = case(
        vec![
            episode(0, 1, 2),
            episode(0, 2, 6),
            episode(0, 3, 2),
            episode(0, 4, 3),
        ],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(20), &[(Name, Some("a"))])]),
            state_end(1, 5, 10),
            state_end(2, 5, 12),
            Tx::SetRule(Rule::Ranked),
        ],
    );
    assert_eq!(read(&c, 4, 11), [(Name, "a")]);
    let mut later = c.clone();
    later.sequence.push(state_end(3, 5, 14));
    assert_eq!(elaborate(&later).0, [true; 5]);
    // Episode 3's statement is not held (3 against 2), and ranks Episode 1's
    // end at 10 first.
    assert_eq!(read(&later, 5, 9), [(Name, "a")]);
    assert_eq!(read(&later, 5, 10), []);
}

/// The statements one call stores form a group, which records one rule and
/// moves the Contributions it names together or not at all (ADR-0008,
/// #182). Two Contributions meet at day 10. A group recorded under ranked
/// merge is held whole by the first Contribution's higher Authority, though
/// the second's alone would not hold it. It stays held once the Kind turns
/// latest-wins again, and a later group recorded under latest-wins moves
/// both.
#[test]
fn a_statement_group_moves_together_under_the_rule_it_recorded() {
    let c = case(
        vec![episode(0, 1, 2), episode(0, 2, 0), episode(0, 3, 1)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(10), &[(Name, Some("a"))])]),
            Tx::Writes(vec![write(0, 1, Some(10), Some(20), &[(Name, Some("b"))])]),
            Tx::SetRule(Rule::Ranked),
            state_end(2, 5, 8),
            Tx::SetRule(Rule::LatestWins),
            state_end(2, 5, 8),
        ],
    );
    assert_eq!(elaborate(&c).0, [true; 6]);
    let s = stored(&c);
    let sides: Vec<(usize, Side, usize)> = s
        .bounds
        .iter()
        .map(|b| (b.contribution, b.side, b.tx))
        .collect();
    assert_eq!(
        sides,
        [
            (0, Side::To, 3),
            (1, Side::From, 3),
            (0, Side::To, 5),
            (1, Side::From, 5)
        ]
    );
    // The ranked group is held: neither bound moves.
    assert_eq!(read(&c, 4, 9), [(Name, "a")]);
    assert_eq!(read(&c, 5, 9), [(Name, "a")]);
    // The latest-wins group moves both.
    assert_eq!(read(&c, 6, 7), [(Name, "a")]);
    assert_eq!(read(&c, 6, 8), [(Name, "b")]);
    assert_eq!(read(&c, 6, 9), [(Name, "b")]);
}

/// A case of one Scope and two Nodes under ranked merge.
fn ranked(episodes: Vec<Episode>, sequence: Vec<Tx>) -> Case {
    Case {
        rule: Rule::Ranked,
        ..case(episodes, sequence)
    }
}

/// The sequence of #576. Episode 0 (Authority 0) states "gold" over days 2 to
/// 14. Episode 1 (Authority 5) ends it at 10, and Episode 2 states "platinum"
/// from 10. Episode 3 (Authority 1) then moves the boundary to `at`. Its
/// group names gold's end and platinum's start. Neither Contribution outranks
/// Episode 3, but Episode 1's statement is taken for the end of gold, so the
/// group is not taken whole and is held.
fn the_sequence_of_576(at: Day) -> Case {
    ranked(
        vec![
            episode(0, 1, 0),
            episode(0, 1, 5),
            episode(0, 1, 0),
            episode(0, 1, 1),
        ],
        vec![
            Tx::Writes(vec![write(
                0,
                0,
                Some(2),
                Some(14),
                &[(Name, Some("gold"))],
            )]),
            state_end(1, 5, 10),
            Tx::Writes(vec![write(
                0,
                2,
                Some(10),
                None,
                &[(Name, Some("platinum"))],
            )]),
            state_end(3, 5, at),
        ],
    )
}

/// Under ranked merge a group counts only if every row of it is the statement
/// taken for its bound, and is otherwise held whole (ADR-0008, #576). Here
/// the end of gold stays at 10 and platinum starts at 10, with no gap.
#[test]
fn a_group_that_loses_one_of_its_bounds_is_held_whole_so_no_gap_opens() {
    let c = the_sequence_of_576(12);
    assert_eq!(elaborate(&c).0, [true; 4]);
    let s = stored(&c);
    assert_eq!(s.bounds.len(), 3);
    let none = Erased::default();
    assert!(group_held(&c, &s, &none, 4, 3, 0));
    assert!(!group_held(&c, &s, &none, 4, 1, 0));
    assert_eq!(read(&c, 4, 9), [(Name, "gold")]);
    assert_eq!(read(&c, 4, 10), [(Name, "platinum")]);
    assert_eq!(read(&c, 4, 11), [(Name, "platinum")]);
    // Before the group, nothing differs.
    assert_eq!(read(&c, 3, 11), [(Name, "platinum")]);
}

/// The same sequence with an earlier bound: the group is held, so gold and
/// platinum do not overlap.
#[test]
fn a_group_that_loses_one_of_its_bounds_is_held_whole_so_no_overlap_opens() {
    let c = the_sequence_of_576(8);
    assert_eq!(elaborate(&c).0, [true; 4]);
    let s = stored(&c);
    assert!(group_held(&c, &s, &Erased::default(), 4, 3, 0));
    assert_eq!(read(&c, 4, 7), [(Name, "gold")]);
    assert_eq!(read(&c, 4, 8), [(Name, "gold")]);
    assert_eq!(read(&c, 4, 9), [(Name, "gold")]);
    assert_eq!(read(&c, 4, 10), [(Name, "platinum")]);
}

/// Retracting or erasing the Episode of the statement that took the bound
/// releases the group, and both sides move together.
#[test]
fn releasing_the_statement_that_took_the_bound_releases_the_group_whole() {
    let mut c = the_sequence_of_576(12);
    c.sequence.push(Tx::RetractEpisode(1));
    assert_eq!(elaborate(&c).0, [true; 5]);
    let s = stored(&c);
    assert!(!group_held(&c, &s, &Erased::default(), 5, 3, 0));
    assert_eq!(read(&c, 5, 11), [(Name, "gold")]);
    assert_eq!(read(&c, 5, 12), [(Name, "platinum")]);

    // Erasure gives the same reads.
    let c = the_sequence_of_576(12);
    let s = stored(&c);
    let erased = Erased::default().erase_episode(1);
    assert!(!group_held(&c, &s, &erased, 4, 3, 0));
    assert_eq!(read_at(&c, &s, &erased, 4, 0, 11), [(Name, "gold")]);
    assert_eq!(read_at(&c, &s, &erased, 4, 0, 12), [(Name, "platinum")]);
}

/// Three groups in descending merge order. A names the end of the name, B
/// names it and the end of the alias, and C names the end of the alias alone.
/// B loses the end of the name to A, so B is held. C then takes the end of
/// the alias, and the hold does not spread to it.
#[test]
fn the_hold_of_a_group_does_not_spread_to_a_lower_group_it_shared_a_bound_with() {
    let c = ranked(
        vec![
            episode(0, 1, 0),
            episode(0, 1, 0),
            episode(0, 1, 1), // C
            episode(0, 1, 5), // A
            episode(0, 1, 3), // B
        ],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(4), &[(Name, Some("gold"))])]),
            Tx::Writes(vec![write(0, 1, Some(1), Some(6), &[(Aliases, Some("x"))])]),
            // C: the end of the alias, which nothing else ends at.
            state_end(2, 5, 7),
            // A: the end of the name, which nothing else ends at. It now
            // meets the end of the alias.
            state_end(3, 2, 7),
            // B: the end both share.
            state_end(4, 2, 9),
        ],
    );
    assert_eq!(elaborate(&c).0, [true; 5]);
    let s = stored(&c);
    let none = Erased::default();
    assert!(!group_held(&c, &s, &none, 5, 2, 0), "C counts");
    assert!(!group_held(&c, &s, &none, 5, 3, 0), "A counts");
    assert!(group_held(&c, &s, &none, 5, 4, 0), "B is held");
    assert_eq!(read(&c, 5, 6), [(Name, "gold"), (Aliases, "x")]);
    assert_eq!(read(&c, 5, 7), []);
    assert_eq!(read(&c, 5, 8), []);
    // With A erased, B takes the end of the name and both ends move to 9.
    let erased = Erased::default().erase_episode(3);
    assert_eq!(
        read_at(&c, &s, &erased, 5, 0, 8),
        [(Name, "gold"), (Aliases, "x")]
    );
    assert_eq!(read_at(&c, &s, &erased, 5, 0, 9), []);
}

/// A group held for Authority stays held, and does not stop the group below
/// it from counting where that one is not held.
#[test]
fn a_group_held_for_authority_stays_held_and_does_not_block_the_group_below_it() {
    let c = ranked(
        vec![
            episode(0, 1, 5),
            episode(0, 1, 0),
            episode(0, 1, 2),
            episode(0, 1, 5),
        ],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(10), &[(Name, Some("a"))])]),
            Tx::Writes(vec![write(0, 1, Some(10), Some(20), &[(Name, Some("b"))])]),
            // Episode 2's Authority 2 is below Contribution 0's 5: held.
            state_end(2, 5, 8),
            // Episode 3's Authority 5 is not: it takes both bounds, though the
            // held group above it also named them.
            state_end(3, 5, 12),
        ],
    );
    assert_eq!(elaborate(&c).0, [true; 4]);
    let s = stored(&c);
    let none = Erased::default();
    assert!(group_held(&c, &s, &none, 4, 2, 0));
    assert!(!group_held(&c, &s, &none, 4, 3, 0));
    assert_eq!(read(&c, 4, 11), [(Name, "a")]);
    assert_eq!(read(&c, 4, 12), [(Name, "b")]);
}

/// A group recorded under latest-wins is never held for a lost bound, and a
/// ranked group's hold does not change the rule that orders a bound (ADR-0055).
/// Episode 1 (Authority 5) ends gold at 8 under ranked merge. Episode 2
/// (Authority 0) ends it at 10 under latest-wins, and it wins. Episode 4
/// (Authority 3) then states 12 under ranked merge, where gold's end and
/// platinum's start meet at 10. The ranked group is the latest that counts for
/// the end of gold, so ranked merge orders it: Episode 1's end at 8 is taken,
/// and the group is held whole. Platinum starts at 10 as it stated.
#[test]
fn a_ranked_group_is_held_by_the_rule_of_the_latest_statement_that_counts() {
    let c = ranked(
        vec![
            episode(0, 1, 0),
            episode(0, 1, 5),
            episode(0, 1, 0),
            episode(0, 1, 0),
            episode(0, 1, 3),
        ],
        vec![
            Tx::Writes(vec![write(
                0,
                0,
                Some(2),
                Some(20),
                &[(Name, Some("gold"))],
            )]),
            state_end(1, 5, 8),
            Tx::SetRule(Rule::LatestWins),
            state_end(2, 5, 10),
            Tx::Writes(vec![write(
                0,
                3,
                Some(10),
                None,
                &[(Name, Some("platinum"))],
            )]),
            Tx::SetRule(Rule::Ranked),
            state_end(4, 5, 12),
        ],
    );
    assert_eq!(elaborate(&c).0, [true; 7]);
    let s = stored(&c);
    let none = Erased::default();
    assert!(
        !group_held(&c, &s, &none, 7, 3, 0),
        "a latest-wins group is not held for a lost bound"
    );
    assert!(group_held(&c, &s, &none, 7, 6, 0));
    // The held group's end at 12 and start at 12 do not count. The held
    // group still chooses the rule, so Authority takes Episode 1's end.
    assert_eq!(read(&c, 7, 7), [(Name, "gold")]);
    assert_eq!(read(&c, 7, 8), []);
    assert_eq!(read(&c, 7, 10), [(Name, "platinum")]);
    assert_eq!(read(&c, 7, 11), [(Name, "platinum")]);
}

/// A latest-wins group that loses one of its bounds is still not held, so it
/// takes effect on the other one (ADR-0055). Episode 2 moves the boundary to
/// day 10 under latest-wins. Episode 4's later ranked statement is held, and it
/// makes ranked merge order both bounds, which brings Episode 1's end at 8
/// back. Platinum keeps the start at 10 that Episode 2 stated.
#[test]
fn a_latest_wins_group_that_loses_one_of_its_bounds_is_not_held() {
    let c = ranked(
        vec![
            episode(0, 1, 0),
            episode(0, 1, 5),
            episode(0, 1, 0),
            episode(0, 1, 0),
            episode(0, 1, 3),
        ],
        vec![
            Tx::Writes(vec![write(
                0,
                0,
                Some(2),
                Some(20),
                &[(Name, Some("gold"))],
            )]),
            state_end(1, 5, 8),
            Tx::Writes(vec![write(
                0,
                3,
                Some(8),
                None,
                &[(Name, Some("platinum"))],
            )]),
            Tx::SetRule(Rule::LatestWins),
            state_end(2, 5, 10),
            Tx::SetRule(Rule::Ranked),
            state_end(4, 5, 12),
        ],
    );
    assert_eq!(elaborate(&c).0, [true; 7]);
    let s = stored(&c);
    let none = Erased::default();
    assert_eq!(s.bounds.iter().filter(|b| b.tx == 4).count(), 2);
    assert!(!group_held(&c, &s, &none, 7, 4, 0));
    assert!(group_held(&c, &s, &none, 7, 6, 0));
    assert_eq!(read(&c, 7, 7), [(Name, "gold")]);
    assert_eq!(read(&c, 7, 8), []);
    assert_eq!(read(&c, 7, 9), []);
    assert_eq!(read(&c, 7, 10), [(Name, "platinum")]);
}

/// What a statement of a bound stores, and what the Store refuses.
#[test]
fn a_statement_of_a_bound_is_refused_where_it_would_leave_a_valid_time_empty() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(10), &[(Name, Some("a"))])]),
            // The start the Version has: unchanged, nothing stored.
            Tx::StateBound {
                node: 0,
                episode: 1,
                day: 5,
                side: Side::From,
                at: 1,
            },
            // An end before the start.
            state_end(1, 5, 1),
            // No Version holds at day 15.
            state_end(1, 15, 18),
            Tx::RetractEpisode(1),
            // A retracted Episode.
            state_end(1, 5, 8),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true, false, false, true, false]);
    assert!(stored(&c).bounds.is_empty());
}

/// A statement of a Version's end moves its neighbour's start too, so it is
/// refused where that would leave the neighbour empty, though the Version
/// itself would not be.
#[test]
fn a_statement_of_a_bound_is_refused_where_it_would_leave_the_neighbour_empty() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(5), &[(Name, Some("a"))])]),
            Tx::Writes(vec![write(0, 1, Some(5), Some(7), &[(Name, Some("b"))])]),
            // The end of [1, 5) at 8 would move b's start past its end.
            state_end(2, 3, 8),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true, false]);
    assert!(stored(&c).bounds.is_empty());
    assert_eq!(read(&c, 3, 6), [(Name, "b")]);
}

/// The unknown start and the open end are different bounds: stating the
/// start of a Version that has both moves its start and leaves its end open.
#[test]
fn a_statement_of_an_unknown_start_leaves_an_open_end_open() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, None, None, &[(Name, Some("a"))])]),
            Tx::StateBound {
                node: 0,
                episode: 1,
                day: 5,
                side: Side::From,
                at: 3,
            },
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true]);
    assert_eq!(stored(&c).bounds.len(), 1);
    assert!(read(&c, 2, 2).is_empty());
    assert_eq!(read(&c, 2, 3), [(Name, "a")]);
    assert_eq!(read(&c, 2, 100), [(Name, "a")]);
}

/// The Versions of Node 0 over `window` after `k` transactions, nothing
/// erased.
fn versions(c: &Case, k: usize, window: std::ops::Range<Day>) -> Vec<Run> {
    runs(c, &stored(c), &Erased::default(), k, 0, window)
}

/// A Version over `[start, stop)` with `values`, citing each property's
/// Episodes.
fn run_of(
    start: Day,
    stop: Day,
    values: &[(Property, &'static str)],
    cites: &[(Property, usize)],
) -> Run {
    Run {
        start,
        stop,
        values: values.to_vec(),
        citations: cites.iter().copied().collect(),
    }
}

#[test]
fn days_in_a_row_with_equal_values_share_a_version_whichever_episodes_give_them() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(2), Some(5), &[(Name, Some("a"))])]),
            Tx::Writes(vec![write(0, 1, Some(5), Some(8), &[(Name, Some("a"))])]),
        ],
    );
    assert_eq!(
        versions(&c, 2, 0..10),
        [run_of(2, 8, &[(Name, "a")], &[(Name, 0), (Name, 1)])]
    );
}

#[test]
fn a_version_ends_where_a_value_changes_and_a_day_with_none_is_in_no_version() {
    let c = case(
        vec![episode(0, 1, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(3), &[(Name, Some("a"))])]),
            Tx::Writes(vec![write(0, 0, Some(3), Some(4), &[(Name, Some("b"))])]),
            Tx::Writes(vec![write(0, 0, Some(6), Some(8), &[(Name, Some("b"))])]),
        ],
    );
    let by_name = [(Name, 0)];
    assert_eq!(
        versions(&c, 3, 0..10),
        [
            run_of(1, 3, &[(Name, "a")], &by_name),
            run_of(3, 4, &[(Name, "b")], &by_name),
            run_of(6, 8, &[(Name, "b")], &by_name),
        ]
    );
}

/// A property that only one side states still ends the Version there.
#[test]
fn a_version_ends_where_a_property_starts_to_hold() {
    let c = case(
        vec![episode(0, 1, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(6), &[(Name, Some("a"))])]),
            Tx::Writes(vec![write(0, 0, Some(3), Some(6), &[(Aliases, Some("x"))])]),
        ],
    );
    assert_eq!(
        versions(&c, 2, 0..10),
        [
            run_of(1, 3, &[(Name, "a")], &[(Name, 0)]),
            run_of(
                3,
                6,
                &[(Name, "a"), (Aliases, "x")],
                &[(Name, 0), (Aliases, 0)]
            ),
        ]
    );
}

#[test]
fn the_versions_cover_the_days_of_the_window_given_and_no_others() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, None, None, &[(Name, Some("a"))])]),
            // Outside the window below, so it is not cited there.
            Tx::Writes(vec![write(0, 1, Some(7), Some(9), &[(Name, Some("a"))])]),
        ],
    );
    assert_eq!(
        versions(&c, 2, 2..7),
        [run_of(2, 7, &[(Name, "a")], &[(Name, 0)])]
    );
}

/// A Version cites every Episode that states its value on one of its days,
/// the winner or not, and none that states another value.
#[test]
fn a_version_cites_each_episode_that_states_its_value_and_no_other() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, None, None, &[(Name, Some("a"))])]),
            Tx::Writes(vec![write(0, 1, None, None, &[(Name, Some("b"))])]),
            Tx::Writes(vec![write(0, 2, Some(3), Some(5), &[(Name, Some("a"))])]),
        ],
    );
    assert_eq!(
        versions(&c, 3, 0..7),
        [
            run_of(0, 3, &[(Name, "b")], &[(Name, 1)]),
            run_of(3, 5, &[(Name, "a")], &[(Name, 0), (Name, 2)]),
            run_of(5, 7, &[(Name, "b")], &[(Name, 1)]),
        ]
    );
}

// ---------------------------------------------------------------------------
// Repeats and borrowed bounds (ADR-0058, #598).

/// A repeat by `episode` of the Version of Node 0 that holds at `day`, stating
/// `from` and `to`.
fn repeat(episode: usize, day: Day, from: Option<Day>, to: Option<Day>) -> Tx {
    Tx::Restate {
        node: 0,
        episode,
        day,
        from,
        to,
    }
}

/// The read of Node 0 after `k` transactions at day `d`, with Episode `e`
/// erased.
fn read_erased(c: &Case, k: usize, d: Day, e: usize) -> Read {
    read_at(c, &stored(c), &Erased::default().erase_episode(e), k, 0, d)
}

const A: Values = &[(Name, Some("a"))];
const B: Values = &[(Name, Some("b"))];

/// The example of #621, in days: Episode 0 states a Version from day 5, and
/// Episode 1 repeats it without a date. The repeat takes the start from
/// Episode 0, so the start is 5 while Episode 0 remains and unknown once it is
/// erased or retracted, not Episode 1's Reference time.
#[test]
fn a_repeat_borrows_the_start_from_the_episode_that_stated_it() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
            repeat(1, 6, None, None),
            Tx::RetractEpisode(0),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true, true]);
    assert_eq!(read(&c, 2, 4), []);
    assert_eq!(read(&c, 2, 5), [(Name, "a")]);
    // Episode 0 is erased, or retracted: nothing says the Version starts at 5.
    assert_eq!(read_erased(&c, 2, 0, 0), [(Name, "a")]);
    assert_eq!(read(&c, 3, 0), [(Name, "a")]);
    assert_eq!(read(&c, 3, 100), [(Name, "a")]);
}

/// The repeat stores no bound of its own, only borrowed bound statements owned
/// by the Episode that supplied the instant.
#[test]
fn a_repeat_stores_a_borrowed_bound_statement_and_no_bound_of_its_own() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), Some(9), A)]),
            repeat(1, 6, None, None),
        ],
    );
    let s = stored(&c);
    assert_eq!(s.contributions.len(), 2);
    assert_eq!(
        s.contributions[1].valid,
        ValidTime {
            start: None,
            stop: None
        }
    );
    let borrowed: Vec<_> = s
        .bounds
        .iter()
        .map(|b| (b.contribution, b.episode, b.side, b.at, b.borrowed))
        .collect();
    assert_eq!(
        borrowed,
        [(1, 0, Side::From, 5, true), (1, 0, Side::To, 9, true),]
    );
}

/// A bound that two Episodes stated has both as suppliers and stays while
/// either remains.
#[test]
fn a_bound_two_episodes_stated_stays_while_either_remains() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
            Tx::Writes(vec![write(0, 1, Some(5), None, &[(Aliases, Some("x"))])]),
            repeat(2, 6, None, None),
        ],
    );
    let s = stored(&c);
    // One borrowed bound for each supplier and each Contribution of the repeat.
    let suppliers: Vec<usize> = s.bounds.iter().map(|b| b.episode).collect();
    assert_eq!(suppliers, [0, 1, 0, 1]);
    assert_eq!(read_erased(&c, 3, 4, 0), []);
    assert_eq!(read_erased(&c, 3, 4, 1), []);
    let both = Erased::default().erase_episode(0).erase_episode(1);
    assert_eq!(
        read_at(&c, &s, &both, 3, 0, 4),
        [(Name, "a"), (Aliases, "x")]
    );
}

/// A bound the repeating Episode states itself is its own and is stored on its
/// Contribution, so it survives the erasure of the Episode it matches.
#[test]
fn a_bound_the_repeating_episode_states_itself_is_not_borrowed() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), Some(9), A)]),
            repeat(1, 6, Some(5), None),
        ],
    );
    let s = stored(&c);
    assert_eq!(s.contributions[1].valid.start, Some(5));
    assert!(s.bounds.iter().all(|b| b.side == Side::To));
    assert_eq!(read_erased(&c, 2, 4, 0), []);
    assert_eq!(read_erased(&c, 2, 5, 0), [(Name, "a")]);
    // The end it did not state is borrowed, and goes with Episode 0.
    assert_eq!(read_erased(&c, 2, 20, 0), [(Name, "a")]);
}

/// A bound the Version leaves unknown is left unknown and borrows nothing.
#[test]
fn a_repeat_borrows_nothing_for_a_bound_the_version_leaves_unknown() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, None, Some(9), A)]),
            repeat(1, 6, None, None),
        ],
    );
    let s = stored(&c);
    let sides: Vec<Side> = s.bounds.iter().map(|b| b.side).collect();
    assert_eq!(sides, [Side::To]);
}

/// A bound the repeat states over the borrowed one is a real statement. It
/// moves the bound and outlasts the supplier.
#[test]
fn a_later_real_statement_moves_a_borrowed_bound_and_outlasts_its_supplier() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0), episode(0, 4, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
            repeat(1, 6, None, None),
            Tx::StateBound {
                node: 0,
                episode: 2,
                day: 6,
                side: Side::From,
                at: 3,
            },
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true, true]);
    assert_eq!(read(&c, 3, 2), []);
    assert_eq!(read(&c, 3, 3), [(Name, "a")]);
    // The statement beat the borrowed bound on the repeat, and Episode 0 goes.
    assert_eq!(read_erased(&c, 3, 2, 0), []);
    assert_eq!(read_erased(&c, 3, 3, 0), [(Name, "a")]);
}

/// A repeat borrows a moved bound from the Episode that moved it, and not from
/// the Episode that stated the instant before: Episode 2 moves the start from
/// day 5 to day 7 over the Version Episode 0 wrote and Episode 1 repeated, so
/// the borrowed bound of Episode 1 stays below the statement and Episode 3's
/// repeat takes day 7 from Episode 2 alone.
#[test]
fn a_repeat_borrows_a_moved_bound_from_the_episode_that_moved_it() {
    let c = case(
        vec![
            episode(0, 1, 0),
            episode(0, 3, 0),
            episode(0, 4, 0),
            episode(0, 5, 0),
        ],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
            repeat(1, 6, None, None),
            Tx::StateBound {
                node: 0,
                episode: 2,
                day: 6,
                side: Side::From,
                at: 7,
            },
            repeat(3, 8, None, None),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true, true, true]);
    let s = stored(&c);
    let of_last: Vec<usize> = s
        .bounds
        .iter()
        .filter(|b| b.tx == 3)
        .map(|b| b.episode)
        .collect();
    assert_eq!(of_last, [2]);
    // With Episode 2 erased, the start is day 5 again.
    assert_eq!(read_erased(&c, 4, 8, 2), [(Name, "a")]);
    assert_eq!(read_erased(&c, 4, 6, 2), [(Name, "a")]);
}

/// A start the repeat states and the Version does not have is stated over the
/// Version: it moves the start, and stays when Episode 0 is erased.
#[test]
fn a_start_the_repeat_states_differently_is_a_real_statement() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
            repeat(1, 6, Some(3), None),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true]);
    assert_eq!(read(&c, 2, 2), []);
    assert_eq!(read(&c, 2, 3), [(Name, "a")]);
    assert_eq!(read_erased(&c, 2, 3, 0), [(Name, "a")]);
    assert_eq!(read_erased(&c, 2, 2, 0), []);
}

/// A bound the Version cannot take is left, as an empty Valid time is.
#[test]
fn a_stated_bound_the_version_cannot_take_is_left() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), Some(9), A)]),
            // A start at the end, and an end at the start.
            repeat(1, 6, Some(9), Some(5)),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true]);
    assert_eq!(read(&c, 2, 5), [(Name, "a")]);
    assert_eq!(read(&c, 2, 9), []);
    assert_eq!(read_erased(&c, 2, 6, 0), [(Name, "a")]);
}

/// A repeat of a repeat takes its bound from the Episodes the first one took
/// it from, since the first one never stated it.
#[test]
fn a_repeat_of_a_repeat_borrows_from_the_episode_that_supplied_the_first() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
            repeat(1, 6, None, None),
            repeat(2, 6, None, None),
        ],
    );
    let s = stored(&c);
    let of_third: Vec<usize> = s
        .bounds
        .iter()
        .filter(|b| b.contribution == 2)
        .map(|b| b.episode)
        .collect();
    assert_eq!(of_third, [0]);
    // Episode 1 is erased and Episode 0 still states the start.
    assert_eq!(read_erased(&c, 3, 4, 1), []);
    // Episode 0 is erased and nothing does.
    assert_eq!(read_erased(&c, 3, 4, 0), [(Name, "a")]);
}

/// ADR-0058: a ranked merge never holds a borrowed bound. Episode 0, of
/// Authority 1, states "a" from day 5. Episode 1, of Authority 0, states "b"
/// over every day. Episode 2, of Authority 2, repeats "a". A bound Episode 0
/// stated on Episode 2's Contribution would be held, as its Authority is
/// lower, and the repeat would reach back before day 5 and outrank "b" there.
/// The bound it borrows is not held, so it does not.
#[test]
fn a_ranked_merge_never_holds_a_borrowed_bound() {
    let c = Case {
        rule: Rule::Ranked,
        ..case(
            vec![episode(0, 1, 1), episode(0, 2, 0), episode(0, 3, 2)],
            vec![
                Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
                Tx::Writes(vec![write(0, 1, None, None, &[(Name, Some("b"))])]),
                repeat(2, 6, None, None),
            ],
        )
    };
    assert_eq!(elaborate(&c).0, [true, true, true]);
    assert_eq!(read(&c, 3, 4), [(Name, "b")]);
    assert_eq!(read(&c, 3, 5), [(Name, "a")]);
    // With Episode 0 erased the repeat starts nowhere and outranks "b".
    assert_eq!(read_erased(&c, 3, 4, 0), [(Name, "a")]);
}

#[test]
fn a_repeat_with_no_version_to_repeat_or_a_retracted_episode_is_refused() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            repeat(1, 6, None, None),
            Tx::Writes(vec![write(0, 0, Some(5), Some(9), A)]),
            repeat(1, 9, None, None),
            Tx::RetractEpisode(1),
            repeat(1, 6, None, None),
        ],
    );
    assert_eq!(elaborate(&c).0, [false, true, false, true, false]);
    assert_eq!(stored(&c).contributions.len(), 1);
}

/// A case without the Episode that wrote the Version leaves a repeat nothing
/// to repeat, which is why T1b leaves out a case where another Episode
/// repeated a Version the Episode stated.
#[test]
fn a_repeat_of_a_version_an_episode_wrote_is_refused_without_that_episode() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
            repeat(1, 6, None, None),
        ],
    );
    let without = c.without_episode(0);
    assert_eq!(elaborate(&without).0, [true, false]);
}

// ---------------------------------------------------------------------------
// Edges as places (ADR-0058: only a repeat of an Edge borrows a bound).

/// Scope 0 holds Nodes 0 and 1, Episodes 0 and 1 and Edge 0 between the
/// Nodes, whose Versions are place 2. The first Episode of the Scope wrote the
/// Edge.
fn with_an_edge(sequence: Vec<Tx>) -> Case {
    Case {
        node_scopes: vec![0, 0],
        edges: vec![EdgeAt {
            scope: 0,
            source: 0,
            target: 1,
        }],
        edge_places: vec![0],
        ..case(vec![episode(0, 1, 0), episode(0, 2, 0)], sequence)
    }
}

/// The Store deletes an Edge once no row names it, so an Edge another Episode
/// wrote to remains when the Episode that wrote it is erased, with the values
/// of the one that remains.
#[test]
fn an_edge_another_episode_wrote_to_remains_when_its_writer_is_erased() {
    let c = with_an_edge(vec![Tx::Writes(vec![write(2, 1, Some(2), None, A)])]);
    let after = |er: &Erased| {
        (
            run(&c, &[], 4).steps[0].edges.clone(),
            read_at(&c, &stored(&c), er, 1, 2, 3),
        )
    };
    assert_eq!(
        after(&Erased::default()),
        (vec![true], [(Name, "a")].to_vec())
    );
    let writer_gone = Erased::default().erase_episode(0);
    assert!(edge_remains(&c, &stored(&c), &writer_gone, 0));
    assert_eq!(
        read_at(&c, &stored(&c), &writer_gone, 1, 2, 3),
        [(Name, "a")]
    );
    // With both gone, nothing names the Edge.
    let both = writer_gone.erase_episode(1);
    assert!(!edge_remains(&c, &stored(&c), &both, 0));
    assert_eq!(read_at(&c, &stored(&c), &both, 1, 2, 3), []);
}

/// An Edge no other Episode wrote to goes with the Episode that wrote it.
#[test]
fn an_edge_nothing_else_names_goes_with_its_writer() {
    let c = with_an_edge(vec![]);
    let gone = Erased::default().erase_episode(0);
    assert!(!edge_remains(&c, &stored(&c), &gone, 0));
    assert!(edge_remains(&c, &stored(&c), &Erased::default(), 0));
}

/// The finding of #630 under ranked merge. The Store creates an Edge with a
/// Contribution of `holds` of the Episode that wrote it, over all time
/// (ADR-0007). A statement of a bound the Edge leaves unknown names that
/// Contribution too, so one by an Episode of lower Authority is held whole
/// (#182), and takes effect once the writer is erased. Episode 0 of Authority
/// 1 wrote the Edge, and Episode 1 of Authority 0 writes it with no dates and
/// repeats it stating days 1 to 16.
#[test]
fn a_ranked_statement_over_an_unknown_bound_is_held_by_the_episode_that_wrote_the_edge() {
    let repeat_edge = |from, to| Tx::Restate {
        node: 2,
        episode: 1,
        day: 0,
        from,
        to,
    };
    let c = Case {
        rule: Rule::Ranked,
        ..with_an_edge(vec![
            Tx::Writes(vec![write(2, 1, None, None, A)]),
            repeat_edge(Some(1), Some(16)),
        ])
    };
    let c = Case {
        episodes: vec![episode(0, 1, 1), episode(0, 3, 0)],
        ..c
    };
    let s = stored(&c);
    let at = |er: &Erased, d| read_at(&c, &s, er, 2, 2, d);
    assert_eq!(elaborate(&c).0, [true, true]);
    assert_eq!(at(&Erased::default(), 0), [(Name, "a")]);
    assert_eq!(at(&Erased::default(), 20), [(Name, "a")]);
    let writer_gone = Erased::default().erase_episode(0);
    assert_eq!(at(&writer_gone, 0), []);
    assert_eq!(at(&writer_gone, 1), [(Name, "a")]);
    assert_eq!(at(&writer_gone, 16), []);
    // With the writer of equal Authority, the statements take effect.
    let even = Case {
        episodes: vec![episode(0, 1, 0), episode(0, 3, 0)],
        ..c.clone()
    };
    assert_eq!(
        read_at(&even, &stored(&even), &Erased::default(), 2, 2, 0),
        []
    );
    assert_eq!(
        read_at(&even, &stored(&even), &Erased::default(), 2, 2, 1),
        [(Name, "a")]
    );
}

/// A repeat stops once the start it states leaves no value at its day (#630),
/// as `restate` of the Pipeline does. Episode 0 states `[1, 7)`, and Episode 1
/// repeats it at day 1 stating days 6 to 8. The start moves the Version to day
/// 6, so nothing holds at day 1, and the end of day 8 is not stated: stating it
/// there would refuse the whole repeat. The repeat and its start stay.
#[test]
fn a_repeat_stops_when_its_start_leaves_no_value_at_its_day() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(1), Some(7), A)]),
            repeat(1, 1, Some(6), Some(8)),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true]);
    assert_eq!(read(&c, 2, 5), []);
    assert_eq!(read(&c, 2, 6), [(Name, "a")]);
    assert_eq!(read(&c, 2, 7), []);
    // The start is Episode 1's own statement, and the end it borrowed goes
    // with Episode 0.
    assert_eq!(read_erased(&c, 2, 6, 0), [(Name, "a")]);
    assert_eq!(read_erased(&c, 2, 5, 0), []);
    assert_eq!(read_erased(&c, 2, 20, 0), [(Name, "a")]);
}

/// An end the repeat states after the Version's start is stated, and one
/// before it is left, and the repeat is accepted either way.
#[test]
fn a_stated_end_is_taken_after_the_versions_start_and_left_before_it() {
    let after = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), Some(9), A)]),
            repeat(1, 6, None, Some(7)),
        ],
    );
    assert_eq!(elaborate(&after).0, [true, true]);
    assert_eq!(read(&after, 2, 6), [(Name, "a")]);
    assert_eq!(read(&after, 2, 7), []);
    let before = case(
        vec![episode(0, 1, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), Some(9), A)]),
            repeat(1, 6, None, Some(3)),
        ],
    );
    assert_eq!(elaborate(&before).0, [true, true]);
    assert_eq!(read(&before, 2, 8), [(Name, "a")]);
}

/// Each Edge place has its own creating Contribution, and is read, kept and
/// erased by its own index. Nodes 0 and 1, and Edges 0 and 1 between them,
/// which are places 2 and 3. Episode 0, of Authority 1, wrote both Edges, and
/// Episode 1, of Authority 0, writes Edge 1 with no dates and repeats it
/// stating days 1 to 16, which Episode 0's Contribution holds.
#[test]
fn each_edge_place_starts_with_its_own_holds_contribution() {
    let c = Case {
        rule: Rule::Ranked,
        episodes: vec![episode(0, 1, 1), episode(0, 3, 0)],
        node_scopes: vec![0, 0],
        edges: vec![
            EdgeAt {
                scope: 0,
                source: 0,
                target: 1,
            },
            EdgeAt {
                scope: 0,
                source: 1,
                target: 0,
            },
        ],
        edge_places: vec![0, 1],
        sequence: vec![
            Tx::Writes(vec![write(3, 1, None, None, A)]),
            Tx::Restate {
                node: 3,
                episode: 1,
                day: 0,
                from: Some(1),
                to: Some(16),
            },
        ],
    };
    assert_eq!(c.places(), 4);
    let out = run(&c, &[Erasure::Episode(0)], 20);
    assert_eq!(out.accepted, [true, true]);
    assert_eq!(out.steps[0].edges, [true, true]);
    assert_eq!(out.steps[0].reads[1][3][0], [(Name, "a")]);
    assert_eq!(out.steps[0].reads[1][2][0], []);
    // Edge 0 goes with its writer, and Edge 1 stays with Episode 1, whose
    // statements now take effect.
    assert_eq!(out.steps[1].edges, [false, true]);
    assert_eq!(out.steps[1].reads[1][3][0], []);
    assert_eq!(out.steps[1].reads[1][3][1], [(Name, "a")]);
    assert_eq!(out.steps[1].reads[1][3][16], []);
}

/// A repeat borrows only from the Episodes that state the instant for the
/// place it repeats. Episode 2 states the same day for Node 1, so it is no
/// supplier, and erasing Episode 0 leaves Node 0's start unknown.
#[test]
fn a_repeat_borrows_nothing_from_another_place() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0), episode(0, 2, 0)],
        vec![
            Tx::Writes(vec![
                write(0, 0, Some(5), None, A),
                write(1, 2, Some(5), None, A),
            ]),
            repeat(1, 6, None, None),
        ],
    );
    assert_eq!(read(&c, 2, 4), []);
    assert_eq!(read_erased(&c, 2, 4, 0), [(Name, "a")]);
}

/// A statement another statement moved supplies nothing, even where another
/// Contribution has that instant. Episode 0 states `[2, ...)`, Episode 1 moves
/// its start to day 1 and Episode 2 to day 3. Episode 3 states `[1, 3)`, so
/// the Version starts at day 1 again, by Episode 3's own bound alone. Episode
/// 4 repeats it with no date and borrows the start from Episode 3, not from
/// Episode 1, whose statement no longer holds: erasing Episode 3 leaves the
/// repeat's start unknown.
#[test]
fn a_moved_statement_on_another_contribution_supplies_nothing() {
    let state_start = |episode, at| Tx::StateBound {
        node: 0,
        episode,
        day: 5,
        side: Side::From,
        at,
    };
    let c = case(
        (1..=5).map(|r| episode(0, r, 0)).collect(),
        vec![
            Tx::Writes(vec![write(0, 0, Some(2), None, A)]),
            state_start(1, 1),
            state_start(2, 3),
            Tx::Writes(vec![write(0, 3, Some(1), Some(3), A)]),
            repeat(4, 5, None, None),
        ],
    );
    assert_eq!(elaborate(&c).0, [true; 5]);
    assert_eq!(read(&c, 5, 0), []);
    assert_eq!(read(&c, 5, 1), [(Name, "a")]);
    assert_eq!(read_erased(&c, 5, 0, 3), [(Name, "a")]);
}

fn retract(node: usize, episode: usize, day: Day) -> Tx {
    Tx::Retract { node, episode, day }
}

/// Episode 0 states a name over days 2 to 5, Episode 1 another from day 8,
/// and Episode 2 retracts the first.
fn retracted() -> Case {
    case(
        vec![episode(0, 1, 0), episode(0, 2, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(2), Some(5), A)]),
            Tx::Writes(vec![write(0, 1, Some(8), None, B)]),
            retract(0, 2, 3),
        ],
    )
}

/// A Retraction nulls its Version's values over the Version's Valid time,
/// which it borrows. With the only Episode that cited the Version erased or
/// retracted, it counts for nothing, so it does not spread over the other
/// name (ADR-0058).
#[test]
fn a_retraction_with_nothing_left_to_retract_counts_for_nothing() {
    let c = retracted();
    assert_eq!(elaborate(&c).0, [true; 3]);
    assert_eq!(read(&c, 3, 3), []);
    assert_eq!(read(&c, 3, 9), [(Name, "b")]);
    assert_eq!(read_erased(&c, 3, 3, 0), []);
    assert_eq!(read_erased(&c, 3, 9, 0), [(Name, "b")]);
    let undone = Case {
        sequence: [c.sequence.clone(), vec![Tx::RetractEpisode(0)]].concat(),
        ..c
    };
    assert_eq!(read(&undone, 4, 3), []);
    assert_eq!(read(&undone, 4, 9), [(Name, "b")]);
}

/// Each bound is borrowed from the Episode that stated it. Episode 0 states
/// the start and Episode 1, whose name starts where the retracted Version
/// ends, the end. Erasing Episode 1 leaves the Retraction from day 2 on.
#[test]
fn a_retraction_borrows_each_bound_from_the_episode_that_stated_it() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(2), None, A)]),
            Tx::Writes(vec![write(0, 1, Some(8), None, B)]),
            retract(0, 2, 3),
        ],
    );
    let borrowed: Vec<(usize, Side, Day)> = stored(&c)
        .bounds
        .iter()
        .filter(|b| b.borrowed)
        .map(|b| (b.episode, b.side, b.at))
        .collect();
    assert_eq!(borrowed, [(0, Side::From, 2), (1, Side::To, 8)]);
    // While every Episode stands, it ends where the other name starts.
    assert_eq!(read(&c, 3, 7), []);
    assert_eq!(read(&c, 3, 8), [(Name, "b")]);
    assert_eq!(read_erased(&c, 3, 9, 1), []);
}

/// Two Episodes cite the retracted Version. The Retraction stands while either
/// remains, which a third name written over its days shows.
#[test]
fn a_retraction_stands_while_either_episode_that_cited_the_version_remains() {
    let c = case(
        (1..=4).map(|r| episode(0, r, 0)).collect(),
        vec![
            Tx::Writes(vec![write(0, 1, Some(2), Some(5), A)]),
            Tx::Writes(vec![write(0, 2, Some(2), Some(5), A)]),
            retract(0, 3, 3),
            Tx::Writes(vec![write(0, 0, Some(2), Some(5), B)]),
        ],
    );
    assert_eq!(read(&c, 4, 3), []);
    assert_eq!(read_erased(&c, 4, 3, 1), []);
    assert_eq!(read_erased(&c, 4, 3, 2), []);
    let both = Erased::default().erase_episode(1).erase_episode(2);
    assert_eq!(read_at(&c, &stored(&c), &both, 4, 0, 3), [(Name, "b")]);
}

/// The Store refuses a Retraction where no Version holds, and one that cites a
/// retracted Episode (ADR-0028).
#[test]
fn a_retraction_needs_a_version_and_an_episode_that_is_not_retracted() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(2), Some(5), A)]),
            retract(0, 1, 5),
            Tx::RetractEpisode(1),
            retract(0, 1, 3),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, false, true, false]);
}

/// A Retraction of an Edge's Version nulls `holds` too. The Episode that
/// wrote the Edge stated `holds` over all time, so it cites every Version of
/// the Edge. With Episode 1, which stated the retracted Version, erased, the
/// Retraction's borrowed bounds go and it still stands, for the writer: it
/// covers all time, and the Edge no longer holds where Episode 0 stated a
/// name from day 8.
#[test]
fn a_retraction_of_an_edge_version_stands_while_the_writer_cites_it() {
    let c = Case {
        episodes: vec![episode(0, 1, 0), episode(0, 2, 0), episode(0, 3, 0)],
        ..with_an_edge(vec![
            Tx::Writes(vec![write(2, 1, Some(2), Some(5), A)]),
            Tx::Writes(vec![write(2, 0, Some(8), None, B)]),
            retract(2, 2, 3),
        ])
    };
    assert_eq!(elaborate(&c).0, [true; 3]);
    let s = stored(&c);
    let holds_nulls = s
        .contributions
        .iter()
        .filter(|x| x.property == Property::Holds && x.value.is_none())
        .count();
    assert_eq!(holds_nulls, 1);
    let none = Erased::default();
    assert_eq!(read_at(&c, &s, &none, 3, 2, 3), []);
    assert_eq!(read_at(&c, &s, &none, 3, 2, 9), [(Name, "b")]);
    let gone = none.erase_episode(1);
    assert_eq!(read_at(&c, &s, &gone, 3, 2, 9), []);
}

/// An End of validity of an Edge states a null of `holds` alone (ADR-0007),
/// and the Edge's values go with it.
#[test]
fn an_end_of_validity_of_an_edge_nulls_holds_alone() {
    let c = with_an_edge(vec![
        Tx::Writes(vec![write(2, 1, Some(2), None, A)]),
        Tx::EndValidity {
            node: 2,
            episode: 1,
            at: 5,
        },
    ]);
    assert_eq!(elaborate(&c).0, [true, true]);
    let s = stored(&c);
    let nulls: Vec<Property> = s
        .contributions
        .iter()
        .filter(|x| x.value.is_none())
        .map(|x| x.property)
        .collect();
    assert_eq!(nulls, [Property::Holds]);
    assert_eq!(read_at(&c, &s, &Erased::default(), 2, 2, 4), [(Name, "a")]);
    assert_eq!(read_at(&c, &s, &Erased::default(), 2, 2, 5), []);
}

/// A Retraction records the Episodes that cite its Version on any of its days,
/// not only on the day it names. Episodes 0 and 1 state one name over periods
/// that meet, so one Version holds it and cites both, with a start and without.
#[test]
fn a_retraction_records_the_episodes_on_every_day_of_its_version() {
    for (from, day) in [(Some(2), 3), (None, 7)] {
        let c = case(
            vec![episode(0, 1, 0), episode(0, 2, 0), episode(0, 3, 0)],
            vec![
                Tx::Writes(vec![write(0, 0, from, Some(5), A)]),
                Tx::Writes(vec![write(0, 1, Some(5), Some(10), A)]),
                retract(0, 2, day),
            ],
        );
        let cited: Vec<usize> = stored(&c).retracted_versions[0].1.iter().copied().collect();
        assert_eq!(cited, [0, 1], "from {from:?}");
    }
}

/// The Version that starts where the retracted one ends is not part of it,
/// though it states the same name.
#[test]
fn a_retraction_records_nothing_of_the_version_that_follows() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 2, 0), episode(0, 3, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(2), Some(5), A)]),
            Tx::Writes(vec![write(
                0,
                1,
                Some(5),
                Some(10),
                &[(Name, Some("a")), (Aliases, Some("x"))],
            )]),
            retract(0, 2, 3),
        ],
    );
    let cited: Vec<usize> = stored(&c).retracted_versions[0].1.iter().copied().collect();
    assert_eq!(cited, [0]);
}

/// How a third Episode states "from day 5" of a Version whose start was
/// borrowed: by a statement of the start, which changes no bound, by a write,
/// or by a repeat that states it.
fn stated_again() -> [Tx; 3] {
    [
        Tx::StateBound {
            node: 0,
            episode: 2,
            day: 6,
            side: Side::From,
            at: 5,
        },
        Tx::Writes(vec![write(0, 2, Some(5), None, A)]),
        repeat(2, 6, Some(5), None),
    ]
}

/// #626: an Episode that states a borrowed instant supplies it, so the start
/// stays while Episode 0 or Episode 2 remains.
#[test]
fn a_later_statement_of_a_borrowed_start_supplies_it() {
    for again in stated_again() {
        let c = case(
            vec![episode(0, 1, 0), episode(0, 3, 0), episode(0, 4, 0)],
            vec![
                Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
                repeat(1, 6, None, None),
                again.clone(),
            ],
        );
        assert_eq!(elaborate(&c).0, [true, true, true]);
        assert_eq!(read_erased(&c, 3, 4, 0), [], "{again:?}");
        assert_eq!(read_erased(&c, 3, 5, 0), [(Name, "a")], "{again:?}");
        let both = Erased::default().erase_episode(0).erase_episode(2);
        assert_eq!(
            read_at(&c, &stored(&c), &both, 3, 0, 0),
            [(Name, "a")],
            "{again:?}"
        );
    }
}

/// An Episode that states the instant once its supplier is retracted supplies
/// nothing, as after an Erasure of the supplier: nothing is borrowed there.
#[test]
fn a_statement_after_the_supplier_is_retracted_adds_no_supplier() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0), episode(0, 4, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
            repeat(1, 6, None, None),
            Tx::RetractEpisode(0),
            Tx::Writes(vec![write(0, 2, Some(5), None, A)]),
        ],
    );
    let s = stored(&c);
    assert!(!s.bounds.iter().any(|b| b.episode == 2));
    assert_eq!(read(&c, 4, 0), [(Name, "a")]);
}

/// A statement that moves a borrowed start to day 4 states day 4 and not day
/// 5, so with it retracted the start is borrowed from Episode 0 alone. A
/// retracted Episode states nothing either.
#[test]
fn a_statement_that_moves_a_borrowed_bound_supplies_nothing_at_the_old_instant() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0), episode(0, 4, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
            repeat(1, 6, None, None),
            Tx::StateBound {
                node: 0,
                episode: 2,
                day: 6,
                side: Side::From,
                at: 4,
            },
            Tx::RetractEpisode(2),
        ],
    );
    assert_eq!(read(&c, 4, 4), []);
    assert_eq!(read_erased(&c, 4, 0, 0), [(Name, "a")]);

    let retracted = case(
        vec![episode(0, 1, 0), episode(0, 3, 0), episode(0, 4, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(5), None, A)]),
            repeat(1, 6, None, None),
            Tx::RetractEpisode(2),
            Tx::StateBound {
                node: 0,
                episode: 2,
                day: 6,
                side: Side::From,
                at: 5,
            },
        ],
    );
    assert_eq!(elaborate(&retracted).0, [true, true, true, true]);
    assert!(!stored(&retracted).bounds.iter().any(|b| b.episode == 2));
}

/// An End of validity at a borrowed instant supplies it. Episode 1 repeats a
/// Version from day 2 to day 8 and borrows its end, an older Episode takes the
/// value on to day 12, and Episode 2 ends it at day 8. So Episode 1's part
/// still ends then with Episode 0 erased.
#[test]
fn an_end_of_validity_at_a_borrowed_end_supplies_it() {
    let c = case(
        vec![
            episode(0, 2, 0),
            episode(0, 4, 0),
            episode(0, 3, 0),
            episode(0, 1, 0),
        ],
        vec![
            Tx::Writes(vec![write(0, 0, Some(2), Some(8), A)]),
            repeat(1, 3, None, None),
            Tx::Writes(vec![write(0, 3, Some(7), Some(12), A)]),
            Tx::EndValidity {
                node: 0,
                episode: 2,
                at: 8,
            },
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true, true, true]);
    assert_eq!(read_erased(&c, 4, 7, 0), [(Name, "a")]);
    assert_eq!(read_erased(&c, 4, 9, 0), []);
    let both = Erased::default().erase_episode(0).erase_episode(2);
    assert_eq!(read_at(&c, &stored(&c), &both, 4, 0, 9), [(Name, "a")]);
}

/// An Episode that states both borrowed bounds of a Contribution supplies
/// each, its start and its end apart.
#[test]
fn an_episode_that_states_both_borrowed_bounds_supplies_each() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0), episode(0, 4, 0)],
        vec![
            Tx::Writes(vec![write(0, 0, Some(2), Some(8), A)]),
            repeat(1, 6, None, None),
            Tx::Writes(vec![write(0, 2, Some(2), Some(8), &[(Aliases, Some("x"))])]),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true, true]);
    assert_eq!(read_erased(&c, 3, 7, 0), [(Name, "a"), (Aliases, "x")]);
    assert_eq!(read_erased(&c, 3, 1, 0), []);
    assert_eq!(read_erased(&c, 3, 9, 0), []);
}

/// A repeat borrows its start on each of its Contributions, and an Episode that
/// states the instant later supplies every one of them, also those of a
/// property it does not state itself. So with Episode 0 erased, neither the
/// name nor the aliases of the repeat start before day 5.
#[test]
fn a_later_statement_supplies_each_contribution_that_borrows_the_instant() {
    let c = case(
        vec![episode(0, 1, 0), episode(0, 3, 0), episode(0, 4, 0)],
        vec![
            Tx::Writes(vec![write(
                0,
                0,
                Some(5),
                None,
                &[(Name, Some("a")), (Aliases, Some("x"))],
            )]),
            repeat(1, 6, None, None),
            Tx::Writes(vec![write(0, 2, Some(5), None, A)]),
        ],
    );
    assert_eq!(elaborate(&c).0, [true, true, true]);
    assert_eq!(read_erased(&c, 3, 5, 0), [(Name, "a"), (Aliases, "x")]);
    assert_eq!(read_erased(&c, 3, 4, 0), []);
}

// A statement that would leave a Contribution with no Valid time, given the
// statements taken above it, is skipped and its group is held whole
// (ADR-0008, #577).

fn state_start(episode: usize, day: Day, at: Day) -> Tx {
    Tx::StateBound {
        node: 0,
        episode,
        day,
        side: Side::From,
        at,
    }
}

fn gold(from: Day, to: Day) -> Tx {
    Tx::Writes(vec![write(
        0,
        0,
        Some(from),
        Some(to),
        &[(Name, Some("gold"))],
    )])
}

/// The days of `0..24` on which Node 0 reads a value after the whole sequence.
fn held_days(c: &Case, er: &Erased) -> Vec<Day> {
    let s = stored(c);
    (0..24)
        .filter(|&d| !read_at(c, &s, er, c.sequence.len(), 0, d).is_empty())
        .collect()
}

/// The first sequence of #577. M (Authority 2) ends the Version at day 3, held
/// because H's Alias outranks it, and N (Authority 3) starts it at day 4.
/// Retracting or erasing H releases M's statement, which would end gold before
/// it starts. N outranks M, so M's group stays held.
#[test]
fn a_released_statement_that_would_leave_no_valid_time_stays_held() {
    let mut c = ranked(
        vec![
            episode(0, 1, 0),
            episode(0, 1, 3), // H
            episode(0, 1, 2), // M
            episode(0, 1, 3), // N
        ],
        vec![
            gold(1, 7),
            Tx::Writes(vec![write(0, 1, Some(1), Some(7), &[(Aliases, Some("x"))])]),
            state_end(2, 2, 3),
            state_start(3, 2, 4),
        ],
    );
    assert_eq!(
        held_days(&c, &Erased::default().erase_episode(1)),
        [4, 5, 6]
    );
    c.sequence.push(Tx::RetractEpisode(1));
    assert_eq!(elaborate(&c).0, [true; 5]);
    assert_eq!(held_days(&c, &Erased::default()), [4, 5, 6]);
    let s = stored(&c);
    assert!(group_held(&c, &s, &Erased::default(), 5, 2, 0), "M is held");
}

/// The second sequence of #577, of bound statements alone. H (Authority 5)
/// ends gold at day 8 under ranked merge. Under latest-wins X moves the end to
/// 15 and Y states a start of 10. Z's ranked statement then orders the end by
/// Authority, so H's day 8 comes back. Ranked merge orders H's group and not
/// Y's, which recorded latest-wins, so Y's group is held, whether Y has less
/// Authority than H or more.
#[test]
fn a_statement_that_would_leave_no_valid_time_is_skipped_under_the_rule_it_recorded() {
    for (h, y) in [(5, 0), (1, 5)] {
        let c = case(
            vec![
                episode(0, 1, 0),
                episode(0, 1, h), // H
                episode(0, 1, 0), // X
                episode(0, 1, y), // Y
                episode(0, 1, 0), // Z
            ],
            vec![
                gold(1, 20),
                Tx::SetRule(Rule::Ranked),
                state_end(1, 5, 8),
                Tx::SetRule(Rule::LatestWins),
                state_end(2, 5, 15),
                state_start(3, 5, 10),
                Tx::SetRule(Rule::Ranked),
                state_end(4, 12, 14),
            ],
        );
        assert_eq!(elaborate(&c).0, [true; 8], "{h} {y}");
        let days = held_days(&c, &Erased::default());
        assert_eq!(days, [1, 2, 3, 4, 5, 6, 7], "{h} {y}");
        let s = stored(&c);
        assert!(
            group_held(&c, &s, &Erased::default(), 8, 5, 0),
            "{h} {y}: Y is held"
        );
    }
}

/// Latest-wins ignores Authority when it orders two statements across bounds.
/// A (Authority 9) ends gold at day 8, B moves the end to 15 and C states a
/// start of 10. Retracting B leaves A's end before C's start: C was recorded
/// later, so A is skipped.
#[test]
fn between_latest_wins_statements_the_later_one_is_kept() {
    let c = case(
        vec![
            episode(0, 1, 0),
            episode(0, 1, 9), // A
            episode(0, 1, 0), // B
            episode(0, 1, 0), // C
        ],
        vec![
            gold(1, 20),
            state_end(1, 5, 8),
            state_end(2, 5, 15),
            state_start(3, 12, 10),
            Tx::RetractEpisode(2),
        ],
    );
    assert_eq!(elaborate(&c).0, [true; 5]);
    let days: Vec<Day> = (10..20).collect();
    assert_eq!(held_days(&c, &Erased::default()), days);
}

/// S (Authority 3) starts gold at day 16, past its own end of 14, which only
/// A's end of 20 allows. Retracting A leaves T's end of 6, which S outranks.
/// Skipping T does not save S: no statement is left that could, so S is the
/// one held and T is taken.
#[test]
fn a_statement_no_other_can_save_is_held_and_the_one_it_outranked_is_taken() {
    let c = ranked(
        vec![
            episode(0, 1, 0),
            episode(0, 1, 1), // T
            episode(0, 1, 2), // A
            episode(0, 1, 3), // S
        ],
        vec![
            gold(1, 14),
            state_end(1, 5, 6),
            state_end(2, 5, 20),
            state_start(3, 5, 16),
            Tx::RetractEpisode(2),
        ],
    );
    assert_eq!(elaborate(&c).0, [true; 5]);
    assert_eq!(held_days(&c, &Erased::default()), [1, 2, 3, 4, 5]);
    let s = stored(&c);
    let none = Erased::default();
    assert!(group_held(&c, &s, &none, 5, 3, 0), "S is held");
    assert!(!group_held(&c, &s, &none, 5, 1, 0), "T is taken");
}

/// Of two statements that each stand alone, the one no statement could save is
/// held first. A moves the boundary of gold and platinum from day 8 to 4, and B
/// to 10. C starts gold at 9, which only B's end allows, so retracting B leaves
/// C held. D then ends platinum at 5. While A is skipped below C, that lies
/// before platinum's own start too, but A's day 4 would save D. So C is held, A
/// comes back and D is taken, under either rule.
#[test]
fn a_statement_another_could_save_is_not_held_before_one_none_could() {
    for rule in [Rule::LatestWins, Rule::Ranked] {
        let platinum = write(0, 0, Some(8), Some(12), &[(Name, Some("platinum"))]);
        let mut c = case(
            vec![episode(0, 1, 0); 5],
            vec![
                gold(1, 8),
                Tx::Writes(vec![platinum]),
                state_end(1, 2, 4),
                state_end(2, 2, 10),
                state_start(3, 2, 9),
                Tx::RetractEpisode(2),
                state_end(4, 5, 5),
            ],
        );
        c.rule = rule;
        assert_eq!(elaborate(&c).0, [true; 7], "{rule:?}");
        assert_eq!(
            held_days(&c, &Erased::default()),
            [1, 2, 3, 4],
            "{rule:?}: gold to day 4, platinum over day 4"
        );
        let s = stored(&c);
        let none = Erased::default();
        assert!(group_held(&c, &s, &none, 7, 4, 0), "{rule:?}: C is held");
        assert!(!group_held(&c, &s, &none, 7, 6, 0), "{rule:?}: D is taken");
    }
}

/// What counts as a statement that could save another, and which group goes
/// first: the cases of `what_could_save_a_statement_that_stands_alone` in
/// `crates/gnomon/tests/ranked_merge.rs`, which says what each is there for.
/// Episode `i` makes the statement of step `i`, counted from 1.
#[test]
fn what_could_save_a_statement_that_stands_alone() {
    let (end, start) = (state_end, state_start);
    let cases = [
        (
            Rule::Ranked,
            [(2, 16), (16, 24)],
            4,
            vec![
                end(1, 4, 18),
                end(2, 4, 8),
                end(3, 4, 22),
                start(4, 4, 18),
                start(5, 20, 20),
                Tx::RetractEpisode(3),
                end(7, 15, 22),
                end(8, 9, 10),
            ],
            2..10,
        ),
        (
            Rule::Ranked,
            [(16, 30), (8, 16)],
            4,
            vec![
                start(1, 27, 14),
                start(2, 27, 24),
                start(3, 27, 10),
                end(4, 27, 14),
                end(5, 11, 12),
                Tx::RetractEpisode(3),
                start(7, 16, 10),
                start(8, 22, 22),
            ],
            22..30,
        ),
        (
            Rule::Ranked,
            [(2, 16), (16, 21)],
            2,
            vec![
                end(1, 3, 8),
                end(2, 17, 28),
                end(3, 27, 10),
                end(4, 3, 22),
                start(5, 3, 18),
                Tx::RetractEpisode(2),
            ],
            2..10,
        ),
        (
            Rule::LatestWins,
            [(2, 16), (16, 24)],
            0,
            vec![
                end(1, 5, 6),
                end(2, 4, 22),
                end(3, 4, 18),
                start(4, 4, 16),
                end(5, 20, 22),
                Tx::RetractEpisode(3),
                end(7, 8, 9),
            ],
            2..9,
        ),
    ];
    for (i, (rule, [gold_over, platinum], high, steps, expected)) in cases.into_iter().enumerate() {
        let (from, to) = platinum;
        let write = write(0, 0, Some(from), Some(to), &[(Name, Some("platinum"))]);
        let mut sequence = vec![gold(gold_over.0, gold_over.1), Tx::Writes(vec![write])];
        sequence.extend(steps);
        let mut episodes = vec![episode(0, 1, 0); 9];
        // Case 4 raises no Episode: under latest-wins 0 names the writer.
        episodes[high].authority = i64::from(high > 0);
        let mut c = case(episodes, sequence);
        c.rule = rule;
        let s = stored(&c);
        assert!(elaborate(&c).0.iter().all(|&a| a), "case {}", i + 1);
        let none = Erased::default();
        let days: Vec<Day> = (0..32)
            .filter(|&d| !read_at(&c, &s, &none, c.sequence.len(), 0, d).is_empty())
            .collect();
        assert_eq!(days, expected.collect::<Vec<Day>>(), "case {}", i + 1);
    }
}

/// An End of validity at day 5 borrows day 14, where platinum starts, as its
/// end. A later statement moves day 14 to day 18, and another moves day 5 to
/// day 16. Retracting the Episode of the first brings the borrowed day back, so
/// the second stays held. Retracting the one supplier of day 14 leaves the
/// ending with no end, and the second takes effect (#577).
#[test]
fn a_released_statement_that_would_cross_a_borrowed_bound_stays_held() {
    let states = |moved: Vec<Tx>| {
        let mut sequence = vec![
            Tx::Writes(vec![write(0, 0, Some(1), None, &[(Name, Some("gold"))])]),
            Tx::Writes(vec![write(
                0,
                1,
                Some(14),
                None,
                &[(Name, Some("platinum"))],
            )]),
            Tx::EndValidity {
                node: 0,
                episode: 2,
                at: 5,
            },
            state_start(3, 15, 18),
            state_end(4, 2, 16),
        ];
        sequence.extend(moved);
        ranked((0..5).map(|r| episode(0, r, 0)).collect(), sequence)
    };
    for (retracted, held) in [
        (vec![], (1..16).chain(18..24).collect::<Vec<_>>()),
        (vec![Tx::RetractEpisode(3)], (1..5).chain(14..24).collect()),
        (
            vec![Tx::RetractEpisode(3), Tx::RetractEpisode(1)],
            (1..16).collect(),
        ),
    ] {
        let c = states(retracted);
        assert!(elaborate(&c).0.iter().all(|&accepted| accepted));
        assert_eq!(held_days(&c, &Erased::default()), held);
    }
}
