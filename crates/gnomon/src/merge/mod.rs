//! The merge function: what is believed about a Node or an Edge, computed
//! from Statements with no database (ADR-0062).
//!
//! It follows `crates/gnomon-model/src/statement/RULES.md`, whose words it
//! uses. The reference model follows the same text and checks this function, so
//! neither is written from the other (ADR-0066).
//!
//! It has two entry points: [`belief`], and [`call::new_statements`], which
//! gives what a call stores.
//!
//! A property of an Edge is computed from its own Statements and those of
//! whether the Edge holds. A Replacement also needs the Statements of whether
//! the newer Edge holds, so both take the whole History.

mod alias;
pub(crate) mod call;
mod property;
mod timeline;

#[cfg(test)]
mod against_model;
#[cfg(test)]
mod tests;

use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::statement::{
    Belief, Body, Date, EdgeId, Episode, History, Instant, Place, Property, Side, Statement,
    StatementId,
};

use alias::Alias;
use property::{Dates, Reading, Said, Says, Start};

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
    let about = About::of(history, place, known_at);
    let properties = about
        .properties
        .keys()
        .map(|property| ((*property).clone(), about.reading(property).runs()))
        .filter(|(_, runs)| !runs.is_empty())
        .collect();
    Belief {
        properties,
        aliases: about.aliases(),
    }
}

/// The statements that count about one place, by what they do there.
struct About<'a> {
    history: &'a History,
    place: Place,
    known_at: Option<Instant>,
    /// The statements of each property, in any order.
    properties: BTreeMap<&'a Property, Vec<Said<'a>>>,
    aliases: Vec<Alias<'a>>,
    retractions: Vec<Retraction<'a>>,
    /// The Bound statements that apply, highest rank first.
    bounds: Vec<Bound<'a>>,
    /// Whether the Edge holds, once a property of it is read.
    holds: OnceCell<Reading<'a>>,
}

struct Retraction<'a> {
    rank: Rank,
    targets: &'a BTreeSet<StatementId>,
}

struct Bound<'a> {
    rank: Rank,
    targets: &'a BTreeSet<(StatementId, Side)>,
    at: Date,
}

impl<'a> About<'a> {
    fn of(history: &'a History, place: Place, known_at: Option<Instant>) -> Self {
        let mut about = About {
            history,
            place,
            known_at,
            properties: BTreeMap::new(),
            aliases: Vec::new(),
            retractions: Vec::new(),
            bounds: Vec::new(),
            holds: OnceCell::new(),
        };
        for statement in &history.statements {
            let Some(episode) = history.episodes.get(&statement.episode) else {
                continue;
            };
            if statement.place == place && counts(statement, episode, known_at) {
                about.add(statement, Rank::of(statement, episode));
            }
        }
        about.keep_bounds_that_apply();
        about
    }

    /// A Bound statement applies only if none of the statements it names has a
    /// higher Authority than its own ("Step 2").
    fn keep_bounds_that_apply(&mut self) {
        let authorities: BTreeMap<StatementId, i32> = (self.properties.values().flatten())
            .map(|said| (said.id, said.rank.authority))
            .collect();
        self.bounds.retain(|bound| {
            (bound.targets.iter())
                .filter_map(|(id, _)| authorities.get(id))
                .all(|authority| *authority <= bound.rank.authority)
        });
        self.bounds.sort_by_key(|bound| Reverse(bound.rank));
    }

    fn add(&mut self, statement: &'a Statement, rank: Rank) {
        let (property, says, held) = match &statement.body {
            Body::Contribution {
                property,
                value,
                from,
                to,
            } => (
                property,
                Says::Contribution(value),
                Dates {
                    from: *from,
                    to: *to,
                },
            ),
            Body::Correction {
                property,
                value,
                from,
                to,
                replaces,
            } => (
                property,
                Says::Correction(value, replaces),
                Dates {
                    from: *from,
                    to: *to,
                },
            ),
            Body::Retraction { targets } => {
                self.retractions.push(Retraction { rank, targets });
                return;
            }
            Body::End { property, at } => (
                property,
                Says::End,
                Dates {
                    from: Some(*at),
                    to: None,
                },
            ),
            Body::Bound { targets, at } => {
                self.bounds.push(Bound {
                    rank,
                    targets,
                    at: *at,
                });
                return;
            }
            Body::Alias { name } => {
                self.aliases.push(Alias {
                    id: statement.id,
                    rank,
                    name,
                });
                return;
            }
            Body::Replacement { newer } => (
                &Property::Holds,
                Says::Replacement(*newer),
                Dates::default(),
            ),
        };
        self.properties.entry(property).or_default().push(Said {
            id: statement.id,
            rank,
            says,
            held,
        });
    }

    /// Whether a Retraction rejects the statement, which it does only when the
    /// statement does not rank above it ("Rejections").
    fn is_retracted(&self, id: StatementId, rank: Rank) -> bool {
        self.retracted_by(id, rank).is_some()
    }

    /// The earliest Retraction that rejects the statement.
    fn retracted_by(&self, id: StatementId, rank: Rank) -> Option<Stored> {
        (self.retractions.iter())
            .filter(|retraction| retraction.targets.contains(&id) && retraction.rank >= rank)
            .map(|retraction| retraction.rank.stored)
            .min()
    }

    /// What one property reads. One that nothing was said of reads nothing.
    fn reading(&self, property: &Property) -> Reading<'a> {
        let holds = match (self.place, property) {
            (Place::Edge(_), Property::Named(_)) => Some(
                self.holds
                    .get_or_init(|| Reading::new(self.said(&Property::Holds), self, None)),
            ),
            _ => None,
        };
        Reading::new(self.said(property), self, holds)
    }

    /// The dates at which another Edge starts, for a Replacement by it. They
    /// need none of its step 4, so two Edges can replace each other.
    fn starts_of(&self, newer: EdgeId) -> Vec<Start> {
        let newer = About::of(self.history, Place::Edge(newer), self.known_at);
        property::starts(newer.said(&Property::Holds), &newer)
    }

    /// The statements of a property, in stored order.
    fn said(&self, property: &Property) -> Vec<Said<'a>> {
        let mut said = self.properties.get(property).cloned().unwrap_or_default();
        said.sort_by_key(|statement| statement.rank.stored);
        said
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

impl Rank {
    fn of(statement: &Statement, episode: &Episode) -> Rank {
        Rank {
            authority: episode.authority,
            reference: episode.reference,
            recorded: statement.recorded,
            stored: (statement.number, statement.position),
        }
    }
}
