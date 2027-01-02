//! What one property reads at every instant, from the statements added so far.

use std::collections::BTreeMap;

use gnomon_model::statement::{Instant, Period, Value};

use super::Rank;

/// The time of a statement or a run: the instants from the start of `from` up
/// to, and not including, the start of `to`. A side that is `None` is open.
#[derive(Clone, Copy)]
pub(super) struct Time {
    pub(super) from: Option<Period>,
    pub(super) to: Option<Period>,
}

impl Time {
    /// Whether it starts at or after its end.
    pub(super) fn is_empty(self) -> bool {
        matches!((self.from, self.to), (Some(from), Some(to)) if from.start() >= to.start())
    }

    fn covers(self, at: Instant) -> bool {
        self.from.is_none_or(|from| from.start() <= at) && self.to.is_none_or(|to| at < to.start())
    }

    /// Whether the two have an instant in common.
    pub(super) fn overlaps(self, other: Time) -> bool {
        let crossed = Time {
            from: self.from,
            to: other.to,
        };
        let back = Time {
            from: other.from,
            to: self.to,
        };
        ![self, other, crossed, back].into_iter().any(Time::is_empty)
    }
}

/// One property over all of Valid time, cut into stretches with one statement
/// on top of each.
pub(super) struct Timeline<'a> {
    /// The highest-ranked statement and its value from each instant on, up to
    /// the next one in the map. The key `None` is before every instant, and
    /// sorts before them.
    stretches: BTreeMap<Option<Instant>, Option<(Rank, &'a Value)>>,
    /// The finest date that starts a statement at each instant.
    starts: BTreeMap<Instant, Period>,
    /// The finest date that ends a statement at each instant.
    ends: BTreeMap<Instant, Period>,
}

impl Default for Timeline<'_> {
    fn default() -> Self {
        Timeline {
            stretches: BTreeMap::from([(None, None)]),
            starts: BTreeMap::new(),
            ends: BTreeMap::new(),
        }
    }
}

impl<'a> Timeline<'a> {
    pub(super) fn add(&mut self, rank: Rank, value: &'a Value, time: Time) {
        for (dates, date) in [(&mut self.starts, time.from), (&mut self.ends, time.to)] {
            if let Some(date) = date {
                let finest = dates.entry(date.start()).or_insert(date);
                if date.precision() > finest.precision() {
                    *finest = date;
                }
            }
        }
        if time.is_empty() {
            return;
        }
        let from = time.from.map(Period::start);
        let to = time.to.map(Period::start);
        for cut in [from, to].into_iter().flatten() {
            let before = self.stretches.range(..=Some(cut)).next_back();
            let on_top = before.and_then(|(_, on_top)| *on_top);
            self.stretches.entry(Some(cut)).or_insert(on_top);
        }
        for (start, on_top) in self.stretches.range_mut(from..) {
            if to.is_some() && *start >= to {
                break;
            }
            if on_top.is_none_or(|(highest, _)| rank > highest) {
                *on_top = Some((rank, value));
            }
        }
    }

    /// The runs that read a value, earliest first.
    pub(super) fn runs(&self) -> Vec<(&'a Value, Time)> {
        let mut runs = Vec::new();
        let mut reading: Option<(&'a Value, Option<Instant>)> = None;
        for (start, on_top) in &self.stretches {
            let value = on_top.map(|(_, value)| value);
            if value == reading.map(|(value, _)| value) {
                continue;
            }
            if let Some((value, from)) = reading {
                runs.push((value, self.dated(from, *start)));
            }
            reading = value.map(|value| (value, *start));
        }
        if let Some((value, from)) = reading {
            runs.push((value, self.dated(from, None)));
        }
        runs
    }

    /// The run around an instant, when it reads a value.
    pub(super) fn around(&self, at: Instant) -> Option<(&'a Value, Time)> {
        self.runs().into_iter().find(|(_, run)| run.covers(at))
    }

    /// The time of a run between two instants where the reading changes. A
    /// start takes the finest date that starts there, and only when there is
    /// none the finest that ends there. An end does the opposite.
    fn dated(&self, from: Option<Instant>, to: Option<Instant>) -> Time {
        let date = |at, first: &BTreeMap<Instant, Period>, second: &BTreeMap<Instant, Period>| {
            let date = first.get(&at).or_else(|| second.get(&at)).copied();
            date.expect("a reading changes only where a date starts")
        };
        Time {
            from: from.map(|at| date(at, &self.starts, &self.ends)),
            to: to.map(|at| date(at, &self.ends, &self.starts)),
        }
    }
}
