//! Histories for the tests of the new Store core's reference model (ADR-0066),
//! written as what each Episode says. They are about [`NODE`] unless a Statement
//! says otherwise. Dates are in 2024.
#![allow(dead_code)] // Each test binary uses a different part.

use std::collections::BTreeMap;

use gnomon_model::statement::{
    Body, Date, EdgeId, Episode, EpisodeId, History, Instant, NodeId, Period, Place, Precision,
    Property, PropertyName, Run, Side, Statement, StatementId, Value,
};
use gnomon_model::statement_model::belief;

pub const NODE: Place = Place::Node(NodeId(1));

/// An Edge, and the one that replaces it where a test has a Replacement.
pub const OLDER: Place = Place::Edge(EdgeId(1));
pub const NEWER: Place = Place::Edge(EdgeId(2));

/// The first instant of a day of 2024.
pub fn midnight(month: i8, day: i8) -> Instant {
    let first: jiff::Timestamp = format!("2024-{month:02}-{day:02}T00:00:00Z")
        .parse()
        .expect("a day");
    Instant::from_microsecond(first.as_microsecond()).expect("in range")
}

pub fn day(month: i8, day: i8) -> Period {
    Period::containing(midnight(month, day), Precision::Day)
}

pub fn month(month: i8) -> Period {
    Period::containing(midnight(month, 1), Precision::Month)
}

pub fn year() -> Period {
    Period::containing(midnight(1, 1), Precision::Year)
}

/// Which Statement a [`Said`] is. The numbers are places in the history.
#[derive(Clone)]
enum Kind {
    Contribution,
    Correction(Vec<u128>),
    Retraction(Vec<u128>),
    End,
    Bound(Vec<(u128, Side)>),
    Replacement,
    Alias,
}

/// One Statement, and the Episode of its own that it comes from.
#[derive(Clone)]
pub struct Said {
    kind: Kind,
    place: Place,
    property: Property,
    value: &'static str,
    from: Option<Date>,
    to: Option<Date>,
    reference: Option<Instant>,
    authority: i32,
    recorded: Option<Instant>,
    retracted: Option<Instant>,
}

/// `value` of the property `p`, with no dates and Authority 0.
pub fn say(value: &'static str) -> Said {
    Said {
        kind: Kind::Contribution,
        place: NODE,
        property: named("p"),
        value,
        from: None,
        to: None,
        reference: None,
        authority: 0,
        recorded: None,
        retracted: None,
    }
}

/// That an Edge holds, with no dates and Authority 0.
pub fn holds(edge: Place) -> Said {
    Said {
        property: Property::Holds,
        ..say("true").on(edge)
    }
}

/// That [`NEWER`] replaced [`OLDER`].
pub fn replaced() -> Said {
    Said {
        kind: Kind::Replacement,
        ..say("").on(OLDER)
    }
}

/// That the Node is known by `name`.
pub fn alias(name: &'static str) -> Said {
    Said {
        kind: Kind::Alias,
        ..say(name)
    }
}

/// A Correction to `value` of the Statements at these places.
pub fn correct<const N: usize>(replaces: [u128; N], value: &'static str) -> Said {
    Said {
        kind: Kind::Correction(replaces.to_vec()),
        ..say(value)
    }
}

pub fn retract<const N: usize>(targets: [u128; N]) -> Said {
    Said {
        kind: Kind::Retraction(targets.to_vec()),
        ..say("")
    }
}

/// An End of validity at a date.
pub fn ended(at: Period) -> Said {
    Said {
        kind: Kind::End,
        ..say("").from(at)
    }
}

/// A Bound statement that moves these sides to a date.
pub fn moved<const N: usize>(targets: [(u128, Side); N], at: Period) -> Said {
    Said {
        kind: Kind::Bound(targets.to_vec()),
        ..say("").from(at)
    }
}

pub fn stated(period: Period) -> Option<Date> {
    Some(Date {
        period,
        from_reference: false,
    })
}

impl Said {
    pub fn body(&self) -> Body {
        let property = self.property.clone();
        let value = Value(self.value.into());
        let (from, to) = (self.from, self.to);
        let ids = |places: &[u128]| places.iter().copied().map(StatementId).collect();
        match &self.kind {
            Kind::Contribution => Body::Contribution {
                property,
                value,
                from,
                to,
            },
            Kind::Correction(replaces) => Body::Correction {
                property,
                value,
                from,
                to,
                replaces: ids(replaces),
            },
            Kind::Retraction(targets) => Body::Retraction {
                targets: ids(targets),
            },
            Kind::End => Body::End {
                property,
                at: from.expect("an End has a date"),
            },
            Kind::Bound(targets) => Body::Bound {
                targets: targets
                    .iter()
                    .map(|(place, side)| (StatementId(*place), *side))
                    .collect(),
                at: from.expect("a Bound statement has a date"),
            },
            Kind::Replacement => Body::Replacement { newer: EdgeId(2) },
            Kind::Alias => Body::Alias {
                name: self.value.into(),
            },
        }
    }
    pub fn of(self, property: &'static str) -> Said {
        Said {
            property: named(property),
            ..self
        }
    }
    /// It is about whether the Edge holds.
    pub fn of_holds(self) -> Said {
        Said {
            property: Property::Holds,
            ..self
        }
    }
    pub fn on(self, place: Place) -> Said {
        Said { place, ..self }
    }
    pub fn place(&self) -> Place {
        self.place
    }
    pub fn from(self, period: Period) -> Said {
        Said {
            from: stated(period),
            ..self
        }
    }
    /// Its `from` is a date taken from the Reference time, as on an undated
    /// change.
    pub fn undated(self) -> Said {
        Said {
            from: self.from.map(|date| Date {
                from_reference: true,
                ..date
            }),
            ..self
        }
    }
    pub fn until(self, period: Period) -> Said {
        Said {
            to: stated(period),
            ..self
        }
    }
    pub fn reference(self, at: Instant) -> Said {
        Said {
            reference: Some(at),
            ..self
        }
    }
    pub fn authority(self, authority: i32) -> Said {
        Said { authority, ..self }
    }
    pub fn recorded(self, at: Instant) -> Said {
        Said {
            recorded: Some(at),
            ..self
        }
    }
    pub fn retracted(self, at: Instant) -> Said {
        Said {
            retracted: Some(at),
            ..self
        }
    }
}

/// The Statements in stored order, each with its place as its ID. One that gives no Reference time has an
/// instant in December, in stored order, so a test of undated Contributions
/// gives its own. One that gives no Recorded time has its Reference time.
pub fn history(said: &[Said]) -> History {
    let mut history = History::default();
    for (i, said) in said.iter().enumerate() {
        let order = i8::try_from(i).expect("a short history");
        let episode = EpisodeId(i as u128);
        let reference = said.reference.unwrap_or(midnight(12, 1 + order));
        history.episodes.insert(
            episode,
            Episode {
                reference,
                authority: said.authority,
                retracted: said.retracted,
            },
        );
        history.statements.push(Statement {
            id: StatementId(i as u128),
            place: said.place,
            episode,
            recorded: said.recorded.unwrap_or(reference),
            number: i as u64,
            position: 0,
            body: said.body(),
        });
    }
    history
}

pub fn named(property: &str) -> Property {
    Property::Named(PropertyName(property.into()))
}

pub fn run(value: &str, from: Option<Period>, to: Option<Period>) -> Run {
    Run {
        value: Value(value.into()),
        from,
        to,
    }
}

/// Asserts all of the belief held now about the Node, which has only `p`.
#[track_caller]
pub fn reads(said: &[Said], runs: &[Run]) {
    reads_at(&history(said), None, runs);
}

/// As [`reads`], at a known-at. No runs means that `p` has no entry.
#[track_caller]
pub fn reads_at(history: &History, known_at: Option<Instant>, runs: &[Run]) {
    let belief = belief(history, NODE, known_at);
    let expected = if runs.is_empty() {
        BTreeMap::new()
    } else {
        BTreeMap::from([(named("p"), runs.to_vec())])
    };
    assert_eq!(belief.properties, expected);
    assert!(belief.aliases.is_empty());
}

/// Asserts all of the belief held now about an Edge: when it holds, and what its
/// `p` reads.
#[track_caller]
pub fn edge_reads(said: &[Said], edge: Place, holds: &[Dates], p: &[Run]) {
    edge_reads_at(&history(said), edge, None, holds, p);
}

/// The start and the end of a run.
pub type Dates = (Option<Period>, Option<Period>);

/// As [`edge_reads`], at a known-at.
#[track_caller]
pub fn edge_reads_at(
    history: &History,
    edge: Place,
    known_at: Option<Instant>,
    holds: &[Dates],
    p: &[Run],
) {
    let holds: Vec<Run> = holds
        .iter()
        .map(|&(from, to)| run("true", from, to))
        .collect();
    let mut expected = BTreeMap::from([(Property::Holds, holds), (named("p"), p.to_vec())]);
    expected.retain(|_, runs| !runs.is_empty());
    let belief = belief(history, edge, known_at);
    assert_eq!(belief.properties, expected);
    assert!(belief.aliases.is_empty());
}
