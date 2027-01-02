//! What the cases reach about an Edge and a Replacement of it.

use super::*;

/// What a history reaches about the first Edge, each by name.
pub(super) fn rules(history: &History) -> Vec<(&'static str, bool)> {
    let now = believed(history, EDGE);
    let differs = |other: &History| believed(other, EDGE) != now;
    let elsewhere = |s: &Statement| s.place != EDGE;
    let not_replaced = |history: &History| only(history, |s| elsewhere(s) || !is_replacement(s));
    let replacements: Vec<&Statement> = (history.statements.iter())
        .filter(|s| !elsewhere(s) && is_replacement(s) && counts_now(history, s))
        .collect();
    let by: BTreeSet<Place> = replacements.iter().filter_map(|s| newer(s)).collect();
    let first = replacements.iter().map(|s| order(s)).min();
    let holding = |history: &History| believed(history, EDGE).remove(&Property::Holds);
    let without =
        |kind: fn(&Body) -> bool| differs(&only(history, |s| elsewhere(s) || !kind(&s.body)));
    let from_far_back = open_starts_stated(history);
    vec![
        (
            "a Correction about an Edge changes belief",
            without(|body| matches!(body, Body::Correction { .. })),
        ),
        (
            "a Retraction about an Edge changes belief",
            without(|body| matches!(body, Body::Retraction { .. })),
        ),
        (
            "an End about an Edge changes belief",
            without(|body| matches!(body, Body::End { .. })),
        ),
        (
            "a Bound statement about an Edge changes belief",
            without(|body| matches!(body, Body::Bound { .. })),
        ),
        (
            "a property reads nothing where its Edge does not hold",
            named_properties(&held_throughout(history, EDGE)) != named_properties(history),
        ),
        (
            "a property changes on a date of its Edge alone",
            changes_with_the_edge(history),
        ),
        (
            "a repeat looks past a lower End of its Edge",
            looks_past(history, |s| {
                matches!(
                    s.body,
                    Body::End {
                        property: Property::Holds,
                        ..
                    }
                )
            }),
        ),
        (
            "a repeat looks past a lower Replacement of its Edge",
            looks_past(history, is_replacement),
        ),
        (
            "a Replacement changes belief",
            differs(&not_replaced(history)),
        ),
        (
            "an Edge holds again after a Replacement",
            holding(history).is_some_and(|runs| {
                let before = holding(&not_replaced(history)).unwrap_or_default();
                runs.len() > 1 && runs.last() == before.last() && runs != before
            }),
        ),
        (
            "a Replacement moves with what is said after it",
            first.is_some_and(|first| {
                differs(&only(history, |s| !elsewhere(s) || order(s) < first))
            }),
        ),
        (
            "a Bound statement moves the start of a newer Edge",
            differs(&only(history, |s| {
                !elsewhere(s) || !matches!(s.body, Body::Bound { .. })
            })),
        ),
        (
            "a Retraction rejects the start of a newer Edge",
            differs(&only(history, |s| {
                !elsewhere(s) || !matches!(s.body, Body::Retraction { .. })
            })),
        ),
        (
            "a Correction rejects the start of a newer Edge",
            differs(&{
                let mut history = history.clone();
                for s in history.statements.iter_mut().filter(|s| elsewhere(s)) {
                    if let Body::Correction { replaces, .. } = &mut s.body {
                        replaces.clear();
                    }
                }
                history
            }),
        ),
        (
            "a Correction of a newer Edge says nothing and gives its start",
            (history.statements.iter()).any(|s| {
                by.contains(&s.place)
                    && counts_now(history, s)
                    && matches!(
                        s.body,
                        Body::Correction {
                            property: Property::Holds,
                            from: Some(_),
                            ..
                        }
                    )
                    && says_nothing(history, s, &Property::Holds)
                    && differs(&only(history, |other| other.id != s.id))
            }),
        ),
        (
            "a newer Edge starts before the older one was there",
            believed_after_the_first(&there_from_the_first(history, Some(1))) != now,
        ),
        (
            "an Edge with an open start was there from the Reference time",
            differs(&from_far_back)
                && believed(&not_replaced(&from_far_back), EDGE)
                    == believed(&not_replaced(history), EDGE),
        ),
        (
            "two Edges replace each other",
            (history.statements.iter()).any(|s| {
                by.contains(&s.place)
                    && counts_now(history, s)
                    && newer(s) == Some(EDGE)
                    && (replaced_by(history, EDGE, s.place) || replaced_by(history, s.place, EDGE))
            }),
        ),
        (
            "two Edges replace one",
            by.len() > 1 && by.iter().any(|by| replaced_by(history, EDGE, *by)),
        ),
    ]
}

fn is_replacement(s: &Statement) -> bool {
    matches!(s.body, Body::Replacement { .. })
}

/// The Edge that a Replacement says is the newer one.
fn newer(s: &Statement) -> Option<Place> {
    match s.body {
        Body::Replacement { newer } => Some(Place::Edge(newer)),
        _ => None,
    }
}

/// Whether the Replacements of an Edge by this newer one change what is believed
/// about it, whatever else replaces it.
fn replaced_by(history: &History, older: Place, by: Place) -> bool {
    let without = only(history, |s| s.place != older || newer(s) != Some(by));
    believed(&without, older) != believed(history, older)
}

/// The history in which one more statement, below all others, says that the
/// first Edge held from the first microsecond of all, for this many of them or
/// with an open end. So every start of a newer Edge is after it was there.
fn there_from_the_first(history: &History, microseconds: Option<i64>) -> History {
    let first = |microsecond: i64| {
        let at = Instant::from_microsecond(Instant::MIN.microsecond() + microsecond);
        Some(Date {
            period: Period::containing(at.expect("a year in range"), Precision::Instant),
            from_reference: false,
        })
    };
    let alone = EpisodeId(u128::MAX - 1);
    let mut history = history.clone();
    let episode = Episode {
        authority: i32::MIN,
        reference: Instant::MIN,
        retracted: None,
    };
    history.episodes.insert(alone, episode);
    history.statements.push(Statement {
        id: StatementId(u128::MAX - 3),
        place: EDGE,
        episode: alone,
        recorded: Instant::MIN,
        number: 0,
        position: 0,
        body: Body::Contribution {
            property: Property::Holds,
            value: Value::held(),
            from: first(0),
            to: microseconds.and_then(first),
        },
    });
    history
}

/// What is believed about the first Edge, without what that one statement gives.
fn believed_after_the_first(history: &History) -> BTreeMap<Property, Vec<Run>> {
    let second = Instant::from_microsecond(Instant::MIN.microsecond() + 1);
    let mut belief = believed(history, EDGE);
    for runs in belief.values_mut() {
        runs.retain(|run| run.to.map(Period::start) != second);
    }
    belief.retain(|_, runs| !runs.is_empty());
    belief
}

/// The history with every open start of a Contribution of whether the first
/// Edge holds stated, before all others.
fn open_starts_stated(history: &History) -> History {
    let mut history = history.clone();
    for s in history.statements.iter_mut().filter(|s| s.place == EDGE) {
        if let Body::Contribution {
            property: Property::Holds,
            from: from @ None,
            ..
        } = &mut s.body
        {
            *from = Some(Date {
                period: limit(Side::From),
                from_reference: false,
            });
        }
    }
    history
}

/// What the properties of the first Edge read, other than whether it holds.
fn named_properties(history: &History) -> BTreeMap<Property, Vec<Run>> {
    let mut belief = believed(history, EDGE);
    belief.remove(&Property::Holds);
    belief
}

/// Whether a run of a property starts or ends where no statement of that
/// property has a date.
fn changes_with_the_edge(history: &History) -> bool {
    let of_its_own = |property: &Property| {
        let mut dates: BTreeSet<Instant> = BTreeSet::new();
        for s in history.statements.iter().filter(|s| s.place == EDGE) {
            let stated = match &s.body {
                Body::Contribution {
                    property: of,
                    from,
                    to,
                    ..
                }
                | Body::Correction {
                    property: of,
                    from,
                    to,
                    ..
                } if of == property => [*from, *to],
                Body::End { property: of, at } if of == property => [Some(*at), None],
                Body::Bound { at, .. } => [Some(*at), None],
                _ => [None, None],
            };
            dates.extend(stated.into_iter().flatten().map(|date| date.period.start()));
        }
        dates
    };
    named_properties(history).iter().any(|(property, runs)| {
        let own = of_its_own(property);
        let mut dates = runs.iter().flat_map(|run| [run.from, run.to]).flatten();
        dates.any(|date| !own.contains(&date.start()))
    })
}

/// Whether a Contribution of a property takes other dates, and belief differs,
/// because its base leaves out an earlier statement of whether the Edge holds,
/// of this kind and of lower Authority. No End of the property itself is left
/// out.
fn looks_past(history: &History, kind: impl Fn(&Statement) -> bool) -> bool {
    let counted: Vec<&Statement> = (history.statements.iter())
        .filter(|s| s.place == EDGE && counts_now(history, s))
        .collect();
    let authority = |s: &Statement| history.episodes[&s.episode].authority;
    counted.iter().any(|x| {
        let Body::Contribution {
            property: property @ Property::Named(_),
            from,
            to,
            ..
        } = &x.body
        else {
            return false;
        };
        let lower =
            || (counted.iter()).filter(|s| order(s) < order(x) && authority(s) < authority(x));
        let of_its_own =
            |s: &&&Statement| matches!(&s.body, Body::End { property: of, .. } if of == property);
        if (from.is_some() && to.is_some())
            || !lower().any(|s| kind(s))
            || lower().any(|s| of_its_own(&s))
        {
            return false;
        }
        // Of the lowest Authority, it leaves nothing out.
        let alone = EpisodeId(u128::MAX - 1);
        let mut looks_at_all = history.clone();
        let episode = Episode {
            authority: counted.iter().map(|s| authority(s)).min().unwrap_or(0),
            ..history.episodes[&x.episode]
        };
        looks_at_all.episodes.insert(alone, episode);
        for s in looks_at_all.statements.iter_mut().filter(|s| s.id == x.id) {
            s.episode = alone;
        }
        let other = cut_to(&looks_at_all, EDGE, property, x.id, None);
        let taken = |own: Option<Date>, taken: Option<Period>, side| {
            own.or(Some(Date {
                period: taken.unwrap_or(limit(side)),
                from_reference: false,
            }))
        };
        let mut as_if = history.clone();
        for s in as_if.statements.iter_mut().filter(|s| s.id == x.id) {
            if let Body::Contribution { from, to, .. } = &mut s.body {
                *from = taken(*from, other.from, Side::From);
                *to = taken(*to, other.to, Side::To);
            }
        }
        changes(&as_if, EDGE) != changes(history, EDGE)
    })
}

/// Why a Replace was refused or what is odd about it, each by name.
pub(super) fn replaces(
    history: &History,
    call: &Call,
    answer: &Stored,
) -> [(&'static str, bool); 4] {
    let Call::Replace { older, newer, .. } = call else {
        return REPLACES.map(|name| (name, false));
    };
    let holds = |edge: EdgeId| believed(history, Place::Edge(edge)).contains_key(&Property::Holds);
    let itself = older == newer;
    let never = !itself && !(holds(*older) && holds(*newer));
    let refused = *answer == Err(Refusal::Nothing);
    // Of an Edge that always held, and of which nothing else is said, it ends
    // nothing. So it finds no start that is not rejected.
    let starts_nothing = || {
        let before = there_from_the_first(&only(history, |s| s.place != EDGE), None);
        let mut after = before.clone();
        let Ok([only]) = answer.as_deref() else {
            return false;
        };
        let above = EpisodeId(u128::MAX);
        let episode = Episode {
            authority: i32::MAX,
            reference: Instant::MAX,
            retracted: None,
        };
        after.episodes.insert(above, episode);
        after.statements.push(Statement {
            id: StatementId(u128::MAX),
            place: only.place,
            episode: above,
            recorded: Instant::MIN,
            number: u64::MAX,
            position: 0,
            body: only.body.clone(),
        });
        only.place == EDGE && believed(&after, EDGE) == believed(&before, EDGE)
    };
    let holds = [
        refused && itself,
        refused && never,
        refused && !itself && !never,
        starts_nothing(),
    ];
    let mut named = REPLACES.into_iter().zip(holds);
    std::array::from_fn(|_| named.next().expect("one for each name"))
}

/// Whether a Correct is refused only because the Edge does not hold there.
pub(super) fn does_not_hold(history: &History, call: &Call, answer: &Stored) -> bool {
    let Call::Correct {
        place: place @ Place::Edge(_),
        at,
        values,
        ..
    } = call
    else {
        return false;
    };
    let belief = believed(history, *place);
    let reads = |property: &Property| {
        (belief.get(property).into_iter().flatten()).any(|run| {
            run.from.is_none_or(|from| from.start() <= *at)
                && run.to.is_none_or(|to| *at < to.start())
        })
    };
    *answer == Err(Refusal::Changed)
        && !reads(&Property::Holds)
        && values.values().all(|value| value.saw.is_none())
}

const REPLACES: [&str; 4] = [
    "Replace: an Edge by itself",
    "Replace: an Edge that never holds",
    "Replace: no start of the newer Edge is stated",
    "Replace is stored where every start of the newer Edge is rejected",
];
