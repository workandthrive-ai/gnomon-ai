//! The data that the merge function and the reference model both take and
//! return: Statements, calls, belief and refusals (ADR-0062, ADR-0066). The
//! rules over this data are in `RULES.md`, in this folder.
//!
//! The two sides are written apart, each from `RULES.md`, and neither reads
//! the other's code. This module and that file are all they share. So nothing
//! here decides anything: it holds data, and how a date's period is laid out.
//! A helper that both sides want and that applies a rule is written twice.
//!
//! # Where this lives, and why
//!
//! The merge function is private to `crates/gnomon`, and the model is in
//! `crates/gnomon-model`, which `crates/gnomon` tests against. The types are
//! here, in `gnomon-model`, for three reasons.
//!
//! - In `crates/gnomon` they would have to be public for `gnomon-model` to see
//!   them, and the new core is on no Surface yet, the Rust API included. The
//!   model would also depend on the crate that holds the merge function, and
//!   bring in every dependency of that crate.
//! - A copy on each side, with a conversion in the test, could differ in a way
//!   the conversion hides.
//! - Here they need only the standard library, as the rest of the crate does.
//!
//! The feature `model`, on by default, guards the new reference model. The
//! change that adds the merge function also adds this line to the
//! `[dependencies]` of `crates/gnomon/Cargo.toml`, and leaves the
//! dev-dependency as it is:
//!
//! ```toml
//! gnomon-model = { path = "../gnomon-model", default-features = false }
//! ```
//!
//! Then gnomon sees the model in its tests only, and `cargo build -p gnomon`
//! fails if the merge function names it. The line is not there yet because
//! Cargo warns of a dependency that nothing uses.
//!
//! # How each side uses it
//!
//! Both sides have the same two entry points, under names of their own:
//!
//! | Takes | Returns | Rules |
//! |---|---|---|
//! | [`History`], [`Place`], a known-at `Option<Instant>` | [`Belief`] | "What counts" to "Aliases" |
//! | [`History`], [`Call`] | `Result<Vec<NewStatement>, Refusal>` | "What a call stores" |
//!
//! - A known-at of `None` reads what is believed now.
//! - The merge function goes in a new private module of `crates/gnomon`. It may
//!   take less than a whole History, such as one property's Statements. The
//!   version of the merge that a saved belief records (ADR-0062) is its own.
//! - The model goes in a new module of this crate, behind
//!   `#[cfg(feature = "model")]`. It picks a winner for one property at one
//!   instant, and builds a [`Belief`] from the instants that matter, which
//!   "Instants that matter" in `RULES.md` lists.
//! - The random histories are compared in a `#[cfg(test)]` module of
//!   `crates/gnomon`, which sees both. A [`Belief`], a list of [`NewStatement`]
//!   and a [`Refusal`] are each compared with `==`.
//!
//! The older model, at the root of this crate, is the old core's and uses none
//! of this.

use std::collections::{BTreeMap, BTreeSet};

/// Microseconds in a day.
const DAY: i64 = 86_400_000_000;

/// One microsecond of the Valid-time axis, and of Recorded time. Time is whole
/// microseconds, as `timestamptz` stores it, so the instant just before another
/// is one microsecond earlier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Instant(i64);

impl Instant {
    /// The first instant of the year -9999. Every [`Instant`] a caller can make
    /// lies from here to [`Instant::MAX`], which covers every time gnomon
    /// stores.
    pub const MIN: Instant = Instant(-377_705_116_800_000_000);
    /// The last instant of the year 9999.
    pub const MAX: Instant = Instant(253_402_300_799_999_999);

    /// The instant this many microseconds after 1970-01-01T00:00:00Z, or `None`
    /// outside the years -9999 to 9999.
    pub fn from_microsecond(us: i64) -> Option<Instant> {
        (Self::MIN..=Self::MAX)
            .contains(&Instant(us))
            .then_some(Instant(us))
    }

    /// Microseconds after 1970-01-01T00:00:00Z.
    pub fn microsecond(self) -> i64 {
        self.0
    }

    /// The instant one microsecond earlier. Before [`Instant::MIN`] it is an
    /// instant at which nothing is stated to begin or end.
    pub fn just_before(self) -> Instant {
        Instant(self.0 - 1)
    }
}

/// How finely a date is stated, coarsest first, so a finer one is greater
/// (ADR-0008). A date nobody stated is `None` where a date is optional.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Precision {
    Year,
    Month,
    Day,
    Instant,
}

/// A year, month or day of the proleptic Gregorian calendar in UTC, or a
/// single instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Period {
    start: Instant,
    precision: Precision,
}

impl Period {
    /// The period of `precision` that `instant` lies in.
    pub fn containing(instant: Instant, precision: Precision) -> Period {
        let day = instant.0.div_euclid(DAY);
        let start = match precision {
            Precision::Instant => instant,
            Precision::Day => Instant(day * DAY),
            Precision::Month => {
                let (year, month) = year_and_month(day);
                first_of_month(year, month)
            }
            Precision::Year => first_of_month(year_and_month(day).0, 1),
        };
        Period { start, precision }
    }

    /// Its first instant. A date begins or ends a Valid time here, whatever its
    /// precision.
    pub fn start(self) -> Instant {
        self.start
    }

    pub fn precision(self) -> Precision {
        self.precision
    }

    /// Its last instant, which is its first one when the precision is
    /// [`Precision::Instant`].
    pub fn last(self) -> Instant {
        let next = match self.precision {
            Precision::Instant => return self.start,
            Precision::Day => Instant(self.start.0 + DAY),
            Precision::Month => match year_and_month(self.start.0.div_euclid(DAY)) {
                (year, 12) => first_of_month(year + 1, 1),
                (year, month) => first_of_month(year, month + 1),
            },
            Precision::Year => {
                first_of_month(year_and_month(self.start.0.div_euclid(DAY)).0 + 1, 1)
            }
        };
        next.just_before()
    }

    /// Whether `instant` is in the period.
    pub fn contains(self, instant: Instant) -> bool {
        (self.start..=self.last()).contains(&instant)
    }
}

/// The year and the month, from 1, of a day counted from 1970-01-01. The
/// calendar repeats every 400 years of 146,097 days, and counting a year from
/// March puts the leap day last.
fn year_and_month(day: i64) -> (i64, i64) {
    let day = day + 719_468;
    let (cycle, day) = (day.div_euclid(146_097), day.rem_euclid(146_097));
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let from_march = (5 * day + 2) / 153;
    let month = (from_march + 2) % 12 + 1;
    (cycle * 400 + year + i64::from(month <= 2), month)
}

/// The first instant of a month, the inverse of [`year_and_month`].
fn first_of_month(year: i64, month: i64) -> Instant {
    let year = year - i64::from(month <= 2);
    let (cycle, year) = (year.div_euclid(400), year.rem_euclid(400));
    let from_march = (month + 9) % 12;
    let day = 365 * year + year / 4 - year / 100 + (153 * from_march + 2) / 5;
    Instant((cycle * 146_097 + day - 719_468) * DAY)
}

/// A date as a Statement or a call states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Date {
    pub period: Period,
    /// It was taken from the Episode's Reference time and not from its words,
    /// as on an undated change.
    pub from_reference: bool,
}

/// The start or the end of a Valid time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    From,
    To,
}

/// An ID is opaque: the rules compare two for equality and never for order.
/// The derived order is for use as a key. 128 bits hold a UUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u128);

/// As [`NodeId`], for an Edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EdgeId(pub u128);

/// As [`NodeId`], for an Episode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EpisodeId(pub u128);

/// As [`NodeId`], for a Statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StatementId(pub u128);

/// What a Statement is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Place {
    Node(NodeId),
    Edge(EdgeId),
}

/// The name of a property of a Node or an Edge.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PropertyName(pub String);

/// What a value is of. `Holds` sorts after every named property.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Property {
    Named(PropertyName),
    /// Whether an Edge holds. Its value is always [`Value::held`]. A Node has
    /// none.
    Holds,
}

/// A value, opaque to the rules: two are the same when their text is equal.
/// The caller gives equal values one text, such as canonical JSON. There is no
/// value for "nothing", which only an End of validity and a Replacement give.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Value(pub String);

impl Value {
    /// The value of [`Property::Holds`].
    pub fn held() -> Value {
        Value("true".into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Episode {
    pub reference: Instant,
    /// 0 when the consumer gave none.
    pub authority: i32,
    /// The Recorded time of its Episode Retraction.
    pub retracted: Option<Instant>,
}

/// A stored Statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub id: StatementId,
    pub place: Place,
    pub episode: EpisodeId,
    /// Its Recorded time: when gnomon received the Episode, if the Episode was
    /// waiting to be processed, and otherwise the time of the write. So a
    /// Statement stored later can have an earlier one.
    pub recorded: Instant,
    /// The number the write took from its Scope's counter (ADR-0064).
    pub number: u64,
    /// Its place among the Statements of that write, from 0.
    pub position: u32,
    pub body: Body,
}

/// The six kinds of Statement. An Alias is a second form of Contribution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Contribution {
        property: Property,
        value: Value,
        from: Option<Date>,
        to: Option<Date>,
    },
    /// A Contribution of one name a Node is known by, as the Episode spells it.
    /// It has no Valid time, and is only on a Node.
    Alias {
        name: String,
    },
    Correction {
        property: Property,
        value: Value,
        from: Option<Date>,
        to: Option<Date>,
        /// The Statements it replaces, some of them of other properties.
        replaces: BTreeSet<StatementId>,
    },
    Retraction {
        targets: BTreeSet<StatementId>,
    },
    /// An End of validity.
    End {
        property: Property,
        at: Date,
    },
    /// A Bound statement: the sides it moves, and the date it moves them to.
    Bound {
        targets: BTreeSet<(StatementId, Side)>,
        at: Date,
    },
    /// The Edge it is about was replaced by the Edge `newer`.
    Replacement {
        newer: EdgeId,
    },
}

/// What is stored when a read or a call is computed. What an Erasure removed
/// is not in it, and no remaining Statement names it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    pub episodes: BTreeMap<EpisodeId, Episode>,
    /// In any order. [`Statement::number`] and [`Statement::position`] give the
    /// order in which they were stored.
    pub statements: Vec<Statement>,
}

/// One call to the Store about one Node or Edge. An `at` of type [`Instant`] is
/// where the caller looked, and a `saw` is what current belief read there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// Values over the dates the Episode stated. A repeat is one of these, and
    /// nothing marks it. An Edge may have no values: the call also says that it
    /// holds.
    Contribute {
        place: Place,
        episode: EpisodeId,
        values: BTreeMap<PropertyName, Value>,
        from: Option<Date>,
        to: Option<Date>,
    },
    /// The Node is known by `name`.
    AddAlias {
        node: NodeId,
        episode: EpisodeId,
        name: String,
    },
    /// What the caller saw was wrong, and these are the right values. On an
    /// Edge, the caller also saw that it held, and may give no values, to
    /// correct when it held.
    Correct {
        place: Place,
        episode: EpisodeId,
        at: Instant,
        values: BTreeMap<PropertyName, Corrected>,
        from: Option<Date>,
        to: Option<Date>,
    },
    /// What the caller saw was never true. Naming [`Property::Holds`], seen as
    /// [`Value::held`], says so of the Edge.
    Retract {
        place: Place,
        episode: EpisodeId,
        at: Instant,
        saw: BTreeMap<Property, Value>,
    },
    /// The Node was never known by `name`.
    RetractAlias {
        node: NodeId,
        episode: EpisodeId,
        name: String,
    },
    /// The value the caller saw begins or ends at another date. This stores a
    /// Bound statement.
    MoveDate {
        place: Place,
        episode: EpisodeId,
        at: Instant,
        property: Property,
        side: Side,
        /// The date read on that side.
        saw: Period,
        to: Date,
    },
    /// The properties stopped being true at a date.
    End {
        place: Place,
        episode: EpisodeId,
        properties: BTreeSet<Property>,
        at: Date,
    },
    /// One Edge replaced another.
    Replace {
        older: EdgeId,
        newer: EdgeId,
        episode: EpisodeId,
    },
}

/// One property of a [`Call::Correct`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Corrected {
    /// The value read there, or `None` when the property read nothing.
    pub saw: Option<Value>,
    pub value: Value,
}

/// A Statement that a call stores. The write gives it an ID, a Recorded time
/// and a number, and its index in the list is its position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewStatement {
    pub place: Place,
    pub body: Body,
}

/// Why a call stores nothing. "What a call stores" in `RULES.md` gives the
/// order in which a call is checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The Episode is retracted, or is not stored.
    EpisodeGone,
    /// The dates would leave a Valid time whose start is at or after its end.
    NoTime,
    /// Current belief does not read what the caller saw.
    Changed,
    /// The call says nothing, or there is nothing for it to act on.
    Nothing,
}

/// What is believed about one Node or Edge, as of one known-at, over all of
/// Valid time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Belief {
    /// The runs of each property, earliest first. A property that never reads a
    /// value has no entry. An Edge has an entry for [`Property::Holds`] while
    /// it ever holds, which a Surface does not show as a property.
    pub properties: BTreeMap<Property, Vec<Run>>,
    /// The Aliases of a Node, spelled as "Aliases" in `RULES.md` says.
    pub aliases: BTreeSet<String>,
}

/// An unbroken stretch of Valid time over which one property reads one value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub value: Value,
    /// The first instant at which it reads the value is the start of this
    /// period. `None` is open.
    pub from: Option<Period>,
    /// The first instant at which it no longer does is the start of this
    /// period. `None` is open.
    pub to: Option<Period>,
}
