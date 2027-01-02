//! What one property reads at every instant, from the statements added so far.

use std::collections::BTreeMap;

use gnomon_model::statement::{Instant, Period, Side, Value};

use super::Rank;

/// The time of a statement or a run: the instants from the start of `from` up
/// to, and not including, the start of `to`. A side that is `None` is open.
#[derive(Clone, Copy)]
pub(super) struct Time {
    pub(super) from: Option<Period>,
    pub(super) to: Option<Period>,
}

impl Time {
    pub(super) const ALWAYS: Time = Time {
        from: None,
        to: None,
    };

    /// Whether it starts at or after its end.
    pub(super) fn is_empty(self) -> bool {
        matches!((self.from, self.to), (Some(from), Some(to)) if from.start() >= to.start())
    }

    pub(super) fn covers(self, at: Instant) -> bool {
        self.covers_from(Some(at))
    }

    /// Whether it covers an instant, or what is before every date for `None`.
    fn covers_from(self, at: Option<Instant>) -> bool {
        self.from.map(Period::start) <= at && self.to.is_none_or(|to| at < Some(to.start()))
    }

    pub(super) fn on(self, side: Side) -> Option<Period> {
        match side {
            Side::From => self.from,
            Side::To => self.to,
        }
    }

    pub(super) fn with(mut self, side: Side, date: Period) -> Time {
        match side {
            Side::From => self.from = Some(date),
            Side::To => self.to = Some(date),
        }
        self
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

/// The instant just inside a date that starts at `start` on this side of a time.
pub(super) fn just_inside(side: Side, start: Instant) -> Instant {
    match side {
        Side::From => start,
        Side::To => start.just_before(),
    }
}

/// That a statement is rejected over a time.
#[derive(Clone, Copy)]
pub(super) struct Rejection {
    /// The Correction that rejects it, by its index in stored order, or `None`
    /// for a Retraction.
    pub(super) correction: Option<usize>,
    pub(super) time: Time,
    /// The date of an End of validity where the rejection stops, when that is a
    /// finer end that a Correction takes back. The statement reads again from
    /// there where the End is left out.
    pub(super) stops_at_end: Option<Period>,
}

/// One property over all of Valid time, cut into stretches with one statement
/// on top of each.
pub(super) struct Timeline<'a> {
    /// The highest-ranked statement that is not rejected, and its value, from
    /// each instant on, up to the next one in the map. The key `None` is before
    /// every instant, and sorts before them.
    stretches: BTreeMap<Option<Instant>, Option<(Rank, Option<&'a Value>)>>,
    /// The finest date that starts something at each instant.
    starts: Finest,
    /// The finest date that ends something at each instant.
    ends: Finest,
}

impl<'a> Timeline<'a> {
    /// A property with no statement added yet, and the stated times of all its
    /// Corrections. Each marks where a rejection begins and ends, whatever
    /// becomes of the Correction, so its start can end a run and its end can
    /// start one.
    pub(super) fn new(corrections: &[Time]) -> Self {
        let mut timeline = Timeline {
            stretches: BTreeMap::from([(None, None)]),
            starts: Finest::default(),
            ends: Finest::default(),
        };
        for time in corrections {
            timeline.ends.extend(time.from);
            timeline.starts.extend(time.to);
        }
        timeline
    }

    /// Adds a statement with the value it gives, if any, and what rejects it.
    pub(super) fn add(
        &mut self,
        rank: Rank,
        value: Option<&'a Value>,
        time: Time,
        rejections: &[Rejection],
    ) {
        let rejected = |at| rejections.iter().any(|by| by.time.covers_from(at));
        let holds = |side, date: &Period| !rejected(Some(just_inside(side, date.start())));
        self.starts
            .extend(time.from.filter(|date| holds(Side::From, date)));
        self.ends
            .extend(time.to.filter(|date| holds(Side::To, date)));
        self.starts
            .extend(rejections.iter().filter_map(|by| by.stops_at_end));
        if time.is_empty() {
            return;
        }
        for time in rejections.iter().map(|by| by.time).chain([time]) {
            for date in [time.from, time.to].into_iter().flatten() {
                self.cut(date.start());
            }
        }
        let from = time.from.map(Period::start);
        for (start, on_top) in self.stretches.range_mut(from..) {
            if !time.covers_from(*start) {
                break;
            }
            if !rejected(*start) && on_top.is_none_or(|(highest, _)| rank > highest) {
                *on_top = Some((rank, value));
            }
        }
    }

    /// Makes a stretch start at `at`.
    fn cut(&mut self, at: Instant) {
        let before = self.stretches.range(..=Some(at)).next_back();
        let on_top = before.and_then(|(_, on_top)| *on_top);
        self.stretches.entry(Some(at)).or_insert(on_top);
    }

    /// Every run, earliest first, those that read nothing included.
    pub(super) fn runs(&self) -> Vec<(Option<&'a Value>, Time)> {
        let mut changes: Vec<(Option<&'a Value>, Option<Instant>)> = Vec::new();
        for (start, on_top) in &self.stretches {
            let value = on_top.and_then(|(_, value)| value);
            if changes.last().is_none_or(|(before, _)| *before != value) {
                changes.push((value, *start));
            }
        }
        let ends = changes.iter().skip(1).map(|(_, start)| *start);
        (changes.iter())
            .zip(ends.chain([None]))
            .map(|((value, from), to)| (*value, self.dated(*from, to)))
            .collect()
    }

    /// The run around an instant.
    pub(super) fn around(&self, at: Instant) -> (Option<&'a Value>, Time) {
        (self.runs().into_iter())
            .find(|(_, run)| run.covers(at))
            .expect("the runs cover every instant")
    }

    /// The time of a run between two instants where the reading changes. A
    /// start takes the finest date that starts there, and only when there is
    /// none the finest that ends there. An end does the opposite.
    fn dated(&self, from: Option<Instant>, to: Option<Instant>) -> Time {
        let date = |at, first: &Finest, second: &Finest| {
            (first.at(at).or_else(|| second.at(at)))
                .expect("a reading changes only where a date starts")
        };
        Time {
            from: from.map(|at| date(at, &self.starts, &self.ends)),
            to: to.map(|at| date(at, &self.ends, &self.starts)),
        }
    }
}

/// The finest date added that starts at each instant.
#[derive(Default)]
struct Finest(BTreeMap<Instant, Period>);

impl Extend<Period> for Finest {
    fn extend<T: IntoIterator<Item = Period>>(&mut self, dates: T) {
        for date in dates {
            let finest = self.0.entry(date.start()).or_insert(date);
            if date.precision() > finest.precision() {
                *finest = date;
            }
        }
    }
}

impl Finest {
    fn at(&self, at: Instant) -> Option<Period> {
        self.0.get(&at).copied()
    }
}
