//! PROTOTYPE, see `FINDINGS.md`. The merge and Erasure rules as one pass over
//! a log of rows, to compare with the model of the parent module.
//!
//! It differs in three ways:
//!
//! - A bound that a write takes from another Episode is stored on the write
//!   itself, not as a bound statement for each supplier. It holds while a
//!   standing Episode states that instant for a place it may come from.
//! - A statement of a bound is one row that names every bound it moves. The
//!   rows apply in the order they were recorded, and one applies whole or not
//!   at all, so no set of held groups has to be solved. Where two cannot both
//!   be true, the lower-ranked one is held and the pass runs again.
//! - A Kind's rule is fixed while anything is stored, so no row records it.
//!
//! The merge itself, which picks a winner for each property and day, is the
//! same. It also covers what that model does not: the precision of a bound
//! (ADR-0008), Corrections, and Edges that take a bound from each other.

use std::collections::BTreeSet;

use super::{
    Case, Day, Episode, Erased, Erasure, HOLDS, Outcome, Property, Read, Rule, Side, Step, Tx,
    Value, instant, writer,
};

/// How finely a bound is stated, coarsest first. A bound stores the start of
/// its period, and here a week is 4 days and a month 8.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Precision {
    Month,
    Week,
    Day,
}

/// A stated bound: the first day of its period, and its precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At {
    pub day: Day,
    pub precision: Precision,
}

impl At {
    /// The period of `precision` that `day` lies in.
    pub fn new(day: Day, precision: Precision) -> At {
        let length = match precision {
            Precision::Month => 8,
            Precision::Week => 4,
            Precision::Day => 1,
        };
        At {
            day: day - day.rem_euclid(length),
            precision,
        }
    }

    fn day(day: Day) -> At {
        At::new(day, Precision::Day)
    }
}

/// A Valid time: a start and an end, each `None` where unknown or open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub from: Option<At>,
    pub to: Option<At>,
}

impl Span {
    fn side(self, side: Side) -> Option<At> {
        match side {
            Side::From => self.from,
            Side::To => self.to,
        }
    }

    fn with(mut self, side: Side, at: At) -> Span {
        match side {
            Side::From => self.from = Some(at),
            Side::To => self.to = Some(at),
        }
        self
    }

    pub fn is_empty(self) -> bool {
        matches!((self.from, self.to), (Some(a), Some(b)) if a.day >= b.day)
    }

    pub fn covers(self, d: Day) -> bool {
        self.from.is_none_or(|a| a.day <= d) && self.to.is_none_or(|b| d < b.day)
    }
}

/// A bound a write took from another Episode: the instant, in the precision the
/// Version it was taken from showed, and the places whose rows may state it. Those are the place it was read from and, where that one had taken the
/// same instant, those it took it from: a repeat of an Edge that ends where
/// another starts takes an end that only the other Edge's rows state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Taken {
    pub at: At,
    pub places: BTreeSet<usize>,
    /// What an Erasure found, which the log no longer shows once the rows are
    /// gone: the Retract Episode that left no standing Episode stating it, as
    /// its Recorded time. Only an Erasure sets it.
    pub lapsed: Option<usize>,
    /// The Retract Episodes before this Recorded time are answered for by
    /// `lapsed`: the write that took the bound, or the last Erasure.
    pub judged: usize,
    /// The Episodes ADR-0058 would record as suppliers when the bound was
    /// taken. The merge does not read it. The tests compare with it.
    pub suppliers: BTreeSet<usize>,
}

/// One bound of a row: what its own Episode stated, and what it took. The
/// taken bound applies while it holds, and else the Episode's own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bound {
    pub own: Option<At>,
    pub taken: Option<Taken>,
}

impl Bound {
    fn own(own: Option<At>) -> Bound {
        Bound { own, taken: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// Values and nulls over a Valid time. A Retraction names in `of` the rows
    /// it retracts, and counts only while one of them stands.
    Claim {
        values: Vec<(Property, Value)>,
        from: Bound,
        to: Bound,
        of: Option<Vec<usize>>,
    },
    /// A statement of a bound, over each bound it names.
    Move {
        targets: Vec<(usize, Side)>,
        at: Bound,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub place: usize,
    pub episode: usize,
    pub tx: usize,
    ord: usize,
    pub body: Body,
}

impl Row {
    /// The bounds the row holds.
    pub fn bounds(&self) -> impl Iterator<Item = &Bound> {
        let (a, b) = match &self.body {
            Body::Claim { from, to, .. } => (from, Some(to)),
            Body::Move { at, .. } => (at, None),
        };
        std::iter::once(a).chain(b)
    }
}

/// What one Episode states of one place: values over a Valid time.
#[derive(Clone, Debug)]
pub struct Statement {
    pub place: usize,
    pub episode: usize,
    pub span: Span,
    pub values: Vec<(Property, Value)>,
}

/// One transaction. A `day` names the Version of the place that holds then.
#[derive(Clone, Debug)]
pub enum Op {
    Write(Vec<Statement>),
    /// A write that ends where the Version of `other` starts, as the older of
    /// two Edges that contradict does. What it states of its end is its own.
    WriteUntil {
        statement: Statement,
        other: usize,
        day: Day,
    },
    /// A Correction of a Version, clipped to it: on each side where the
    /// Version's bound is the narrower, it takes that one (#624).
    Correct {
        statement: Statement,
        day: Day,
    },
    End {
        place: usize,
        episode: usize,
        at: At,
    },
    Retract {
        place: usize,
        episode: usize,
        day: Day,
    },
    RetractEpisode(usize),
    /// Erase Episode, within the sequence.
    EraseEpisode(usize),
    SetRule(Rule),
    StateBound {
        place: usize,
        episode: usize,
        day: Day,
        side: Side,
        at: At,
    },
    /// A statement that a Version ends where the Version of `other` starts.
    EndAtStart {
        place: usize,
        episode: usize,
        day: Day,
        other: usize,
        other_day: Day,
    },
    Repeat {
        place: usize,
        episode: usize,
        day: Day,
        span: Span,
    },
}

impl From<&Tx> for Op {
    /// The parent model's transaction, with every bound a day.
    fn from(tx: &Tx) -> Op {
        match *tx {
            Tx::Writes(ref ws) => Op::Write(
                ws.iter()
                    .map(|w| Statement {
                        place: w.node,
                        episode: w.episode,
                        span: Span {
                            from: w.valid.start.map(At::day),
                            to: w.valid.stop.map(At::day),
                        },
                        values: w.values.clone(),
                    })
                    .collect(),
            ),
            Tx::Retract { node, episode, day } => Op::Retract {
                place: node,
                episode,
                day,
            },
            Tx::EndValidity { node, episode, at } => Op::End {
                place: node,
                episode,
                at: At::day(at),
            },
            Tx::RetractEpisode(e) => Op::RetractEpisode(e),
            Tx::SetRule(rule) => Op::SetRule(rule),
            Tx::StateBound {
                node,
                episode,
                day,
                side,
                at,
            } => Op::StateBound {
                place: node,
                episode,
                day,
                side,
                at: At::day(at),
            },
            Tx::Restate {
                node,
                episode,
                day,
                from,
                to,
            } => Op::Repeat {
                place: node,
                episode,
                day,
                span: Span {
                    from: from.map(At::day),
                    to: to.map(At::day),
                },
            },
        }
    }
}

/// The log, and the Episode Retractions as (Episode, Recorded time).
#[derive(Clone, Debug)]
pub struct Log {
    rule: Rule,
    /// A write copies the bounds it takes, as if its Episode had stated them.
    /// The tests compare with it.
    copies: bool,
    pub rows: Vec<Row>,
    retractions: Vec<(usize, usize)>,
    /// The Episodes erased within the sequence, whose rows are gone. A row
    /// keeps its place in `rows`, so that the others' indexes hold.
    erased: Vec<usize>,
}

/// One Version: its Valid time and what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub span: Span,
    pub values: [Value; 2],
}

type Key = (i64, i64, usize, usize);

/// The statement that last moved a bound: its rank, and its row.
#[derive(Clone, Copy)]
struct Mover {
    key: Key,
    row: usize,
}

/// The row of a statement that a higher-ranked one cannot be true beside.
struct GivesWay(usize);

/// What one pass leaves: the Valid time of each row that counts.
pub struct State(pub Vec<Option<Span>>);

const NOTHING: [Value; 2] = [None; 2];

impl Log {
    fn retracted(&self, e: usize, k: usize) -> bool {
        self.retractions.iter().any(|&(x, t)| x == e && t < k)
    }

    fn key(&self, c: &Case, row: &Row) -> Key {
        let Episode {
            authority,
            reference,
            ..
        } = c.ep(row.episode);
        let authority = if self.rule == Rule::Ranked {
            authority
        } else {
            0
        };
        (authority, reference, row.tx, row.ord)
    }

    /// Whether Episode `e` remains and is not retracted after `k` transactions.
    pub fn episode_stands(&self, c: &Case, er: &Erased, k: usize, e: usize) -> bool {
        !er.episode_gone(c, e) && !self.erased.contains(&e) && !self.retracted(e, k)
    }

    /// Whether each row stands after `k` transactions.
    pub fn standing(&self, c: &Case, er: &Erased, k: usize) -> Vec<bool> {
        let mut out: Vec<bool> = vec![];
        for row in &self.rows {
            let of = match &row.body {
                Body::Claim { of: Some(of), .. } => of.iter().any(|&i| out[i]),
                _ => true,
            };
            out.push(row.tx < k && of && self.episode_stands(c, er, k, row.episode));
        }
        out
    }

    /// The finest precision in which a standing row of one of `places` states
    /// the instant `day` itself, if any does.
    pub fn stated(
        &self,
        standing: &[bool],
        places: &BTreeSet<usize>,
        day: Day,
    ) -> Option<Precision> {
        self.rows
            .iter()
            .zip(standing)
            .filter(|&(row, &stands)| stands && places.contains(&row.place))
            .flat_map(|(row, _)| row.bounds())
            .filter_map(|bound| bound.own)
            .filter(|at| at.day == day)
            .map(|at| at.precision)
            .max()
    }

    /// A taken bound as it applies after `k` transactions, if it does: while an
    /// Episode states it, no finer than that Episode does or than it was when
    /// it was taken.
    pub fn holds(&self, standing: &[bool], k: usize, taken: &Taken) -> Option<At> {
        if self.lapsed(taken).is_some_and(|t| t < k) {
            return None;
        }
        let precision = self.stated(standing, &taken.places, taken.at.day)?;
        Some(At {
            day: taken.at.day,
            precision: precision.min(taken.at.precision),
        })
    }

    /// The Recorded time at which a taken bound stopped holding, if it did:
    /// what an Erasure recorded, and else the first Retract Episode since that
    /// left no standing Episode stating it. It does not hold again after that,
    /// whoever states the instant later, so a write to one place never changes
    /// another.
    fn lapsed(&self, taken: &Taken) -> Option<usize> {
        let stated_at = |r: usize| {
            self.rows.iter().any(|row| {
                row.tx <= r
                    && !self.erased.contains(&row.episode)
                    && !self.retracted(row.episode, r + 1)
                    && taken.places.contains(&row.place)
                    && row
                        .bounds()
                        .any(|b| b.own.is_some_and(|at| at.day == taken.at.day))
            })
        };
        taken.lapsed.or_else(|| {
            let since = self.retractions.iter().map(|&(_, r)| r);
            since.filter(|&r| r >= taken.judged && !stated_at(r)).min()
        })
    }

    /// Erases Episode `e` as transaction `now`. An Erasure is the one thing
    /// that updates the taken bounds of other Episodes' rows. Each is judged
    /// while the rows are still there. Then one that no row states any more is
    /// cleared, and one that only rows of retracted Episodes state lapsed with
    /// the last of those Retractions.
    fn erase(&mut self, c: &Case, now: usize, e: usize) {
        let judged: Vec<Vec<Option<usize>>> = self
            .rows
            .iter()
            .map(|row| {
                row.bounds()
                    .map(|b| b.taken.as_ref().and_then(|t| self.lapsed(t)))
                    .collect()
            })
            .collect();
        self.erased.push(e);
        let standing = self.standing(c, &Erased::default(), now + 1);
        let left: Vec<bool> = self
            .rows
            .iter()
            .map(|row| !self.erased.contains(&row.episode))
            .collect();
        let after = |(t, lapsed): (&Taken, Option<usize>)| -> Option<Taken> {
            self.stated(&left, &t.places, t.at.day)?;
            let mut t = t.clone();
            t.judged = now;
            t.lapsed = lapsed;
            if t.lapsed.is_none() && self.stated(&standing, &t.places, t.at.day).is_none() {
                t.lapsed = self
                    .rows
                    .iter()
                    .zip(&left)
                    .filter(|&(row, &left)| left && t.places.contains(&row.place))
                    .filter(|(row, _)| {
                        row.bounds()
                            .any(|b| b.own.is_some_and(|at| at.day == t.at.day))
                    })
                    .filter_map(|(row, _)| {
                        let mine = self.retractions.iter().filter(|(e, _)| *e == row.episode);
                        mine.map(|&(_, t)| t).min()
                    })
                    .max();
            }
            Some(t)
        };
        let settled: Vec<Vec<Option<Taken>>> = self
            .rows
            .iter()
            .zip(judged)
            .map(|(row, judged)| {
                row.bounds()
                    .zip(judged)
                    .map(|(b, lapsed)| b.taken.as_ref().and_then(|t| after((t, lapsed))))
                    .collect()
            })
            .collect();
        for (row, settled) in self.rows.iter_mut().zip(settled) {
            let mut settled = settled.into_iter();
            match &mut row.body {
                Body::Claim { from, to, .. } => {
                    from.taken = settled.next().flatten();
                    to.taken = settled.next().flatten();
                }
                Body::Move { at, .. } => at.taken = settled.next().flatten(),
            }
        }
    }

    /// The bound as it applies: the taken one while it holds, else its own.
    fn resolve(&self, standing: &[bool], k: usize, bound: &Bound) -> Option<At> {
        bound
            .taken
            .as_ref()
            .and_then(|t| self.holds(standing, k, t))
            .or(bound.own)
    }

    /// The Valid time of each row that counts after `k` transactions. Where two
    /// statements of a bound cannot both be true, the lower-ranked one is held
    /// and the pass runs again without it.
    ///
    /// The loop ends: a pass names only a statement that it applied, so never
    /// one already held, and each rerun holds one more of the finitely many
    /// rows.
    pub fn state(&self, c: &Case, er: &Erased, k: usize) -> State {
        let standing = self.standing(c, er, k);
        let mut held = BTreeSet::new();
        loop {
            match self.pass(c, &standing, k, &held) {
                Ok(state) => return state,
                Err(GivesWay(i)) => {
                    let new = held.insert(i);
                    debug_assert!(new, "row {i} gave way twice");
                }
            }
        }
    }

    /// One pass: each standing row that is not held, in the order it was
    /// recorded. A repeat can state a start and an end, in two rows. Where the
    /// start is refused, it is tried once more after the end, which can make
    /// room for it.
    fn pass(
        &self,
        c: &Case,
        standing: &[bool],
        k: usize,
        held: &BTreeSet<usize>,
    ) -> Result<State, GivesWay> {
        let mut valid: Vec<Option<Span>> = vec![];
        let mut moved_by: Vec<[Option<Mover>; 2]> = vec![[None; 2]; self.rows.len()];
        let mut refused: Option<usize> = None;
        for (i, row) in self.rows.iter().enumerate() {
            valid.push(None);
            if !standing[i] || held.contains(&i) {
                continue;
            }
            match &row.body {
                Body::Claim { .. } => {
                    let v = self.claimed(standing, k, i);
                    valid[i] = (!v.is_empty()).then_some(v);
                }
                Body::Move { .. } => {
                    let applied = self.apply(c, (standing, k), &mut valid, &mut moved_by, i)?;
                    let before = refused.take().filter(|&j| self.rows[j].tx == row.tx);
                    if applied && let Some(j) = before {
                        self.apply(c, (standing, k), &mut valid, &mut moved_by, j)?;
                    }
                    refused = (!applied).then_some(i);
                }
            }
        }
        Ok(State(valid))
    }

    /// The Valid time row `i` claims, before any statement of a bound. A
    /// statement claims none.
    fn claimed(&self, standing: &[bool], k: usize, i: usize) -> Span {
        match &self.rows[i].body {
            Body::Claim { from, to, .. } => Span {
                from: self.resolve(standing, k, from),
                to: self.resolve(standing, k, to),
            },
            Body::Move { .. } => Span::default(),
        }
    }

    /// Applies the statement of a bound in row `i` to every bound it names
    /// that is left, or to none of them, and returns whether it did. A higher
    /// rank that set one of them skips it. So does a start at or after an end,
    /// unless a statement of a lower rank set the other bound and the one the
    /// Contribution claims would leave room: then that one gives way. Under
    /// latest-wins every earlier statement ranks lower. A start and an end
    /// stated in one transaction do not displace each other.
    fn apply(
        &self,
        c: &Case,
        (standing, k): (&[bool], usize),
        valid: &mut [Option<Span>],
        moved_by: &mut [[Option<Mover>; 2]],
        i: usize,
    ) -> Result<bool, GivesWay> {
        let row = &self.rows[i];
        let Body::Move { targets, at } = &row.body else {
            return Ok(false);
        };
        let Some(at) = self.resolve(standing, k, at) else {
            return Ok(false);
        };
        let mine = self.key(c, row);
        let targets: Vec<_> = targets
            .iter()
            .filter_map(|&(j, side)| Some((j, side, valid[j]?)))
            .collect();
        let ranked = self.rule == Rule::Ranked;
        let outranked = targets.iter().any(|&(j, side, _)| {
            ranked
                && (c.ep(self.rows[j].episode).authority > mine.0
                    || moved_by[j][side as usize].is_some_and(|by| by.key > mine))
        });
        if outranked {
            return Ok(false);
        }
        let crossed: Vec<_> = targets
            .iter()
            .filter(|&&(_, side, v)| v.with(side, at).is_empty())
            .collect();
        if !crossed.is_empty() {
            let lower: Option<Vec<Mover>> = crossed
                .into_iter()
                .map(|&(j, side, _)| {
                    let other = moved_by[j][1 - side as usize]?;
                    let gives_way = self.rows[other.row].tx != row.tx
                        && (!ranked || other.key < mine)
                        && !self.claimed(standing, k, j).with(side, at).is_empty();
                    gives_way.then_some(other)
                })
                .collect();
            return match lower.and_then(|l| l.into_iter().min_by_key(|m| m.key)) {
                Some(m) => Err(GivesWay(m.row)),
                None => Ok(false),
            };
        }
        for (j, side, v) in targets {
            // The two sides of one row can both be named only where they are
            // one instant, and no Valid time is empty.
            valid[j] = Some(v.with(side, at));
            moved_by[j][side as usize] = Some(Mover { key: mine, row: i });
        }
        Ok(true)
    }

    /// The rows that state property `p` of a place at a day, with the value.
    fn in_effect<'a>(
        &'a self,
        state: &'a State,
        place: usize,
        p: Property,
        d: Day,
    ) -> impl Iterator<Item = (usize, Value)> + 'a {
        self.rows.iter().enumerate().filter_map(move |(i, row)| {
            let Body::Claim { values, .. } = &row.body else {
                return None;
            };
            if row.place != place || !state.0[i].is_some_and(|v| v.covers(d)) {
                return None;
            }
            values.iter().find(|(q, _)| *q == p).map(|&(_, v)| (i, v))
        })
    }

    fn value(&self, c: &Case, state: &State, place: usize, p: Property, d: Day) -> Value {
        self.in_effect(state, place, p, d)
            .max_by_key(|&(i, _)| self.key(c, &self.rows[i]))
            .and_then(|(_, v)| v)
    }

    pub fn values(&self, c: &Case, state: &State, place: usize, d: Day) -> [Value; 2] {
        let is_edge = place >= c.node_scopes.len();
        if is_edge && self.value(c, state, place, Property::Holds, d).is_none() {
            return NOTHING;
        }
        Property::ALL.map(|p| self.value(c, state, place, p, d))
    }

    /// The bounds of the rows of a place that count.
    fn bounds<'a>(
        &'a self,
        state: &'a State,
        place: usize,
    ) -> impl Iterator<Item = (usize, Side, Option<At>)> + 'a {
        self.rows
            .iter()
            .enumerate()
            .filter(move |(_, row)| row.place == place)
            .filter_map(|(i, _)| state.0[i].map(|v| (i, v)))
            .flat_map(|(i, v)| [(i, Side::From, v.from), (i, Side::To, v.to)])
    }

    /// The bound a Version has at `day` on `side`: the finest precision of the
    /// rows with that side there, else of those with the other (ADR-0008).
    fn bound_at(&self, state: &State, place: usize, side: Side, day: Day) -> At {
        let finest = |same: bool| {
            self.bounds(state, place)
                .filter(|&(_, s, _)| (s == side) == same)
                .filter_map(|(_, _, at)| at)
                .filter(|at| at.day == day)
                .map(|at| at.precision)
                .max()
        };
        At {
            day,
            precision: finest(true)
                .or_else(|| finest(false))
                .unwrap_or(Precision::Day),
        }
    }

    /// The Valid time of the Version of a place that holds at `d`.
    fn version(&self, c: &Case, state: &State, place: usize, d: Day) -> Span {
        let here = self.values(c, state, place, d);
        let days = || {
            self.bounds(state, place)
                .filter_map(|(_, _, at)| at)
                .map(|at| at.day)
        };
        let from = days()
            .filter(|&b| b <= d && self.values(c, state, place, b - 1) != here)
            .max();
        let to = days()
            .filter(|&b| d < b && self.values(c, state, place, b) != here)
            .min();
        Span {
            from: from.map(|b| self.bound_at(state, place, Side::From, b)),
            to: to.map(|b| self.bound_at(state, place, Side::To, b)),
        }
    }

    /// The Versions of a place, in order of their days.
    pub fn versions(&self, c: &Case, state: &State, place: usize) -> Vec<Version> {
        let days: BTreeSet<Day> = self
            .bounds(state, place)
            .filter_map(|(_, _, at)| at)
            .map(|at| at.day)
            .collect();
        let before = days.first().map_or(0, |&d| d - 1);
        let mut out: Vec<Version> = vec![];
        for d in std::iter::once(before).chain(days) {
            let values = self.values(c, state, place, d);
            let span = self.version(c, state, place, d);
            if values != NOTHING && out.last().is_none_or(|v| v.span != span) {
                out.push(Version { span, values });
            }
        }
        out
    }

    /// The bound `at` of a Version of `place`, to take.
    fn take(&self, c: &Case, state: &State, k: usize, place: usize, at: Option<At>) -> Bound {
        let Some(At { day, precision }) = at else {
            return Bound::default();
        };
        if self.copies {
            return Bound::own(at);
        }
        // Only a taken bound that still holds passes its places on. One that
        // lapsed is gone, as it is where the Episode was erased.
        let standing = self.standing(c, &Erased::default(), k);
        let mut places = BTreeSet::from([place]);
        for taken in self
            .rows
            .iter()
            .zip(&standing)
            .filter(|&(row, &stands)| stands && row.place == place)
            .flat_map(|(row, _)| row.bounds())
            .filter_map(|bound| bound.taken.as_ref())
            .filter(|taken| taken.at.day == day && self.holds(&standing, k, taken).is_some())
        {
            places.extend(&taken.places);
        }
        // ADR-0058's suppliers: of each bound that lies there now, the Episode
        // whose own it is, or those it was taken from, and the same for each
        // statement that names it.
        let mut suppliers = BTreeSet::new();
        let mut add = |row: &Row, bound: &Bound| {
            if bound.own.is_some_and(|own| own.day == day) {
                suppliers.insert(row.episode);
            }
            if let Some(taken) = bound.taken.as_ref().filter(|t| t.at.day == day) {
                suppliers.extend(&taken.suppliers);
            }
        };
        let there: BTreeSet<(usize, bool)> = self
            .bounds(state, place)
            .filter(|(_, _, b)| b.is_some_and(|b| b.day == day))
            .map(|(i, side, _)| (i, side == Side::From))
            .collect();
        for (i, row) in self.rows.iter().enumerate().filter(|&(i, _)| standing[i]) {
            match &row.body {
                Body::Claim { from, to, .. } => {
                    for (bound, side) in [(from, true), (to, false)] {
                        if there.contains(&(i, side)) {
                            add(row, bound);
                        }
                    }
                }
                Body::Move { targets, at } => {
                    if targets
                        .iter()
                        .any(|&(j, side)| there.contains(&(j, side == Side::From)))
                    {
                        add(row, at);
                    }
                }
            }
        }
        Bound {
            own: None,
            taken: Some(Taken {
                at: At { day, precision },
                places,
                lapsed: None,
                judged: k,
                suppliers,
            }),
        }
    }

    fn claim(
        &mut self,
        (t, ord): (usize, usize),
        (place, episode): (usize, usize),
        values: Vec<(Property, Value)>,
        [from, to]: [Bound; 2],
        of: Option<Vec<usize>>,
    ) {
        self.rows.push(Row {
            place,
            episode,
            tx: t,
            ord,
            body: Body::Claim {
                values,
                from,
                to,
                of,
            },
        });
    }

    /// Stores a statement that a bound of the Version of `place` that holds at
    /// `day` is `at`. It names every bound of the place that lies where that
    /// bound does. Refused as the parent model refuses it.
    fn state_bound(
        &mut self,
        c: &Case,
        (k, t): (usize, usize),
        (place, episode, day): (usize, usize, Day),
        side: Side,
        bound: Bound,
    ) -> bool {
        let state = self.state(c, &Erased::default(), k);
        let Some(at) = bound.taken.as_ref().map(|t| t.at).or(bound.own) else {
            return false;
        };
        if self.values(c, &state, place, day) == NOTHING {
            return false;
        }
        let version = self.version(c, &state, place, day);
        let old = version.side(side);
        if self.retracted(episode, k) {
            // As the Store does, which takes a statement that moves nothing.
            return old == Some(at);
        }
        let days = |at: Option<At>| at.map(|at| at.day);
        let targets: Vec<(usize, Side)> = self
            .bounds(&state, place)
            .filter(|&(_, s, b)| instant(s, days(b)) == instant(side, days(old)))
            .map(|(i, s, _)| (i, s))
            .collect();
        // Stating the bound the Version has is stored too: it moves nothing,
        // and holds the bound there once the others that stated it are gone.
        let refused = days(old) != Some(at.day)
            && (version.with(side, at).is_empty()
                || targets.is_empty()
                || targets
                    .iter()
                    .any(|&(i, s)| state.0[i].is_some_and(|v| v.with(s, at).is_empty())));
        if !refused {
            self.rows.push(Row {
                place,
                episode,
                tx: t,
                ord: 0,
                body: Body::Move { targets, at: bound },
            });
        }
        !refused
    }

    fn write(&mut self, c: &Case, t: usize, ord: usize, s: &Statement, bounds: [Bound; 2]) {
        if s.values.is_empty() {
            return;
        }
        let is_edge = s.place >= c.node_scopes.len();
        let says_holds = s.values.iter().any(|(p, _)| *p == Property::Holds);
        let holds = (is_edge && !says_holds).then_some(HOLDS);
        let values = s.values.iter().copied().chain(holds).collect();
        self.claim((t, ord), (s.place, s.episode), values, bounds, None);
    }

    fn step(&mut self, c: &Case, t: usize, op: &Op) -> bool {
        let state = self.state(c, &Erased::default(), t);
        let nodes = c.node_scopes.len();
        // What a place holds, and `holds` for an Edge.
        let held = |here: [Value; 2], place: usize| -> Vec<(Property, Value)> {
            Property::ALL
                .into_iter()
                .zip(here)
                .filter(|(_, v)| v.is_some())
                .chain((place >= nodes).then_some(HOLDS))
                .collect()
        };
        let nulls = |values: Vec<(Property, Value)>| -> Vec<(Property, Value)> {
            values.into_iter().map(|(p, _)| (p, None)).collect()
        };
        match *op {
            Op::Write(ref ws) => {
                if ws.iter().any(|w| self.retracted(w.episode, t)) {
                    return false;
                }
                for (ord, w) in ws.iter().enumerate() {
                    let bounds = [w.span.from, w.span.to].map(Bound::own);
                    self.write(c, t, ord, w, bounds);
                }
                true
            }
            Op::WriteUntil {
                ref statement,
                other,
                day,
            } => {
                let Span { from, to } = statement.span;
                let end = self.version(c, &state, other, day).from;
                let whole = Span { from, to: end };
                if self.retracted(statement.episode, t)
                    || self.values(c, &state, other, day) == NOTHING
                    || end.is_none()
                    || whole.is_empty()
                {
                    return false;
                }
                // An end its Episode stated before that one is all it needs.
                let bound = if to.zip(end).is_some_and(|(own, end)| own.day <= end.day) {
                    Bound::own(to)
                } else {
                    let taken = self.take(c, &state, t, other, end);
                    Bound {
                        own: taken.own.or(to),
                        taken: taken.taken,
                    }
                };
                self.write(c, t, 0, statement, [Bound::own(from), bound]);
                true
            }
            Op::Correct { ref statement, day } => {
                let place = statement.place;
                if self.retracted(statement.episode, t)
                    || self.values(c, &state, place, day) == NOTHING
                {
                    return false;
                }
                let version = self.version(c, &state, place, day);
                let mut whole = statement.span;
                let bounds = [Side::From, Side::To].map(|side| {
                    let own = statement.span.side(side);
                    let narrower = version.side(side).filter(|v| {
                        own.is_none_or(|own| match side {
                            Side::From => own.day < v.day,
                            Side::To => v.day < own.day,
                        })
                    });
                    let Some(at) = narrower else {
                        return Bound::own(own);
                    };
                    whole = whole.with(side, at);
                    let taken = self.take(c, &state, t, place, Some(at));
                    Bound {
                        own: taken.own.or(own),
                        taken: taken.taken,
                    }
                });
                if whole.is_empty() {
                    return false;
                }
                self.write(c, t, 0, statement, bounds);
                true
            }
            Op::EndAtStart {
                place,
                episode,
                day,
                other,
                other_day,
            } => {
                if self.values(c, &state, other, other_day) == NOTHING {
                    return false;
                }
                let start = self.version(c, &state, other, other_day).from;
                let at = self.take(c, &state, t, other, start);
                self.state_bound(c, (t, t), (place, episode, day), Side::To, at)
            }
            Op::End { place, episode, at } => {
                let here = self.values(c, &state, place, at.day);
                if self.retracted(episode, t)
                    || here == NOTHING
                    || self.values(c, &state, place, at.day - 1) != here
                {
                    return false;
                }
                let end = self.version(c, &state, place, at.day).to;
                let values = if place < nodes {
                    nulls(held(here, place))
                } else {
                    vec![(Property::Holds, None)]
                };
                let bounds = [Bound::own(Some(at)), self.take(c, &state, t, place, end)];
                self.claim((t, 0), (place, episode), values, bounds, None);
                true
            }
            Op::Retract {
                place,
                episode,
                day,
            } => {
                let here = self.values(c, &state, place, day);
                if self.retracted(episode, t) || here == NOTHING {
                    return false;
                }
                let version = self.version(c, &state, place, day);
                let values = held(here, place);
                let start = |at: Option<At>| instant(Side::From, at.map(|at| at.day));
                let end = |at: Option<At>| instant(Side::To, at.map(|at| at.day));
                // The rows that state a value of the Version on one of its days.
                let of = self
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|&(i, row)| {
                        row.place == place
                            && state.0[i].is_some_and(|v| {
                                start(v.from) < end(version.to) && start(version.from) < end(v.to)
                            })
                            && matches!(&row.body, Body::Claim { values: theirs, .. }
                                if theirs.iter().any(|v| values.contains(v)))
                    })
                    .map(|(i, _)| i)
                    .collect();
                let bounds =
                    [version.from, version.to].map(|at| self.take(c, &state, t, place, at));
                self.claim((t, 0), (place, episode), nulls(values), bounds, Some(of));
                true
            }
            Op::RetractEpisode(e) => {
                self.retractions.push((e, t));
                true
            }
            Op::EraseEpisode(e) => {
                self.erase(c, t, e);
                true
            }
            Op::SetRule(rule) => {
                // Rows of erased Episodes keep their places here, and count
                // for nothing.
                let stored = |row: &Row| !self.erased.contains(&row.episode);
                let free = !self.rows.iter().any(stored) || self.rule == rule;
                if free {
                    self.rule = rule;
                }
                free
            }
            Op::StateBound {
                place,
                episode,
                day,
                side,
                at,
            } => {
                let at = Bound::own(Some(at));
                self.state_bound(c, (t, t), (place, episode, day), side, at)
            }
            Op::Repeat {
                place,
                episode,
                day,
                span,
            } => {
                let here = self.values(c, &state, place, day);
                if self.retracted(episode, t) || here == NOTHING {
                    return false;
                }
                let before = self.rows.len();
                let version = self.version(c, &state, place, day);
                let bounds = [Side::From, Side::To].map(|side| {
                    let held = version.side(side);
                    if held == span.side(side) {
                        Bound::own(held)
                    } else {
                        self.take(c, &state, t, place, held)
                    }
                });
                self.claim((t, 0), (place, episode), held(here, place), bounds, None);
                for side in [Side::From, Side::To] {
                    let Some(at) = span.side(side) else { continue };
                    let state = self.state(c, &Erased::default(), t + 1);
                    if self.values(c, &state, place, day) == NOTHING {
                        break;
                    }
                    let version = self.version(c, &state, place, day);
                    // A bound it states that the Version already has is stored
                    // too, so that it is defended as a change of it is.
                    if version.with(side, at).is_empty() {
                        continue;
                    }
                    let at = Bound::own(Some(at));
                    if !self.state_bound(c, (t + 1, t), (place, episode, day), side, at) {
                        self.rows.truncate(before);
                        return false;
                    }
                }
                true
            }
        }
    }

    fn edge_remains(&self, c: &Case, er: &Erased, i: usize) -> bool {
        let edge = c.edges[i];
        let place = c.edge_places.iter().position(|&k| k == i);
        let named = !er.episode_gone(c, writer(c, edge.scope))
            || self.rows.iter().any(|r| {
                Some(r.place) == place.map(|p| p + c.node_scopes.len()) && self.kept(c, er, r)
            });
        named
            && !er.edges.contains(&i)
            && !er.scopes.contains(&edge.scope)
            && !er.node_gone(c, edge.source)
            && !er.node_gone(c, edge.target)
    }

    /// Whether an Erasure leaves a claim's row.
    fn kept(&self, c: &Case, er: &Erased, row: &Row) -> bool {
        !er.episode_gone(c, row.episode)
            && match &row.body {
                Body::Claim { of: Some(of), .. } => {
                    of.iter().any(|&i| self.kept(c, er, &self.rows[i]))
                }
                Body::Claim { .. } => true,
                Body::Move { .. } => false,
            }
    }

    /// Every read of every place after each number of transactions, for days
    /// 0 to `last_day`.
    pub fn read(&self, c: &Case, er: &Erased, len: usize, last_day: Day) -> Step {
        let edges: Vec<bool> = (0..c.edges.len())
            .map(|i| self.edge_remains(c, er, i))
            .collect();
        let gone = |place: usize| match place.checked_sub(c.node_scopes.len()) {
            Some(p) => !edges[c.edge_places[p]],
            None => er.node_gone(c, place),
        };
        let reads = (1..=len)
            .map(|k| {
                let state = self.state(c, er, k);
                let read = |place: usize, d: Day| -> Read {
                    if gone(place) {
                        return vec![];
                    }
                    Property::ALL
                        .into_iter()
                        .zip(self.values(c, &state, place, d))
                        .filter_map(|(p, v)| v.map(|v| (p, v)))
                        .collect()
                };
                (0..c.places())
                    .map(|place| (0..=last_day).map(|d| read(place, d)).collect())
                    .collect()
            })
            .collect();
        Step { edges, reads }
    }
}

/// An empty log of a case, whose own sequence is not read. `copies` is for the
/// tests: see [`Log`].
pub fn empty(c: &Case, copies: bool) -> Log {
    Log {
        rule: c.rule,
        copies,
        rows: vec![],
        retractions: vec![],
        erased: vec![],
    }
}

/// A log with the rows the parent model starts each Edge with.
fn start(c: &Case) -> Log {
    let mut log = empty(c, false);
    for (p, &i) in c.edge_places.iter().enumerate() {
        let place = c.node_scopes.len() + p;
        let by = writer(c, c.edges[i].scope);
        let open = [Bound::default(), Bound::default()];
        log.claim((0, 0), (place, by), vec![HOLDS], open, None);
    }
    log
}

impl Log {
    /// Stores transaction `t`, and returns whether it is accepted.
    pub fn store(&mut self, c: &Case, t: usize, op: &Op) -> bool {
        self.step(c, t, op)
    }
}

/// [`super::run`], by one pass.
pub fn run(c: &Case, erasures: &[Erasure], last_day: u32) -> Outcome {
    let mut log = start(c);
    let accepted = c
        .sequence
        .iter()
        .enumerate()
        .map(|(t, tx)| log.store(c, t, &tx.into()))
        .collect();
    let mut er = Erased::default();
    let read = |er: &Erased| log.read(c, er, c.sequence.len(), Day::from(last_day));
    let mut steps = vec![read(&er)];
    for &erasure in erasures {
        er = er.erase(erasure);
        steps.push(read(&er));
    }
    Outcome { accepted, steps }
}
