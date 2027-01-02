//! The merge function: what is believed about a Node, computed from its
//! Statements with no database (ADR-0062).
//!
//! It follows `crates/gnomon-model/src/statement/RULES.md`, whose words it
//! uses. The reference model follows the same text and checks this function, so
//! neither is written from the other (ADR-0066).
//!
//! It covers the Contributions of a Node so far. Any other Statement is left
//! out as if it were not stored, an Edge's properties are read without asking
//! whether it holds, and no Alias is read.

mod timeline;

#[cfg(test)]
mod against_model;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use gnomon_model::statement::{
    Belief, Body, Date, Episode, History, Instant, Period, Place, Property, Run, Side, Statement,
    Value,
};

use timeline::{Time, Timeline};

/// The version of the merge that a saved belief records, so that an upgrade can
/// take over at one instant (ADR-0062). A change to what any stored Statements
/// read as raises it, once a release has saved belief.
#[expect(
    dead_code,
    reason = "the write that saves belief comes with the new schema (#757)"
)]
pub(crate) const MERGE_VERSION: i32 = 1;

/// What is believed about `place` as of `known_at`, or now when it is `None`.
pub(crate) fn belief(history: &History, place: Place, known_at: Option<Instant>) -> Belief {
    let mut properties: BTreeMap<&Property, Vec<Contribution>> = BTreeMap::new();
    for statement in &history.statements {
        let Some(episode) = history.episodes.get(&statement.episode) else {
            continue;
        };
        if statement.place != place || !counts(statement, episode, known_at) {
            continue;
        }
        if let Some((property, contribution)) = Contribution::of(statement, episode) {
            properties.entry(property).or_default().push(contribution);
        }
    }
    let properties = properties
        .into_iter()
        .map(|(property, contributions)| (property.clone(), runs(contributions)))
        .filter(|(_, runs)| !runs.is_empty())
        .collect();
    Belief {
        properties,
        ..Belief::default()
    }
}

/// Whether a statement of this Episode counts at `known_at`, or now.
fn counts(statement: &Statement, episode: &Episode, known_at: Option<Instant>) -> bool {
    match known_at {
        None => episode.retracted.is_none(),
        Some(known_at) => {
            statement.recorded <= known_at && episode.retracted.is_none_or(|at| at > known_at)
        }
    }
}

/// A Contribution of one property, with the dates it holds.
struct Contribution<'a> {
    rank: Rank,
    value: &'a Value,
    from: Option<Date>,
    to: Option<Date>,
}

/// What chooses between two statements. The fields are in the order in which
/// they count, and the higher wins.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    authority: i32,
    reference: Instant,
    recorded: Instant,
    stored: Stored,
}

/// The number and then the position. An earlier statement was stored earlier,
/// whatever its rank.
type Stored = (u64, u32);

impl<'a> Contribution<'a> {
    fn of(statement: &'a Statement, episode: &Episode) -> Option<(&'a Property, Self)> {
        let Body::Contribution {
            property,
            value,
            from,
            to,
        } = &statement.body
        else {
            return None;
        };
        let contribution = Contribution {
            rank: Rank {
                authority: episode.authority,
                reference: episode.reference,
                recorded: statement.recorded,
                stored: (statement.number, statement.position),
            },
            value,
            from: *from,
            to: *to,
        };
        Some((property, contribution))
    }

    /// The time of the dates it holds.
    fn time(&self) -> Time {
        Time {
            from: self.from.map(|date| date.period),
            to: self.to.map(|date| date.period),
        }
    }

    fn date(&self, side: Side) -> Option<Date> {
        match side {
            Side::From => self.from,
            Side::To => self.to,
        }
    }

    /// Its time once each vaguer date reads as the finest one inside it that
    /// another Contribution of the same value states ("Step 3").
    ///
    /// `RULES.md` narrows the end first, and neither side when that would leave
    /// no time. Neither matters here. The two times overlap, so the other one
    /// starts before this one ends and ends after this one starts, and a
    /// narrowed end is never earlier than the end it replaces.
    fn narrowed(&self, all: &[Contribution]) -> Time {
        let time = self.time();
        let agreeing: Vec<&Contribution> = all
            .iter()
            .filter(|other| {
                other.value == self.value
                    && other.rank.authority >= self.rank.authority
                    && other.time().overlaps(time)
            })
            .collect();
        let finest_inside = |own: Period, side| {
            agreeing
                .iter()
                .filter_map(|other| Some((other.date(side)?, other.rank)))
                .filter(|(date, _)| !date.from_reference && is_finer_inside(date.period, own))
                .max_by_key(|(date, rank)| (date.period.precision(), *rank))
                .map_or(own, |(date, _)| date.period)
        };
        Time {
            from: time.from.map(|own| finest_inside(own, Side::From)),
            to: time.to.map(|own| finest_inside(own, Side::To)),
        }
    }

    /// Its `time` with the sides nobody stated worked out from the earlier
    /// statements ("Step 4"). A repeat, whose value they already read at its
    /// anchor, takes the dates of the run there. Otherwise the sides stay open.
    fn filled(&self, time: Time, earlier: &Timeline) -> Time {
        let mut anchor = self.rank.reference;
        if let Some(from) = time.from {
            anchor = anchor.max(from.start());
        }
        if let Some(to) = time.to {
            anchor = anchor.min(to.start().just_before());
        }
        match earlier.around(anchor) {
            Some((value, run)) if value == self.value => Time {
                from: time.from.or(run.from),
                to: time.to.or(run.to),
            },
            _ => time,
        }
    }
}

/// Whether `date` is inside `vaguer` and strictly finer.
fn is_finer_inside(date: Period, vaguer: Period) -> bool {
    date.precision() > vaguer.precision() && vaguer.contains(date.start())
}

/// The runs that one property reads, from all its Contributions.
fn runs(mut contributions: Vec<Contribution>) -> Vec<Run> {
    contributions.sort_by_key(|contribution| contribution.rank.stored);
    let mut timeline = Timeline::default();
    for contribution in &contributions {
        let time = contribution.narrowed(&contributions);
        let time = contribution.filled(time, &timeline);
        timeline.add(contribution.rank, contribution.value, time);
    }
    timeline
        .runs()
        .into_iter()
        .map(|(value, time)| Run {
            value: value.clone(),
            from: time.from,
            to: time.to,
        })
        .collect()
}
