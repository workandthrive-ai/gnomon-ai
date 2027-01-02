//! The reference model of the new Store core (ADR-0066): belief computed from
//! Statements by the rules of `statement/RULES.md`, whose headings the comments
//! here name. It is written from that text alone and shares no logic with the
//! merge function.
//!
//! It is point-wise. [`reading`] picks a winner for one property at one
//! instant, and everything else asks it: a run is found by asking on both sides
//! of each instant that matters.
//!
//! So far it covers what is said of a Node, other than its Aliases. It panics on
//! an Edge and on an Alias of the Node, so that no comparison passes on a belief
//! that left one out.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{Excluded, Unbounded};

use crate::statement::{
    Belief, Body, Call, Corrected, Date, Episode, History, Instant, NewStatement, Period, Place,
    Property, PropertyName, Refusal, Run, Side, Statement, StatementId, Value,
};

/// What is believed about `place` at a known-at, or now when it is `None`.
///
/// # Panics
///
/// On what the model does not cover yet: an Edge, and an Alias that counts.
pub fn belief(history: &History, place: Place, known_at: Option<Instant>) -> Belief {
    let mut belief = Belief::default();
    for (property, account) in accounts(history, place, known_at) {
        let runs = account.runs(&account.dated());
        if !runs.is_empty() {
            belief.properties.insert(property.clone(), runs);
        }
    }
    belief
}

/// What is said of each property of `place`, with the dates that step 3 leaves.
fn accounts(
    history: &History,
    place: Place,
    known_at: Option<Instant>,
) -> BTreeMap<&Property, Account<'_>> {
    if let Place::Edge(_) = place {
        unimplemented!("belief about an Edge is #810");
    }
    let mut accounts: BTreeMap<&Property, Account> = BTreeMap::new();
    let mut retractions = Vec::new();
    let mut bounds = Vec::new();
    for statement in history.statements.iter().filter(|s| s.place == place) {
        let Some(episode) = history.episodes.get(&statement.episode) else {
            continue;
        };
        if !counts(statement, episode, known_at) {
            continue;
        }
        let rank = Rank {
            authority: episode.authority,
            reference: episode.reference,
            recorded: statement.recorded,
            stored: (statement.number, statement.position),
        };
        let (property, says, time) = match &statement.body {
            Body::Contribution {
                property,
                value,
                from,
                to,
            } => (property, Says::Value(value), (*from, *to)),
            Body::Correction {
                property,
                value,
                from,
                to,
                replaces,
            } => (property, Says::Instead(value, replaces), (*from, *to)),
            Body::Retraction { targets } => {
                retractions.push(Retraction { rank, targets });
                continue;
            }
            Body::End { property, at } => (property, Says::Nothing, (Some(*at), None)),
            Body::Bound { targets, at } => {
                bounds.push(Bound {
                    rank,
                    targets,
                    at: *at,
                });
                continue;
            }
            Body::Alias { .. } => unimplemented!("an Alias is #810"),
            Body::Replacement { .. } => unimplemented!("a Replacement is #810"),
        };
        accounts.entry(property).or_default().stated.push(Stated {
            id: statement.id,
            rank,
            says,
            time: Time {
                from: time.0,
                to: time.1,
            },
        });
    }
    let authorities: BTreeMap<StatementId, i32> = accounts
        .values()
        .flat_map(|account| &account.stated)
        .map(|x| (x.id, x.rank.authority))
        .collect();
    bounds.retain(|bound| {
        bound
            .targets
            .iter()
            .filter_map(|(id, _)| authorities.get(id))
            .all(|authority| *authority <= bound.rank.authority)
    });
    bounds.sort_by_key(|bound| Reverse(bound.rank));
    for account in accounts.values_mut() {
        account.stated.sort_by_key(|x| x.rank.stored);
        account.retractions.clone_from(&retractions);
        account.starts = starts(&account.stated);
        account
            .starts
            .extend(bounds.iter().map(|bound| bound.at.period.start()));
        for x in &mut account.stated {
            x.time = moved(x, &bounds);
        }
        account.stated = account.narrowed();
    }
    accounts
}

/// What a call stores, over the History before it, or why it is refused.
///
/// # Panics
///
/// On what the model does not cover yet: an Edge, and an Alias.
pub fn call(history: &History, call: &Call) -> Result<Vec<NewStatement>, Refusal> {
    let (place, episode) = match call {
        Call::Contribute { place, episode, .. }
        | Call::Correct { place, episode, .. }
        | Call::Retract { place, episode, .. }
        | Call::MoveDate { place, episode, .. }
        | Call::End { place, episode, .. } => (*place, episode),
        Call::AddAlias { .. } | Call::RetractAlias { .. } => {
            unimplemented!("a call about an Alias is #810")
        }
        Call::Replace { .. } => unimplemented!("a Replacement is #810"),
    };
    if let Place::Edge(_) = place {
        unimplemented!("a call about an Edge is #810");
    }
    if history
        .episodes
        .get(episode)
        .is_none_or(|episode| episode.retracted.is_some())
    {
        return Err(Refusal::EpisodeGone);
    }
    let now = Now(accounts(history, place, None)
        .into_iter()
        .map(|(property, account)| (property, About::new(account)))
        .collect());
    let bodies = match call {
        Call::Contribute {
            values, from, to, ..
        } => contribute(values, *from, *to)?,
        Call::Correct {
            at,
            values,
            from,
            to,
            ..
        } => now.correct(*at, values, *from, *to)?,
        Call::Retract { at, saw, .. } => vec![now.retract(*at, saw)?],
        Call::MoveDate {
            at,
            property,
            side,
            saw,
            to,
            ..
        } => vec![now.move_date(*at, property, *side, *saw, *to)?],
        Call::End { properties, at, .. } => now.end(properties, *at)?,
        Call::AddAlias { .. } | Call::RetractAlias { .. } | Call::Replace { .. } => {
            unreachable!("not covered above")
        }
    };
    Ok(bodies
        .into_iter()
        .map(|body| NewStatement { place, body })
        .collect())
}

fn contribute(
    values: &BTreeMap<PropertyName, Value>,
    from: Option<Date>,
    to: Option<Date>,
) -> Result<Vec<Body>, Refusal> {
    if !(Time { from, to }).has_time() {
        return Err(Refusal::NoTime);
    }
    if values.is_empty() {
        return Err(Refusal::Nothing);
    }
    let contribution = |(name, value): (&PropertyName, &Value)| Body::Contribution {
        property: Property::Named(name.clone()),
        value: value.clone(),
        from,
        to,
    };
    Ok(values.iter().map(contribution).collect())
}

/// What is believed now about one place, which a call is worked out from.
struct Now<'a>(BTreeMap<&'a Property, About<'a>>);

/// One property in [`Now`].
#[derive(Default)]
struct About<'a> {
    account: Account<'a>,
    dated: Vec<Dated<'a>>,
}

impl Now<'_> {
    fn reading(&self, property: &Property, at: Instant) -> Option<&Value> {
        self.0.get(property)?.reading(at)
    }

    /// "The statements behind a reading", of several properties at one instant.
    fn behind<'p>(
        &self,
        properties: impl Iterator<Item = &'p Property>,
        at: Instant,
    ) -> BTreeSet<StatementId> {
        properties
            .filter_map(|property| self.0.get(property))
            .flat_map(|about| about.behind(at))
            .map(|x| x.stated.id)
            .collect()
    }

    fn correct(
        &self,
        at: Instant,
        values: &BTreeMap<PropertyName, Corrected>,
        from: Option<Date>,
        to: Option<Date>,
    ) -> Result<Vec<Body>, Refusal> {
        if !(Time { from, to }).has_time() {
            return Err(Refusal::NoTime);
        }
        let values: BTreeMap<Property, &Corrected> = values
            .iter()
            .map(|(name, corrected)| (Property::Named(name.clone()), corrected))
            .collect();
        if values
            .iter()
            .any(|(property, corrected)| self.reading(property, at) != corrected.saw.as_ref())
        {
            return Err(Refusal::Changed);
        }
        if values.values().all(|corrected| corrected.saw.is_none()) {
            return Err(Refusal::Nothing);
        }
        let replaces = self.behind(values.keys(), at);
        let correction = |(property, corrected): (Property, &Corrected)| Body::Correction {
            property,
            value: corrected.value.clone(),
            from,
            to,
            replaces: replaces.clone(),
        };
        Ok(values.into_iter().map(correction).collect())
    }

    fn retract(&self, at: Instant, saw: &BTreeMap<Property, Value>) -> Result<Body, Refusal> {
        if saw.is_empty() {
            return Err(Refusal::Nothing);
        }
        if saw
            .iter()
            .any(|(property, value)| self.reading(property, at) != Some(value))
        {
            return Err(Refusal::Changed);
        }
        Ok(Body::Retraction {
            targets: self.behind(saw.keys(), at),
        })
    }

    fn end(&self, properties: &BTreeSet<Property>, at: Date) -> Result<Vec<Body>, Refusal> {
        let start = at.period.start();
        let ends: Vec<Body> = properties
            .iter()
            .filter(|property| {
                let value = self.reading(property, start);
                value.is_some() && value == self.reading(property, start.just_before())
            })
            .map(|property| Body::End {
                property: property.clone(),
                at,
            })
            .collect();
        if ends.is_empty() {
            return Err(Refusal::Nothing);
        }
        Ok(ends)
    }

    fn move_date(
        &self,
        at: Instant,
        property: &Property,
        side: Side,
        old: Period,
        to: Date,
    ) -> Result<Body, Refusal> {
        let about = self.0.get(property).ok_or(Refusal::Changed)?;
        about.reading(at).ok_or(Refusal::Changed)?;
        let run = about.account.run_around(&about.dated, at);
        if run.on(side).map(|date| date.period) != Some(old) {
            return Err(Refusal::Changed);
        }
        let named = about.moved_with(at, side, old.start());
        if named.is_empty() {
            return Err(Refusal::Nothing);
        }
        let leaves_time = |time: Time, side| time.with(side, Some(to)).has_time();
        if to.period.start() != old.start()
            && !(leaves_time(run, side)
                && named
                    .iter()
                    .all(|(x, side)| x.time.is_some_and(|time| leaves_time(time, *side))))
        {
            return Err(Refusal::NoTime);
        }
        Ok(Body::Bound {
            targets: named
                .into_iter()
                .map(|(x, side)| (x.stated.id, side))
                .collect(),
            at: to,
        })
    }
}

impl<'a> About<'a> {
    fn new(account: Account<'a>) -> About<'a> {
        let dated = account.dated();
        About { account, dated }
    }

    fn reading(&self, at: Instant) -> Option<&'a Value> {
        self.account.reading(&self.dated, at)
    }

    /// "The statements behind a reading" at an instant.
    fn behind(&self, at: Instant) -> Vec<&Dated<'a>> {
        let Some(value) = self.reading(at) else {
            return Vec::new();
        };
        let run = self.account.run_around(&self.dated, at);
        self.dated
            .iter()
            .filter(|x| {
                x.stated.value() == Some(value)
                    && x.time.is_some_and(|time| time.meets(run))
                    && !self.account.rejected(x, at)
            })
            .collect()
    }

    /// "MoveDate": the sides that a call names, which moves the `moved` side of
    /// the run around `at` from a date that starts at `old`.
    fn moved_with(&self, at: Instant, moved: Side, old: Instant) -> Vec<(&Dated<'a>, Side)> {
        let starts = |date: Option<Date>| date.is_some_and(|date| date.period.start() == old);
        // The sides that go with the call. A Statement is rejected only by later
        // ones, so the latest is first.
        let mut going: BTreeSet<(StatementId, Side)> = BTreeSet::new();
        for x in self.dated.iter().rev() {
            let Some(time) = x.time else { continue };
            for side in [Side::From, Side::To] {
                let has_the_date = starts(x.stated.time.on(side)) || starts(time.on(side));
                if has_the_date
                    && !self.account.retracted(x)
                    && self
                        .account
                        .correcting(x, just_inside(side, old))
                        .all(|c| going.contains(&(c.id, side)))
                {
                    going.insert((x.stated.id, side));
                }
            }
        }
        let behind: BTreeSet<StatementId> = self.behind(at).iter().map(|x| x.stated.id).collect();
        let mut named = Vec::new();
        for x in &self.dated {
            for side in [Side::From, Side::To] {
                let states_it =
                    going.contains(&(x.stated.id, side)) && starts(x.stated.time.on(side));
                let reads_it = side == moved
                    && behind.contains(&x.stated.id)
                    && x.time.is_some_and(|time| starts(time.on(side)));
                if states_it || reads_it {
                    named.push((x, side));
                }
            }
        }
        named
    }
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

/// "Orders": the higher rank wins. The derived order compares the fields in the
/// order they have here.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    authority: i32,
    /// Its Episode's Reference time.
    reference: Instant,
    recorded: Instant,
    /// Its number and position, which are its place in the stored order.
    stored: (u64, u32),
}

/// What a Statement gives its property.
#[derive(Clone, Copy)]
enum Says<'a> {
    Value(&'a Value),
    /// The value of a Correction, and the Statements it names.
    Instead(&'a Value, &'a BTreeSet<StatementId>),
    /// It is an End. Its date is its `from`.
    Nothing,
}

/// A Statement of one property, with the dates of a step before step 4.
#[derive(Clone, Copy)]
struct Stated<'a> {
    id: StatementId,
    rank: Rank,
    says: Says<'a>,
    time: Time,
}

impl<'a> Stated<'a> {
    fn value(&self) -> Option<&'a Value> {
        match self.says {
            Says::Value(value) | Says::Instead(value, _) => Some(value),
            Says::Nothing => None,
        }
    }

    /// Whether it is a Correction that names `other`.
    fn replaces(&self, other: &Stated) -> bool {
        matches!(self.says, Says::Instead(_, named) if named.contains(&other.id))
    }
}

/// A Statement of one property with its dates after step 4, which are `None`
/// when it says nothing.
#[derive(Clone, Copy)]
struct Dated<'a> {
    stated: Stated<'a>,
    time: Option<Time>,
}

#[derive(Clone, Copy)]
struct Retraction<'a> {
    rank: Rank,
    targets: &'a BTreeSet<StatementId>,
}

#[derive(Clone, Copy)]
struct Bound<'a> {
    rank: Rank,
    targets: &'a BTreeSet<(StatementId, Side)>,
    at: Date,
}

/// "Step 2": the dates of `x` after the Bound statements that apply, which are
/// given with the highest first.
fn moved(x: &Stated, bounds: &[Bound]) -> Time {
    let held = x.time;
    let mut set = Time {
        from: None,
        to: None,
    };
    for bound in bounds {
        for side in [Side::From, Side::To] {
            if !bound.targets.contains(&(x.id, side)) || set.on(side).is_some() {
                continue;
            }
            let finer = held.on(side).filter(|own| inside(*own, bound.at));
            let proposed = set.with(side, finer.or(Some(bound.at)));
            if proposed.has_time() {
                set = proposed;
            }
        }
    }
    let time = Time {
        from: set.from.or(held.from),
        to: set.to.or(held.to),
    };
    if time.has_time() { time } else { held }
}

/// All that is said of one property. The rejections are always those of all of
/// it, whatever set a reading is made from.
#[derive(Default)]
struct Account<'a> {
    /// In stored order.
    stated: Vec<Stated<'a>>,
    /// Those of the place, some of which name nothing here.
    retractions: Vec<Retraction<'a>>,
    /// "Instants that matter": where a date that any step can give starts.
    starts: BTreeSet<Instant>,
}

/// Whether `date` is inside `other`, as "Words used here" says.
fn inside(date: Date, other: Date) -> bool {
    other.period.contains(date.period.start())
        && date.period.precision() >= other.period.precision()
}

/// The instant just inside a date that starts at `start`.
fn just_inside(side: Side, start: Instant) -> Instant {
    match side {
        Side::From => start,
        Side::To => start.just_before(),
    }
}

/// Where a date that one of `stated` holds starts.
fn starts(stated: &[Stated]) -> BTreeSet<Instant> {
    stated
        .iter()
        .flat_map(|x| [x.time.from, x.time.to])
        .flatten()
        .map(|date| date.period.start())
        .collect()
}

impl<'a> Account<'a> {
    /// "Step 3": each vaguer date read as a finer one that agrees. All of it is
    /// judged on the dates before this step, so a date that was narrowed narrows
    /// nothing.
    fn narrowed(&self) -> Vec<Stated<'a>> {
        self.stated
            .iter()
            .map(|x| {
                let mut time = x.time;
                for side in [Side::To, Side::From] {
                    let finest = self
                        .stated
                        .iter()
                        .filter(|y| self.narrows(y, x, side))
                        .filter_map(|y| Some((y.time.on(side)?, y.rank)))
                        .max_by_key(|(date, rank)| (date.period.precision(), *rank));
                    if let Some((date, _)) = finest {
                        // The overlap that `narrows` asks for leaves time
                        // already, so this check is the text's and changes
                        // nothing.
                        let moved = time.with(side, Some(date));
                        if moved.has_time() {
                            time = moved;
                        }
                    }
                }
                Stated { time, ..*x }
            })
            .collect()
    }

    /// Whether the date of `y` on `side` is one that the date of `x` there reads
    /// as.
    fn narrows(&self, y: &Stated<'a>, x: &Stated<'a>, side: Side) -> bool {
        let (Some(fine), Some(vague)) = (y.time.on(side), x.time.on(side)) else {
            return false;
        };
        // Two Ends agree on no value.
        x.value().is_some()
            && y.value() == x.value()
            && !x.replaces(y)
            && x.time.meets(y.time)
            && inside(fine, vague)
            && fine.period.precision() > vague.period.precision()
            && y.rank.authority >= x.rank.authority
            && !fine.from_reference
            && !self.rejected(
                &Dated {
                    stated: *y,
                    time: Some(y.time),
                },
                just_inside(side, fine.period.start()),
            )
    }

    /// "Rejections": whether `x` is rejected at an instant.
    fn rejected(&self, x: &Dated<'a>, at: Instant) -> bool {
        self.retracted(x) || self.correcting(x, at).next().is_some()
    }

    fn retracted(&self, x: &Dated<'a>) -> bool {
        self.retractions
            .iter()
            .any(|r| r.targets.contains(&x.stated.id) && r.rank > x.stated.rank)
    }

    /// The Corrections that reject `x` at an instant.
    fn correcting(&self, x: &Dated<'a>, at: Instant) -> impl Iterator<Item = &Stated<'a>> {
        self.stated.iter().filter(move |c| {
            c.replaces(&x.stated)
                && c.rank > x.stated.rank
                && c.time.from.is_none_or(|from| from.period.start() <= at)
                && self.stops(c, x).is_none_or(|stop| at < stop)
        })
    }

    /// The first instant at which the Correction `c`, which rejects `x`, no
    /// longer does: where its stated `to` starts, or the finer end of `x` that
    /// starts latest.
    fn stops(&self, c: &Stated<'a>, x: &Dated<'a>) -> Option<Instant> {
        let to = c.time.to?;
        let own = x
            .time
            .and_then(|time| time.to)
            .filter(|end| self.takes_back(c, *end));
        std::iter::once(to)
            .chain(own)
            .chain(self.finer_ends(c, x))
            .map(|date| date.period.start())
            .max()
    }

    /// The finer ends of `x` that are the date of an End.
    fn finer_ends(&self, c: &Stated<'a>, x: &Dated<'a>) -> impl Iterator<Item = Date> {
        self.stated
            .iter()
            .filter(move |end| {
                end.value().is_none()
                    && end.rank.stored < c.rank.stored
                    && end.rank > x.stated.rank
                    && end.rank < c.rank
            })
            .filter_map(|end| end.time.from)
            .filter(move |date| self.takes_back(c, *date))
    }

    /// "A finer end that a Correction takes back": whether `end` is inside the
    /// stated `to` of `c`, and `c` has an instant in common with something that
    /// it names.
    fn takes_back(&self, c: &Stated<'a>, end: Date) -> bool {
        c.time.to.is_some_and(|to| inside(end, to))
            && self
                .stated
                .iter()
                .any(|named| c.replaces(named) && c.time.meets(named.time))
    }

    /// "Step 4", one Statement at a time in stored order, each from those before
    /// it.
    fn dated(&self) -> Vec<Dated<'a>> {
        let mut dated: Vec<Dated> = Vec::new();
        for x in &self.stated {
            // One that says nothing is in no base.
            let base: Vec<Dated> = dated.iter().filter(|y| y.time.is_some()).copied().collect();
            let time = match x.says {
                Says::Value(value) => Some(self.filled(x, value, &base)),
                Says::Instead(..) => cut(x, &base),
                Says::Nothing => Some(self.ended(x, &base)),
            };
            dated.push(Dated { stated: *x, time });
        }
        dated
    }

    /// The dates of a Contribution: its stated ones, and on each side it did not
    /// state the date around its anchor in `base`, when its value already held
    /// there.
    fn filled(&self, x: &Stated<'a>, value: &Value, base: &[Dated<'a>]) -> Time {
        let Time { from, to } = x.time;
        let mut anchor = x.rank.reference;
        if let Some(from) = from {
            anchor = anchor.max(from.period.start());
        }
        if let Some(to) = to {
            anchor = anchor.min(to.period.start().just_before());
        }
        let base: Vec<Dated> = base
            .iter()
            .filter(|y| y.stated.value().is_some() || y.stated.rank.authority >= x.rank.authority)
            .copied()
            .collect();
        if self.reading(&base, anchor) != Some(value) {
            return x.time;
        }
        let run = self.run_around(&base, anchor);
        Time {
            from: from.or(run.from),
            to: to.or(run.to),
        }
    }

    /// The dates of an End, which lasts until the reading of `base` would have
    /// changed anyway.
    fn ended(&self, x: &Stated<'a>, base: &[Dated<'a>]) -> Time {
        let at = x.time.from.expect("an End has a date");
        let run = self.run_around(base, at.period.start());
        Time {
            to: run.to,
            ..x.time
        }
    }

    /// "Readings": what the property reads at one instant, from the Statements
    /// in `set`.
    fn reading(&self, set: &[Dated<'a>], at: Instant) -> Option<&'a Value> {
        set.iter()
            .filter(|x| x.time.is_some_and(|time| time.covers(at)) && !self.rejected(x, at))
            .max_by_key(|x| x.stated.rank)?
            .stated
            .value()
    }

    /// The time of the run around `at`: the longest unbroken stretch that reads
    /// the same as `at` does.
    fn run_around(&self, set: &[Dated<'a>], at: Instant) -> Time {
        let here = self.reading(set, at);
        let begins = self
            .starts
            .range(..=at)
            .rev()
            .find(|t| self.reading(set, t.just_before()) != here);
        let ends = self
            .starts
            .range((Excluded(at), Unbounded))
            .find(|t| self.reading(set, **t) != here);
        Time {
            from: begins.map(|t| self.date_of_change(set, Side::From, *t)),
            to: ends.map(|t| self.date_of_change(set, Side::To, *t)),
        }
    }

    /// "The date where a reading changes", for the `side` of a run that meets
    /// the change at `t`.
    fn date_of_change(&self, set: &[Dated<'a>], side: Side, t: Instant) -> Date {
        let mut dates: Vec<(Side, Date)> = Vec::new();
        for x in set {
            for side in [Side::From, Side::To] {
                if let Some(date) = x.time.and_then(|time| time.on(side))
                    && !self.rejected(x, just_inside(side, date.period.start()))
                {
                    dates.push((side, date));
                }
            }
        }
        // Where the rejection of a Correction begins and ends.
        for c in &self.stated {
            if let Says::Instead(..) = c.says {
                dates.extend(c.time.from.map(|from| (Side::To, from)));
                dates.extend(c.time.to.map(|to| (Side::From, to)));
            }
        }
        // The same, where it goes on to the date of an End.
        for x in set {
            for c in self.stated.iter().filter(|c| c.replaces(&x.stated)) {
                if c.rank > x.stated.rank && self.stops(c, x) == Some(t) {
                    dates.extend(self.finer_ends(c, x).map(|end| (Side::From, end)));
                }
            }
        }
        dates
            .into_iter()
            .filter(|(_, date)| date.period.start() == t)
            .max_by_key(|(of, date)| (*of == side, date.period.precision()))
            .expect("a reading changes only where a date of its property starts")
            .1
    }

    /// "Belief": the runs that read a value, earliest first. It looks once
    /// before the first instant that matters and at each of them, so it finds
    /// every run.
    fn runs(&self, all: &[Dated<'a>]) -> Vec<Run> {
        let before = self
            .starts
            .first()
            .map_or(Instant::MIN, |t| t.just_before());
        let mut runs: Vec<Run> = std::iter::once(before)
            .chain(self.starts.iter().copied())
            .filter_map(|at| {
                let value = self.reading(all, at)?.clone();
                let Time { from, to } = self.run_around(all, at);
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
}

/// The dates of a Correction, which applies only where what it replaces did, or
/// `None` when that leaves it no time.
fn cut(x: &Stated, base: &[Dated]) -> Option<Time> {
    let theirs: Vec<Time> = base
        .iter()
        .filter(|y| x.replaces(&y.stated))
        .filter_map(|y| y.time)
        .collect();
    if theirs.is_empty() {
        return Some(x.time);
    }
    let time = Time {
        from: cut_side(x.time.from, Side::From, &theirs),
        to: cut_side(x.time.to, Side::To, &theirs),
    };
    time.has_time().then_some(time)
}

/// The date on `side` of a Correction that states `own` there.
fn cut_side(own: Option<Date>, side: Side, theirs: &[Time]) -> Option<Date> {
    // One that is open there cuts nothing.
    let theirs: Option<Vec<Date>> = theirs.iter().map(|time| time.on(side)).collect();
    let Some(theirs) = theirs else { return own };
    // The earliest `from` or the latest `to`, and the finest at that instant.
    let farthest = theirs.into_iter().max_by_key(|date| {
        let start = date.period.start().microsecond();
        let out = match side {
            Side::From => -start,
            Side::To => start,
        };
        (out, date.period.precision())
    })?;
    let Some(own) = own else {
        return Some(farthest);
    };
    let goes_past = match side {
        Side::From => own.period.start() < farthest.period.start(),
        Side::To => own.period.start() > farthest.period.start(),
    };
    if goes_past && !inside(farthest, own) {
        Some(farthest)
    } else {
        Some(own)
    }
}
