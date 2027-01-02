//! What the cases reach about a repeat whose dates come from Statements that
//! something rejects after it. A Contribution is worked out with only the
//! rejections stored before it ("Step 4"). Each count works out the dates that
//! one Contribution would have if it used some later rejections too, and asks
//! whether belief with those dates differs.

use super::*;

/// What a history reaches about the repeats of a place, each by name.
pub(super) fn rules(history: &History, place: Place) -> [(&'static str, bool); 7] {
    let mut reached = [false; 7];
    let counted = |s: &&Statement| s.place == place && counts_now(history, s);
    for x in history.statements.iter().filter(counted) {
        let Body::Contribution {
            property,
            value,
            from,
            to,
        } = &x.body
        else {
            continue;
        };
        if from.is_some() && to.is_some() {
            continue;
        }
        let repeat = Repeat {
            history,
            x,
            property,
        };
        let now = repeat.dates(history);
        // Stated, the dates that it takes can narrow another date. Then they do
        // not tell what other dates would do.
        if believed(&taking(history, x.id, &now), place) != believed(history, place) {
            continue;
        }
        let is_source = |id: &StatementId| {
            history.statements.iter().any(|s| {
                s.id == *id
                    && order(s) < order(x)
                    && matches!(
                        &s.body,
                        Body::Contribution { property: of, value: says, .. }
                        | Body::Correction { property: of, value: says, .. }
                            if of == property && says == value
                    )
            })
        };
        let of_source = |s: &Statement| named(&s.body).iter().any(is_source);
        let changes_if = |told: &dyn Fn(&Statement) -> bool| {
            repeat.differs(&now, &repeat.dates(&told_before(history, x.id, told)))
        };
        let found = [
            changes_if(&|s| is_correction(s) && of_source(s)),
            changes_if(&|s| !is_correction(s) && of_source(s)),
            repeat.looks_at(&now, |s| matches!(s.body, Body::End { .. })),
            repeat.looks_at(&now, |s| matches!(s.body, Body::Replacement { .. })),
            *property != Property::Holds && repeat.looks_at(&now, ends_the_edge),
            *property != Property::Holds && changes_if(&|s| of_holds(history, s)),
            {
                // They mark dates, and reject nothing.
                let marked = told_before(&rejecting_nothing(history, x), x.id, is_correction);
                let dates = repeat.dates(&marked);
                dates != now
                    && believed(&taking(history, x.id, &dates), place) != believed(history, place)
            },
        ];
        for (reached, found) in reached.iter_mut().zip(found) {
            *reached |= found;
        }
    }
    let names = [
        "a repeat keeps the dates of a source that is corrected later",
        "a repeat keeps the dates of a source that is retracted later",
        "a repeat looks at an End that a later rejection moves",
        "a repeat looks at a Replacement that a later rejection moves",
        "a repeat looks at an ending of its Edge that a later rejection moves",
        "a repeat looks at when its Edge held before a later rejection",
        "a later Correction would mark a date that a repeat takes",
    ];
    let mut named = names.into_iter().zip(reached);
    std::array::from_fn(|_| named.next().expect("one for each name"))
}

/// A Contribution with an open side.
struct Repeat<'a> {
    history: &'a History,
    x: &'a Statement,
    property: &'a Property,
}

impl Repeat<'_> {
    /// Its dates after step 4 in a history that has it.
    fn dates(&self, history: &History) -> Run {
        cut_to(history, self.x.place, self.property, self.x.id, None)
    }

    /// Whether belief has other readings when it has these dates.
    fn differs(&self, now: &Run, dates: &Run) -> bool {
        starts(dates) != starts(now)
            && changes(&taking(self.history, self.x.id, dates), self.x.place)
                != changes(self.history, self.x.place)
    }

    /// Whether belief has other readings when it looks at the Ends or the
    /// Replacements before it with their dates in belief, and not with those
    /// that they had when it was stored.
    fn looks_at(&self, now: &Run, kind: impl Fn(&Statement) -> bool) -> bool {
        let Repeat {
            history,
            x,
            property,
        } = self;
        let authority = |s: &Statement| history.episodes[&s.episode].authority;
        let (mut then, mut in_belief) = ((*history).clone(), (*history).clone());
        let mut moved = false;
        for s in &history.statements {
            let of = match &s.body {
                Body::End { property, .. } => property,
                Body::Replacement { .. } => &Property::Holds,
                _ => continue,
            };
            let in_the_base = s.place == x.place
                && (of == *property || *of == Property::Holds)
                && counts_now(history, s)
                && order(s) < order(x)
                && authority(s) >= authority(x);
            if !in_the_base || !kind(s) {
                continue;
            }
            let was = lasts(history, s, of, |r| order(r) < order(x));
            let is = lasts(history, s, of, |_| true);
            if was == is {
                continue;
            }
            moved = true;
            stand_in(&mut then, s, of, property, was);
            stand_in(&mut in_belief, s, of, property, is);
        }
        moved
            && starts(&self.dates(&then)) == starts(now)
            && self.differs(now, &self.dates(&in_belief))
    }
}

fn starts(run: &Run) -> [Option<Instant>; 2] {
    [run.from, run.to].map(|date| date.map(Period::start))
}

fn is_correction(s: &Statement) -> bool {
    matches!(s.body, Body::Correction { .. })
}

/// Whether it is a Replacement, or an End of whether an Edge holds.
fn ends_the_edge(s: &Statement) -> bool {
    match &s.body {
        Body::End { property, .. } => *property == Property::Holds,
        body => matches!(body, Body::Replacement { .. }),
    }
}

/// Whether a Correction or a Retraction rejects a statement of whether an Edge
/// holds.
fn of_holds(history: &History, s: &Statement) -> bool {
    match &s.body {
        Body::Correction { property, .. } => *property == Property::Holds,
        body => named(body).iter().any(|id| {
            history.statements.iter().any(|s| {
                s.id == *id
                    && matches!(
                        &s.body,
                        Body::Contribution { property, .. } | Body::Correction { property, .. }
                            if *property == Property::Holds
                    )
            })
        }),
    }
}

/// The history in which what is stored after `x` rejects nothing.
fn rejecting_nothing(history: &History, x: &Statement) -> History {
    without_rejections(history, |s| order(s) > order(x))
}

fn without_rejections(history: &History, of: impl Fn(&Statement) -> bool) -> History {
    let mut history = history.clone();
    for s in history.statements.iter_mut().filter(|s| of(s)) {
        match &mut s.body {
            Body::Correction { replaces, .. } => replaces.clear(),
            Body::Retraction { targets } => targets.clear(),
            _ => {}
        }
    }
    history
}

/// The history in which each Correction and Retraction after this statement that
/// `told` picks is also stored just before it. Such a Correction is itself
/// retracted there, so it gives no value and still rejects and marks dates.
fn told_before(history: &History, at: StatementId, told: impl Fn(&Statement) -> bool) -> History {
    // No ID that is drawn has this bit, which is the highest of a number.
    let again = |id: StatementId| StatementId(id.0 | 1);
    let mut numbered = history.clone();
    numbered.statements.sort_by_key(order);
    let here = numbered.statements.iter().position(|s| s.id == at);
    let here = here.expect("it is in the history");
    for (number, s) in (1u64..).zip(&mut numbered.statements) {
        (s.number, s.position) = (3 * number, 0);
    }
    let number = numbered.statements[here].number;
    let (before, after) = numbered.statements.split_at(here);
    let before: BTreeSet<StatementId> = before.iter().map(|s| s.id).collect();
    let later: Vec<&Statement> = (after.iter())
        .filter(|s| {
            let rejects = matches!(s.body, Body::Correction { .. } | Body::Retraction { .. });
            s.id != at && rejects && counts_now(history, s) && told(original(history, s.id))
        })
        .collect();
    let corrections: BTreeSet<StatementId> = (later.iter())
        .filter(|s| is_correction(s))
        .map(|s| s.id)
        .collect();
    let now_named = |ids: &BTreeSet<StatementId>| -> BTreeSet<StatementId> {
        (ids.iter())
            .filter_map(|id| match corrections.contains(id) {
                true => Some(again(*id)),
                false => before.contains(id).then_some(*id),
            })
            .collect()
    };
    let mut copies: Vec<Statement> = (0u32..)
        .zip(&later)
        .map(|(position, s)| {
            let mut body = s.body.clone();
            match &mut body {
                Body::Correction { replaces: ids, .. } | Body::Retraction { targets: ids } => {
                    *ids = now_named(ids);
                }
                _ => {}
            }
            Statement {
                id: again(s.id),
                number: number - 2,
                position,
                body,
                ..(*s).clone()
            }
        })
        .collect();
    // A Retraction is about one place.
    let alone = EpisodeId(u128::MAX - 4);
    let places: BTreeSet<Place> = copies.iter().map(|s| s.place).collect();
    for (position, place) in (0u32..).zip(places) {
        let given = (copies.iter()).filter(|s| s.place == place && is_correction(s));
        let targets = given.map(|s| s.id).collect();
        copies.push(Statement {
            id: StatementId(u128::MAX - 20 - u128::from(position)),
            place,
            episode: alone,
            recorded: Instant::MAX,
            number: number - 1,
            position,
            body: Body::Retraction { targets },
        });
    }
    // A Bound statement moves a Correction wherever it is stored.
    for s in &mut numbered.statements {
        if let Body::Bound { targets, .. } = &mut s.body {
            let moved: Vec<_> = (targets.iter())
                .filter(|(id, _)| corrections.contains(id))
                .map(|(id, side)| (again(*id), *side))
                .collect();
            targets.extend(moved);
        }
    }
    numbered.episodes.insert(alone, above_all());
    numbered.statements.extend(copies);
    numbered
}

fn original(history: &History, id: StatementId) -> &Statement {
    (history.statements.iter().find(|s| s.id == id)).expect("it is in the history")
}

fn above_all() -> Episode {
    Episode {
        authority: i32::MAX,
        reference: Instant::MAX,
        retracted: None,
    }
}

type Lasts = Option<(Period, Option<Period>)>;

/// The dates of an End or a Replacement of `of` when only the rejections that
/// `made` picks apply. It is `None` for a Replacement that says nothing.
fn lasts(
    history: &History,
    ending: &Statement,
    of: &Property,
    made: impl Fn(&Statement) -> bool,
) -> Lasts {
    let later = |s: &Statement| order(s) > order(ending);
    let history = &without_rejections(history, |s| later(s) && !made(s));
    let told = told_before(history, ending.id, made);
    let number = original(&told, ending.id).number;
    let elsewhere = |s: &Statement| s.place != ending.place;
    let is_bound = |s: &Statement| matches!(s.body, Body::Bound { .. });

    // It starts where it first hides what reads everywhere.
    let is_end = matches!(ending.body, Body::End { .. });
    let mut alone = only(&told, |s| {
        let anchors = matches!(
            s.body,
            Body::Contribution {
                property: Property::Holds,
                ..
            }
        );
        elsewhere(s) || s.id == ending.id || is_bound(s) || (!is_end && anchors)
    });
    let (below, above) = (EpisodeId(u128::MAX - 5), EpisodeId(u128::MAX - 6));
    let lowest = Episode {
        authority: i32::MIN,
        reference: Instant::MIN,
        retracted: None,
    };
    alone.episodes.insert(below, lowest);
    alone.episodes.insert(above, above_all());
    let everywhere = |position: u32, property: &Property| Statement {
        id: StatementId(u128::MAX - 7 - u128::from(position)),
        place: ending.place,
        episode: if is_end { below } else { above },
        recorded: Instant::MIN,
        number: 0,
        position,
        // A Contribution would say since when the older Edge was there.
        body: Body::Correction {
            property: property.clone(),
            value: Value("everywhere".into()),
            from: None,
            to: None,
            replaces: BTreeSet::new(),
        },
    };
    if !is_end {
        for s in alone.statements.iter_mut().filter(|s| s.id == ending.id) {
            s.episode = above;
        }
    }
    alone.statements.push(everywhere(0, of));
    if *of != Property::Holds && matches!(ending.place, Place::Edge(_)) {
        alone.statements.push(everywhere(1, &Property::Holds));
    }
    let from = believed(&alone, ending.place).get(of)?.first()?.to?;

    // It ends where what the statements before it read there changes.
    let base = only(&told, |s| elsewhere(s) || s.number < number || is_bound(s));
    let belief = believed(&base, ending.place);
    let runs = belief.get(of).map_or(&[][..], Vec::as_slice);
    let after = |date: &Period| date.start() > from.start();
    let here = (runs.iter()).find(|run| {
        run.from.is_none_or(|from| !after(&from)) && run.to.is_none_or(|to| after(&to))
    });
    let to = match here {
        Some(run) => run.to,
        None => (runs.iter().filter_map(|run| run.from)).find(after),
    };
    Some((from, to))
}

/// Puts a value that nothing else states in the place of an End or a
/// Replacement, over the dates given. What repeats another value sees no
/// difference. One of whether the Edge holds stands above all the property that
/// reads nothing there.
fn stand_in(
    history: &mut History,
    ending: &Statement,
    of: &Property,
    read: &Property,
    lasts: Lasts,
) {
    let Some((from, to)) = lasts else {
        history.statements.retain(|s| s.id != ending.id);
        return;
    };
    let date = |period| Date {
        period,
        from_reference: true,
    };
    let above = EpisodeId(u128::MAX - 6);
    history.episodes.insert(above, above_all());
    for s in (history.statements.iter_mut()).filter(|s| s.id == ending.id) {
        if of != read {
            s.episode = above;
        }
        s.body = Body::Contribution {
            property: read.clone(),
            value: Value(format!("nothing, by {:?}", s.id)),
            from: Some(date(from)),
            to: to.map(date),
        };
    }
}
