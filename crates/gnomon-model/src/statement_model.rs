//! The reference model of the new Store core (ADR-0066): belief computed from
//! Statements by the rules of `statement/RULES.md`, whose headings the comments
//! here name. It is written from that text alone and shares no logic with the
//! merge function.
//!
//! It is point-wise. [`reading`] picks a winner for one property at one
//! instant, and everything else asks it: a run is found by asking on both sides
//! of each instant that matters.
//!
//! So far it covers the Contributions of a Node. It panics on an Edge and on
//! any other kind of Statement about the Node, so that no comparison passes on
//! a belief that left one out.

use std::collections::BTreeSet;
use std::ops::Bound::{Excluded, Unbounded};

use crate::statement::{
    Belief, Body, Date, Episode, History, Instant, Place, Property, Run, Side, Statement, Value,
};

/// What is believed about `place` at a known-at, or now when it is `None`.
///
/// # Panics
///
/// On what the model does not cover yet: an Edge, and a Statement that counts
/// and is not a Contribution of a property.
pub fn belief(history: &History, place: Place, known_at: Option<Instant>) -> Belief {
    if let Place::Edge(_) = place {
        unimplemented!("belief about an Edge is #810");
    }
    let mut said: Vec<Contribution> = history
        .statements
        .iter()
        .filter(|s| s.place == place)
        .filter_map(|s| {
            let episode = history.episodes.get(&s.episode)?;
            counts(s, episode, known_at).then(|| contribution(s, episode))
        })
        .collect();
    said.sort_by_key(|c| c.stored);

    let mut belief = Belief::default();
    for property in said.iter().map(|c| c.property).collect::<BTreeSet<_>>() {
        let of_property: Vec<Contribution> = said
            .iter()
            .filter(|c| c.property == property)
            .copied()
            .collect();
        // Step 4 goes through them in stored order, each from those before it.
        let mut dated: Vec<Contribution> = Vec::new();
        for x in &of_property {
            dated.push(filled(narrowed(x, &of_property), &dated));
        }
        let runs = runs(&dated);
        if !runs.is_empty() {
            belief.properties.insert(property.clone(), runs);
        }
    }
    belief
}

/// "What counts", of a Statement whose Episode is in the History.
fn counts(statement: &Statement, episode: &Episode, known_at: Option<Instant>) -> bool {
    match known_at {
        None => episode.retracted.is_none(),
        Some(known_at) => {
            statement.recorded <= known_at && episode.retracted.is_none_or(|at| at > known_at)
        }
    }
}

/// The dates on the two sides of a Statement or a run. `None` is open. Only
/// step 3 reads the mark `from_reference` of a date.
#[derive(Clone, Copy)]
struct Time {
    from: Option<Date>,
    to: Option<Date>,
}

impl Time {
    fn on(self, side: Side) -> Option<Date> {
        match side {
            Side::From => self.from,
            Side::To => self.to,
        }
    }

    fn with(self, side: Side, date: Option<Date>) -> Time {
        match side {
            Side::From => Time { from: date, ..self },
            Side::To => Time { to: date, ..self },
        }
    }

    /// Whether there is an instant that both cover.
    fn meets(self, other: Time) -> bool {
        let starts = [self.from, other.from].into_iter().flatten();
        let ends = [self.to, other.to].into_iter().flatten();
        let first = starts.map(|date| date.period.start()).max();
        let end = ends.map(|date| date.period.start()).min();
        first.is_none_or(|first| end.is_none_or(|end| first < end))
    }

    fn has_time(self) -> bool {
        self.meets(self)
    }

    fn covers(self, at: Instant) -> bool {
        self.from.is_none_or(|from| from.period.start() <= at)
            && self.to.is_none_or(|to| at < to.period.start())
    }
}

/// A Contribution of one property.
#[derive(Clone, Copy)]
struct Contribution<'a> {
    authority: i32,
    /// Its Episode's Reference time.
    reference: Instant,
    recorded: Instant,
    /// Its number and position, which are its place in the stored order.
    stored: (u64, u32),
    property: &'a Property,
    value: &'a Value,
    time: Time,
}

/// Authority, Reference time, Recorded time, and then the number and position.
type Rank = (i32, Instant, Instant, (u64, u32));

impl Contribution<'_> {
    /// "Orders": the higher rank wins.
    fn rank(&self) -> Rank {
        (self.authority, self.reference, self.recorded, self.stored)
    }
}

fn contribution<'a>(statement: &'a Statement, episode: &Episode) -> Contribution<'a> {
    let Body::Contribution {
        property,
        value,
        from,
        to,
    } = &statement.body
    else {
        unimplemented!("a Statement that is not a Contribution of a property is #808 or #810");
    };
    Contribution {
        authority: episode.authority,
        reference: episode.reference,
        recorded: statement.recorded,
        stored: (statement.number, statement.position),
        property,
        value,
        time: Time {
            from: *from,
            to: *to,
        },
    }
}

/// "Step 3": `x` with each vaguer date read as a finer one of `all` that
/// agrees. `all` has the dates before this step, so a date that was narrowed
/// narrows nothing.
fn narrowed<'a>(x: &Contribution<'a>, all: &[Contribution<'a>]) -> Contribution<'a> {
    let mut time = x.time;
    for side in [Side::To, Side::From] {
        let finest = all
            .iter()
            .filter(|y| narrows(y, x, side))
            .filter_map(|y| Some((y.time.on(side)?, y.rank())))
            .max_by_key(|(date, rank)| (date.period.precision(), *rank));
        if let Some((date, _)) = finest {
            // The overlap that `narrows` asks for leaves time already, so this
            // check is the text's and changes nothing.
            let moved = time.with(side, Some(date));
            if moved.has_time() {
                time = moved;
            }
        }
    }
    Contribution { time, ..*x }
}

/// Whether the date of `y` on `side` is one that the date of `x` there reads as.
/// Both are of one property.
fn narrows(y: &Contribution, x: &Contribution, side: Side) -> bool {
    let (Some(fine), Some(vague)) = (y.time.on(side), x.time.on(side)) else {
        return false;
    };
    y.value == x.value
        && x.time.meets(y.time)
        && vague.period.contains(fine.period.start())
        && fine.period.precision() > vague.period.precision()
        && y.authority >= x.authority
        && !fine.from_reference
}

/// "Step 4": `x`, with its stated dates, and on each side it did not state the
/// date around its anchor in `base`, when its value already held there.
fn filled<'a>(x: Contribution<'a>, base: &[Contribution<'a>]) -> Contribution<'a> {
    let Time { from, to } = x.time;
    let mut anchor = x.reference;
    if let Some(from) = from {
        anchor = anchor.max(from.period.start());
    }
    if let Some(to) = to {
        anchor = anchor.min(to.period.start().just_before());
    }
    if reading(base, anchor) != Some(x.value) {
        return x;
    }
    let run = run_around(base, anchor);
    let time = Time {
        from: from.or(run.from),
        to: to.or(run.to),
    };
    Contribution { time, ..x }
}

/// "Readings": what a property reads at one instant, from the Contributions of
/// it in `set`.
fn reading<'a>(set: &[Contribution<'a>], at: Instant) -> Option<&'a Value> {
    set.iter()
        .filter(|c| c.time.covers(at))
        .max_by_key(|c| c.rank())
        .map(|c| c.value)
}

/// "Instants that matter": where a date in `set` starts.
fn starts(set: &[Contribution]) -> BTreeSet<Instant> {
    set.iter()
        .flat_map(|c| [c.time.from, c.time.to])
        .flatten()
        .map(|date| date.period.start())
        .collect()
}

/// The time of the run around `at`: the longest unbroken stretch that reads the
/// same as `at` does.
fn run_around(set: &[Contribution], at: Instant) -> Time {
    let here = reading(set, at);
    let starts = starts(set);
    let begins = starts
        .range(..=at)
        .rev()
        .find(|t| reading(set, t.just_before()) != here);
    let ends = starts
        .range((Excluded(at), Unbounded))
        .find(|t| reading(set, **t) != here);
    Time {
        from: begins.map(|t| date_of_change(set, Side::From, *t)),
        to: ends.map(|t| date_of_change(set, Side::To, *t)),
    }
}

/// "The date where a reading changes", for the `side` of a run that meets the
/// change at `t`.
fn date_of_change(set: &[Contribution], side: Side, t: Instant) -> Date {
    let finest = |side| {
        set.iter()
            .filter_map(move |c| c.time.on(side))
            .filter(|date| date.period.start() == t)
            .max_by_key(|date| date.period.precision())
    };
    let other = match side {
        Side::From => Side::To,
        Side::To => Side::From,
    };
    finest(side)
        .or_else(|| finest(other))
        .expect("a reading changes only where a date of its property starts")
}

/// "Belief": the runs that read a value, earliest first. It looks once before
/// the first instant that matters and at each of them, so it finds every run.
fn runs(all: &[Contribution]) -> Vec<Run> {
    let starts = starts(all);
    let before = starts.first().map_or(Instant::MIN, |t| t.just_before());
    let mut runs: Vec<Run> = std::iter::once(before)
        .chain(starts)
        .filter_map(|at| {
            let value = reading(all, at)?.clone();
            let Time { from, to } = run_around(all, at);
            Some(Run {
                value,
                from: from.map(|date| date.period),
                to: to.map(|date| date.period),
            })
        })
        .collect();
    // A run is found once for each instant that matters in it.
    runs.dedup();
    runs
}
