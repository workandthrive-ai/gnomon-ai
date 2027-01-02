//! What one property of one place reads, from its statements: the steps of
//! `RULES.md` in their order.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::statement::{Date, EdgeId, Instant, Period, Run, Side, StatementId, Value};

use super::timeline::{Of, Rejection, Time, Timeline, just_inside};
use super::{About, Bound, Rank};

/// A statement of the property, with the dates it holds ("Step 1").
#[derive(Clone, Copy)]
pub(super) struct Said<'a> {
    pub(super) id: StatementId,
    pub(super) rank: Rank,
    pub(super) says: Says<'a>,
    pub(super) held: Dates,
}

#[derive(Clone, Copy)]
pub(super) enum Says<'a> {
    Contribution(&'a Value),
    /// The value and the statements it replaces, some of other properties.
    Correction(&'a Value, &'a BTreeSet<StatementId>),
    /// An End of validity, whose `at` is its `from`. It gives nothing.
    End,
    /// That the Edge was replaced by this one. It is of `Holds`, gives nothing
    /// and holds no date.
    Replacement(EdgeId),
}

impl<'a> Said<'a> {
    /// The value it states.
    fn value(&self) -> Option<&'a Value> {
        match self.says {
            Says::Contribution(value) | Says::Correction(value, _) => Some(value),
            Says::End | Says::Replacement(_) => None,
        }
    }
}

/// The dates of a statement, each with its mark.
#[derive(Clone, Copy, Default)]
pub(super) struct Dates {
    pub(super) from: Option<Date>,
    pub(super) to: Option<Date>,
}

impl Dates {
    fn time(self) -> Time {
        Time {
            from: self.from.map(|date| date.period),
            to: self.to.map(|date| date.period),
        }
    }

    fn on(self, side: Side) -> Option<Date> {
        match side {
            Side::From => self.from,
            Side::To => self.to,
        }
    }

    fn with(mut self, side: Side, date: Date) -> Dates {
        match side {
            Side::From => self.from = Some(date),
            Side::To => self.to = Some(date),
        }
        self
    }
}

/// The reading of one property at every instant.
pub(super) struct Reading<'a> {
    /// Every statement of the property, in stored order.
    worked: Vec<Worked<'a>>,
    timeline: Timeline<'a>,
}

/// A statement with what the steps made of it.
struct Worked<'a> {
    said: Said<'a>,
    /// The dates after step 3.
    stated: Time,
    /// The dates after step 4, or `None` when it says nothing.
    time: Option<Time>,
    rejections: Vec<Rejection>,
}

impl Worked<'_> {
    fn is_rejected(&self, at: Instant) -> bool {
        self.rejections.iter().any(|by| by.time.covers(at))
    }
}

impl<'a> Reading<'a> {
    /// The reading from every statement of the property, in stored order.
    /// `holds` is whether the Edge holds, for a property that reads nothing
    /// where it does not. Its statements are in the base of each statement
    /// stored after them.
    pub(super) fn new(said: Vec<Said<'a>>, about: &About<'a>, holds: Option<&Reading<'a>>) -> Self {
        let rejecting = Rejecting::new(&said, about);
        let stated = stated(&said, about, &rejecting);

        let rejections_of = rejecting.over(&stated);
        // The anchors of the older Edge, for a Replacement of it.
        let earliest_anchor = (said.iter().zip(&stated))
            .filter(|(statement, _)| matches!(statement.says, Says::Contribution(_)))
            .map(|(statement, stated)| {
                (stated.from).map_or(statement.rank.reference, Period::start)
            })
            .min();
        let mut bases = Bases::new(&said, &stated, holds);
        let mut holds = (holds.iter().flat_map(|holds| &holds.worked)).peekable();
        let mut worked: Vec<Worked> = Vec::new();
        for (x, statement) in said.iter().enumerate() {
            let stored = statement.rank.stored;
            while let Some(earlier) = holds.next_if(|other| other.said.rank.stored < stored) {
                bases.add(Of::Holds, earlier);
            }
            let time = match statement.says {
                Says::Contribution(value) => {
                    let base = bases.of_contribution(statement.rank.authority);
                    Some(repeating(statement.rank, value, stated[x], base))
                }
                Says::Correction(..) => {
                    let named = rejecting.names[x].iter().filter_map(|&y| worked[y].time);
                    cut(stated[x], named)
                }
                Says::End => {
                    let from = stated[x].from.expect("an End states its start");
                    Some(lasting(from, &bases.all))
                }
                Says::Replacement(newer) => earliest_anchor
                    .and_then(|anchor| first_after(anchor, about.starts_of(newer)))
                    .map(|from| lasting(from, &bases.all)),
            };
            let statement = Worked {
                said: *statement,
                stated: stated[x],
                time,
                rejections: rejections_of.of(x, time.and_then(|time| time.to)),
            };
            bases.add(Of::Property, &statement);
            worked.push(statement);
        }
        for later in holds {
            bases.add(Of::Holds, later);
        }
        Reading {
            worked,
            timeline: bases.all,
        }
    }

    /// The runs that read a value, earliest first.
    pub(super) fn runs(&self) -> Vec<Run> {
        self.timeline
            .runs()
            .into_iter()
            .filter_map(|(value, time)| {
                Some(Run {
                    value: value?.clone(),
                    from: time.from,
                    to: time.to,
                })
            })
            .collect()
    }

    /// Whether a value statement has a stated `from`, rejected or not.
    pub(super) fn has_stated_start(&self) -> bool {
        (self.worked.iter()).any(|x| x.said.value().is_some() && x.stated.from.is_some())
    }

    /// What it reads at an instant, and the run around it.
    pub(super) fn around(&self, at: Instant) -> (Option<&'a Value>, Time) {
        self.timeline.around(at)
    }

    /// The statements behind the reading at an instant.
    pub(super) fn behind(&self, at: Instant) -> impl Iterator<Item = StatementId> {
        self.worked_behind(at).map(|(x, _)| x.said.id)
    }

    /// The same, each with its dates after step 4.
    fn worked_behind(&self, at: Instant) -> impl Iterator<Item = (&Worked<'a>, Time)> {
        let (value, run) = self.around(at);
        (self.worked.iter())
            .filter(move |x| value.is_some() && x.said.value() == value && !x.is_rejected(at))
            .filter_map(|x| Some((x, x.time?)))
            .filter(move |(_, time)| time.overlaps(run))
    }

    /// The sides that a Bound statement names to move the date that starts at
    /// `old` on this side of the run around `at`, each with the statement's
    /// dates after step 4. They are on either side, because one statement can
    /// start where another ends.
    pub(super) fn sides_to_move(
        &self,
        at: Instant,
        side: Side,
        old: Instant,
    ) -> Vec<(StatementId, Side, Time)> {
        let starts_there = |date: Option<Period>| date.is_some_and(|date| date.start() == old);
        let mut sides: Vec<_> = (self.worked_behind(at))
            .filter(|(_, time)| starts_there(time.on(side)))
            .map(|(x, time)| (x.said.id, side, time))
            .collect();
        // Whether each side goes with the call. What rejects a statement is
        // stored later, so the latest is worked out first.
        let mut goes = vec![BTreeSet::new(); self.worked.len()];
        for (x, statement) in self.worked.iter().enumerate().rev() {
            let Some(time) = statement.time else {
                continue;
            };
            for side in [Side::From, Side::To] {
                let stated = starts_there(statement.stated.on(side));
                if !stated && !starts_there(time.on(side)) {
                    continue;
                }
                let inside = just_inside(side, old);
                let moves_with_all = (statement.rejections.iter())
                    .filter(|by| by.time.covers(inside))
                    .all(|by| by.correction.is_some_and(|c| goes[c].contains(&side)));
                if moves_with_all {
                    goes[x].insert(side);
                    if stated {
                        sides.push((statement.said.id, side, time));
                    }
                }
            }
        }
        sides
    }
}

/// What the statements so far read, which is the base of the next one.
struct Bases<'a> {
    /// The base that leaves nothing out.
    all: Timeline<'a>,
    /// The base of the Contributions of each Authority that is higher than that
    /// of some End or Replacement, which their base leaves out.
    without_lower_ends: BTreeMap<i32, Timeline<'a>>,
}

impl<'a> Bases<'a> {
    fn new(said: &[Said<'a>], stated: &[Time], holds: Option<&Reading<'a>>) -> Self {
        let of_holds = (holds.iter().flat_map(|holds| &holds.worked)).map(|x| (x.said, x.stated));
        let all: Vec<(Said, Time)> = (said.iter().copied())
            .zip(stated.iter().copied())
            .chain(of_holds)
            .collect();
        let corrections: Vec<Time> = (all.iter())
            .filter(|(statement, _)| matches!(statement.says, Says::Correction(..)))
            .map(|(_, stated)| *stated)
            .collect();
        let base = || Timeline::new(holds.is_some(), &corrections);
        let lowest_end = (all.iter())
            .filter(|(statement, _)| statement.value().is_none())
            .map(|(statement, _)| statement.rank.authority)
            .min();
        let without_lower_ends = (said.iter())
            .filter(|statement| statement.value().is_some())
            .map(|statement| statement.rank.authority)
            .filter(|authority| lowest_end.is_some_and(|lowest| *authority > lowest))
            .map(|authority| (authority, base()))
            .collect();
        Bases {
            all: base(),
            without_lower_ends,
        }
    }

    fn of_contribution(&self, authority: i32) -> &Timeline<'a> {
        self.without_lower_ends.get(&authority).unwrap_or(&self.all)
    }

    /// Adds a statement with its time after step 4. One that says nothing is in
    /// no base.
    fn add(&mut self, of: Of, statement: &Worked<'a>) {
        let Some(time) = statement.time else {
            return;
        };
        let (rank, value) = (statement.said.rank, statement.said.value());
        let bases = (self.without_lower_ends.iter_mut())
            .filter(|(authority, _)| value.is_some() || rank.authority >= **authority)
            .map(|(_, base)| base);
        for base in bases.chain([&mut self.all]) {
            base.add(of, rank, value, time, &statement.rejections);
        }
    }
}

/// Which statements of the property reject which ("Rejections"). A statement is
/// named here by its index in stored order.
struct Rejecting<'s, 'a> {
    said: &'s [Said<'a>],
    /// Whether a Retraction rejects it.
    retracted: Vec<bool>,
    /// The statements of the property that it names, as a Correction.
    names: Vec<Vec<usize>>,
    /// The Corrections that reject it, somewhere or nowhere.
    corrected_by: Vec<Vec<usize>>,
    ends: Vec<usize>,
}

impl<'s, 'a> Rejecting<'s, 'a> {
    fn new(said: &'s [Said<'a>], about: &About) -> Self {
        let index: BTreeMap<StatementId, usize> = (said.iter().enumerate())
            .map(|(x, statement)| (statement.id, x))
            .collect();
        let names: Vec<Vec<usize>> = said
            .iter()
            .map(|c| match c.says {
                Says::Correction(_, replaces) => (replaces.iter())
                    .filter_map(|id| index.get(id).copied())
                    .collect(),
                Says::Contribution(_) | Says::End | Says::Replacement(_) => Vec::new(),
            })
            .collect();
        let mut corrected_by = vec![Vec::new(); said.len()];
        for (c, named) in names.iter().enumerate() {
            for &x in named {
                if said[c].rank >= said[x].rank {
                    corrected_by[x].push(c);
                }
            }
        }
        Rejecting {
            said,
            retracted: (said.iter().map(|x| about.is_retracted(x.id, x.rank))).collect(),
            names,
            corrected_by,
            ends: (0..said.len())
                .filter(|&x| matches!(said[x].says, Says::End))
                .collect(),
        }
    }

    /// The same with the stated time of each statement.
    fn over<'r>(&'r self, stated: &'r [Time]) -> Rejections<'r, 's, 'a> {
        let meets_what_it_names = (self.names.iter().zip(stated))
            .map(|(named, time)| named.iter().any(|&x| stated[x].overlaps(*time)))
            .collect();
        Rejections {
            rejecting: self,
            stated,
            meets_what_it_names,
        }
    }
}

struct Rejections<'r, 's, 'a> {
    rejecting: &'r Rejecting<'s, 'a>,
    stated: &'r [Time],
    /// Whether a Correction's stated time has an instant in common with that of
    /// a statement it names. Otherwise it takes back no finer end.
    meets_what_it_names: Vec<bool>,
}

impl Rejections<'_, '_, '_> {
    /// What rejects the statement `x`, whose own end is `to`.
    fn of(&self, x: usize, to: Option<Period>) -> Vec<Rejection> {
        let retraction = self.rejecting.retracted[x].then_some(Rejection {
            correction: None,
            time: Time::ALWAYS,
            stops_at_end: None,
        });
        let corrections = self.rejecting.corrected_by[x].iter();
        (retraction.into_iter())
            .chain(corrections.map(|&c| self.by_correction(c, x, to)))
            .collect()
    }

    /// The rejection of `x` by the Correction `c`. It goes on past the stated
    /// end of `c` to the latest finer end of `x` ("A finer end that a
    /// Correction takes back").
    fn by_correction(&self, c: usize, x: usize, to: Option<Period>) -> Rejection {
        let time = self.stated[c];
        let Some(end) = time.to.filter(|_| self.meets_what_it_names[c]) else {
            return Rejection {
                correction: Some(c),
                time,
                stops_at_end: None,
            };
        };
        let said = self.rejecting.said;
        let ends = (self.rejecting.ends.iter())
            .filter(|&&e| e < c && said[e].rank > said[x].rank && said[e].rank <= said[c].rank)
            .filter_map(|&e| self.stated[e].from)
            .filter(|from| is_inside(*from, end));
        // Of those that start latest, the finest.
        let of_validity = ends.max_by_key(|from| (from.start(), from.precision()));
        let stop = (to.into_iter().filter(|to| is_inside(*to, end)))
            .chain(of_validity)
            .max_by_key(|date| date.start())
            .unwrap_or(end);
        Rejection {
            correction: Some(c),
            time: Time {
                to: Some(stop),
                ..time
            },
            stops_at_end: of_validity.filter(|from| from.start() == stop.start()),
        }
    }
}

/// The stated time of each statement: its dates after steps 2 and 3.
fn stated(said: &[Said], about: &About, rejecting: &Rejecting) -> Vec<Time> {
    let moved: Vec<Dates> = said.iter().map(|x| moved(x, &about.bounds)).collect();
    narrowed(said, &moved, rejecting)
}

/// The dates of a statement once the Bound statements that apply, highest rank
/// first, have moved them ("Step 2").
fn moved(statement: &Said, bounds: &[Bound]) -> Dates {
    let held = statement.held;
    let mut set = Dates::default();
    for bound in bounds {
        for side in [Side::From, Side::To] {
            if set.on(side).is_some() || !bound.targets.contains(&(statement.id, side)) {
                continue;
            }
            let kept = (held.on(side)).filter(|date| is_inside(date.period, bound.at.period));
            let proposed = set.with(side, kept.unwrap_or(bound.at));
            if !proposed.time().is_empty() {
                set = proposed;
            }
        }
    }
    let moved = Dates {
        from: set.from.or(held.from),
        to: set.to.or(held.to),
    };
    // Only a side set alone can leave no time with the date held on the other.
    if moved.time().is_empty() { held } else { moved }
}

/// The time of each statement once each vaguer date reads as the finest one
/// inside it that another statement of the same value states ("Step 3").
fn narrowed(said: &[Said], moved: &[Dates], rejecting: &Rejecting) -> Vec<Time> {
    let times: Vec<Time> = moved.iter().map(|dates| dates.time()).collect();
    let rejections_of = rejecting.over(&times);
    // The date with which each statement may narrow another on a side.
    let narrowing = |y: usize, side| {
        let date = moved[y].on(side)?;
        let at = just_inside(side, date.period.start());
        let rejections = rejections_of.of(y, times[y].to);
        let rejected = rejections.iter().any(|by| by.time.covers(at));
        (!date.from_reference && !rejected).then_some(date.period)
    };
    let narrowing: Vec<_> = (0..said.len())
        .map(|y| (narrowing(y, Side::From), narrowing(y, Side::To)))
        .collect();
    let names = |x: usize, y: StatementId| match said[x].says {
        Says::Correction(_, replaces) => replaces.contains(&y),
        Says::Contribution(_) | Says::End | Says::Replacement(_) => false,
    };
    // An End or a Replacement agrees with nothing, and nothing with it.
    let of_one = |x: usize| {
        let time = times[x];
        let agreeing: Vec<usize> = (0..said.len())
            .filter(|&y| {
                said[x].value().is_some()
                    && said[y].value() == said[x].value()
                    && said[y].rank.authority >= said[x].rank.authority
                    && !names(x, said[y].id)
                    && times[y].overlaps(time)
            })
            .collect();
        let finest_inside = |own: Period, dates: &dyn Fn(usize) -> Option<Period>| {
            (agreeing.iter())
                .filter_map(|&y| Some((dates(y)?, said[y].rank)))
                .filter(|(date, _)| is_inside(*date, own) && date.precision() > own.precision())
                .max_by_key(|(date, rank)| (date.precision(), *rank))
                .map_or(own, |(date, _)| date)
        };
        // `RULES.md` narrows the end first, and neither side when that would
        // leave no time. Neither matters. The two times overlap, so the other
        // one starts before this one ends and ends after this one starts, and a
        // narrowed end is never earlier than the end it replaces. A Bound
        // statement or a rejection changes none of that: the first has already
        // moved the dates, and the second only leaves some of them out.
        Time {
            from: (time.from).map(|own| finest_inside(own, &|y| narrowing[y].0)),
            to: (time.to).map(|own| finest_inside(own, &|y| narrowing[y].1)),
        }
    };
    (0..said.len()).map(of_one).collect()
}

/// The time of a Contribution with the sides nobody stated worked out from its
/// base ("Step 4"). A repeat, whose value the base already reads at its anchor,
/// takes the dates of the run there. Otherwise the sides stay open.
fn repeating(rank: Rank, value: &Value, stated: Time, base: &Timeline) -> Time {
    let mut anchor = rank.reference;
    if let Some(from) = stated.from {
        anchor = anchor.max(from.start());
    }
    if let Some(to) = stated.to {
        anchor = anchor.min(to.start().just_before());
    }
    match base.around(anchor) {
        (Some(held), run) if held == value => Time {
            from: stated.from.or(run.from),
            to: stated.to.or(run.to),
        },
        _ => stated,
    }
}

/// The time of a Correction, which applies only where the statements it names
/// did: from the earliest of their starts to the latest of their ends ("Step
/// 4"). `None` when that leaves it no time, and then it says nothing.
fn cut(own: Time, named: impl Iterator<Item = Time>) -> Option<Time> {
    let named: Vec<Time> = named.filter(|time| !time.is_empty()).collect();
    // `None`, an open start, sorts before every other.
    let earliest = (named.iter().map(|time| time.from))
        .min_by_key(|from| from.map(|date| (date.start(), Reverse(date.precision()))));
    let latest = (named.iter().map(|time| time.to)).max_by_key(|to| {
        (
            to.is_none(),
            to.map(|date| (date.start(), date.precision())),
        )
    });
    let from = match (own.from, earliest.flatten()) {
        (Some(own), Some(theirs)) if theirs.start() > own.start() && !is_inside(theirs, own) => {
            Some(theirs)
        }
        (own, theirs) => own.or(theirs),
    };
    let to = match (own.to, latest.flatten()) {
        (Some(own), Some(theirs)) if theirs.start() < own.start() => Some(theirs),
        (own, theirs) => own.or(theirs),
    };
    let time = Time { from, to };
    (!time.is_empty()).then_some(time)
}

/// The time of an End or a Replacement that starts at `from`. It lasts until
/// what its base reads there would have changed anyway ("Step 4").
fn lasting(from: Period, base: &Timeline) -> Time {
    let (_, run) = base.around(from.start());
    Time {
        from: Some(from),
        to: run.to,
    }
}

/// The dates at which an Edge starts for a Replacement by it: the stated `from`
/// of each value statement of its `Holds`, leaving out rejected dates. A
/// statement's own end is its stated one here, when it is asked what rejects it.
pub(super) fn starts(said: Vec<Said>, about: &About) -> Vec<Period> {
    let rejecting = Rejecting::new(&said, about);
    let stated = stated(&said, about, &rejecting);
    let rejections_of = rejecting.over(&stated);
    (0..said.len())
        .filter(|&x| said[x].value().is_some())
        .filter_map(|x| {
            let from = stated[x].from?;
            let rejections = rejections_of.of(x, stated[x].to);
            let rejected = rejections.iter().any(|by| by.time.covers(from.start()));
            (!rejected).then_some(from)
        })
        .collect()
}

/// The earliest date that starts after the anchor, and the finest of several
/// that start there.
fn first_after(anchor: Instant, dates: Vec<Period>) -> Option<Period> {
    (dates.into_iter())
        .filter(|date| date.start() > anchor)
        .min_by_key(|date| (date.start(), Reverse(date.precision())))
}

/// Whether `date` is inside `other`: it starts there and is as fine or finer.
fn is_inside(date: Period, other: Period) -> bool {
    date.precision() >= other.precision() && other.contains(date.start())
}
