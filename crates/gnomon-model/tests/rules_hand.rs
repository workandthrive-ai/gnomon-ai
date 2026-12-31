//! PROTOTYPE. The finer-date rules of #728 and the cases the random histories
//! turned up, each read by the merge and the separate model.

#![allow(clippy::unwrap_used)]

use gnomon_model::rules::*;

fn date(day: Day, precision: Precision) -> Option<Date> {
    Some(Date {
        at: At::new(day, precision),
        from_reference: false,
    })
}

fn month(day: Day) -> Option<Date> {
    date(day, Precision::Month)
}

fn exact(day: Day) -> Option<Date> {
    date(day, Precision::Day)
}

fn said(episode: usize, value: Value, from: Option<Date>, to: Option<Date>) -> Op {
    Op::Contribute {
        place: 0,
        episode,
        values: vec![(Property::Name, value)],
        from,
        to,
    }
}

fn world(authorities: &[i64]) -> World {
    World {
        episodes: authorities
            .iter()
            .enumerate()
            .map(|(i, &authority)| Episode {
                reference: 20 + i as Day,
                authority,
            })
            .collect(),
        nodes: 1,
        places: 3,
    }
}

/// Stores the calls, then prints the runs of each place that reads something.
fn show(title: &str, w: &World, ops: &[Op], erased: &[usize]) {
    let (mut log, mut gone) = (vec![], Gone::default());
    for (t, op) in ops.iter().enumerate() {
        let new = merge::store(w, &log, &gone, t, op);
        assert_eq!(new, model::store(w, &log, &gone, t, op), "{title}");
        match new {
            Some(new) => log.extend(new),
            None => println!("  refused: {op:?}"),
        }
    }
    gone.erased = erased.to_vec();
    let reads = merge::read(w, &log, &gone, ops.len());
    assert_eq!(reads, model::read(w, &log, &gone, ops.len()), "{title}");
    let mut line = format!("{title}:");
    for (place, props) in reads.iter().enumerate() {
        for p in [Property::Name, Property::Title] {
            let mut last = None;
            for cell in &props[p as usize] {
                if *cell != last
                    && let Some(c) = cell
                {
                    let end = |a: Option<At>| {
                        a.map_or("open".into(), |a| format!("{} {:?}", a.day, a.precision))
                    };
                    line += &format!(
                        "\n    place {place} {:?} = {} from {} to {}",
                        p,
                        c.value,
                        end(c.from),
                        end(c.to)
                    );
                }
                last = *cell;
            }
        }
    }
    println!("{line}");
}

#[test]
fn hand_cases() {
    // Month 8 is days 8..16. Day 14 lies in it.
    let w = world(&[0, 0, 0]);
    let coarse = said(0, "a", month(8), None);
    let fine = said(1, "a", exact(14), None);
    show("1 month then day", &w, &[coarse.clone(), fine.clone()], &[]);
    show("2 day then month", &w, &[fine.clone(), coarse.clone()], &[]);
    show("3 erase the day", &w, &[coarse.clone(), fine.clone()], &[1]);
    let undated = Op::Contribute {
        place: 0,
        episode: 1,
        values: vec![(Property::Name, "a")],
        from: Some(Date {
            at: At::new(14, Precision::Day),
            from_reference: true,
        }),
        to: None,
    };
    show(
        "4 a date from the Reference time narrows nothing",
        &w,
        &[coarse.clone(), undated],
        &[],
    );
    show(
        "5 lower Authority narrows nothing",
        &world(&[1, 0, 0]),
        &[coarse.clone(), fine.clone()],
        &[],
    );
    let correct = Op::Correct {
        place: 0,
        episode: 2,
        day: 20,
        values: vec![(Property::Name, "a")],
        from: month(8),
        to: None,
    };
    show(
        "6 a Correction that states the month takes the day back",
        &w,
        &[coarse.clone(), fine.clone(), correct],
        &[],
    );
    show(
        "7 two days in one month, the earlier said last",
        &w,
        &[
            coarse.clone(),
            said(1, "a", exact(14), None),
            said(2, "a", exact(10), None),
        ],
        &[],
    );
    show(
        "8 a later stint's end narrows an earlier one and closes the gap",
        &w,
        &[
            said(0, "a", exact(1), month(8)),
            said(1, "a", exact(11), exact(14)),
        ],
        &[],
    );
    // An Edge, then the Edge that replaced it, then the newer one retracted.
    let edge = |place, episode, from| Op::Contribute {
        place,
        episode,
        values: vec![(Property::Name, "works at")],
        from,
        to: None,
    };
    show(
        "9 a retracted newer Edge still ends the older one",
        &w,
        &[
            edge(1, 0, exact(2)),
            edge(2, 1, exact(14)),
            Op::Replace {
                older: 1,
                newer: 2,
                episode: 1,
            },
            Op::Retract {
                place: 2,
                episode: 2,
                day: 20,
                properties: vec![Property::Holds],
            },
        ],
        &[],
    );
}
