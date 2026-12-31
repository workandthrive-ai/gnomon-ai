//! PROTOTYPE, see `RULES.md` in this folder. The data that the rough merge
//! (`merge`) and the separate model (`model`) both take. It holds no rule
//! beyond how a date's period is laid out, so that the two share no logic.

pub mod merge;
pub mod model;

/// A day of the Valid-time axis. Dates lie in `0..DAYS`.
pub type Day = i64;

/// Reads are compared on the days `0..DAYS`.
pub const DAYS: Day = 40;

/// How finely a date is stated, coarsest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Precision {
    Month,
    Week,
    Day,
}

/// A stated date: the first day of its period, and its precision. Here a month
/// is 8 days and a week is 4, so periods nest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At {
    pub day: Day,
    pub precision: Precision,
}

impl At {
    /// The period of `precision` that `day` lies in.
    pub fn new(day: Day, precision: Precision) -> At {
        At {
            day: day - day.rem_euclid(Self::length(precision)),
            precision,
        }
    }

    pub fn length(precision: Precision) -> Day {
        match precision {
            Precision::Month => 8,
            Precision::Week => 4,
            Precision::Day => 1,
        }
    }
}

/// A date as a statement holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Date {
    pub at: At,
    /// It came from the Episode's Reference time, not from its words.
    pub from_reference: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Property {
    Name,
    Title,
    /// Whether an Edge holds. A Node has none. No read returns it.
    Holds,
}

impl Property {
    pub const ALL: [Property; 3] = [Property::Name, Property::Title, Property::Holds];
}

/// An opaque value. `Holds` always has the value [`HELD`].
pub type Value = &'static str;

pub const HELD: Value = "held";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    From,
    To,
}

#[derive(Clone, Copy, Debug)]
pub struct Episode {
    pub reference: Day,
    pub authority: i64,
}

/// Places `0..nodes` are Nodes. The rest, up to `places`, are Edges.
#[derive(Clone, Debug)]
pub struct World {
    pub episodes: Vec<Episode>,
    pub nodes: usize,
    pub places: usize,
}

/// What one Episode said about one place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    pub place: usize,
    pub episode: usize,
    /// The transaction that stored it, its Recorded time.
    pub tx: usize,
    pub body: Body,
}

/// Statements are named by their index in the slice that holds them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Contribution {
        property: Property,
        value: Value,
        from: Option<Date>,
        to: Option<Date>,
    },
    Correction {
        property: Property,
        value: Value,
        from: Option<Date>,
        to: Option<Date>,
        /// The statements it replaces.
        replaces: Vec<usize>,
    },
    Retraction {
        targets: Vec<usize>,
    },
    End {
        property: Property,
        at: Date,
    },
    Bound {
        targets: Vec<(usize, Side)>,
        at: Date,
    },
    /// The Edge `place` was replaced by the Edge `newer`.
    Replacement {
        newer: usize,
    },
}

/// One call to the Store. A `day` names what the caller saw there.
#[derive(Clone, Debug)]
pub enum Op {
    /// Values for one place over the dates the Episode stated. A repeat is one
    /// of these; nothing marks it.
    Contribute {
        place: usize,
        episode: usize,
        values: Vec<(Property, Value)>,
        from: Option<Date>,
        to: Option<Date>,
    },
    Correct {
        place: usize,
        episode: usize,
        day: Day,
        values: Vec<(Property, Value)>,
        from: Option<Date>,
        to: Option<Date>,
    },
    Retract {
        place: usize,
        episode: usize,
        day: Day,
        /// The properties the caller saw and says were never true.
        properties: Vec<Property>,
    },
    MoveDate {
        place: usize,
        episode: usize,
        day: Day,
        property: Property,
        side: Side,
        at: Date,
    },
    End {
        place: usize,
        episode: usize,
        properties: Vec<Property>,
        at: Date,
    },
    Replace {
        older: usize,
        newer: usize,
        episode: usize,
    },
}

/// Which Episodes are gone from a read.
#[derive(Clone, Debug, Default)]
pub struct Gone {
    /// Retracted Episodes, with the Recorded time of each Retract Episode.
    pub retracted: Vec<(usize, usize)>,
    pub erased: Vec<usize>,
}

impl Gone {
    /// Whether Episode `e` counts in a read after `k` transactions.
    pub fn stands(&self, e: usize, k: usize) -> bool {
        !self.erased.contains(&e) && !self.retracted.iter().any(|&(x, t)| x == e && t < k)
    }
}

/// What one property of one place reads on one day: the value, and the start
/// and end of the run of days that read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub value: Value,
    pub from: Option<At>,
    pub to: Option<At>,
}
