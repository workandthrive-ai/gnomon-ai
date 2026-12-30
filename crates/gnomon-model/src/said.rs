//! PROTOTYPE, see `FINDINGS-SAID.md`. The merge when a statement holds only
//! what its Episode said. Nothing is borrowed, held or recorded as lapsed: a
//! date an Episode did not state is worked out on each read from the standing
//! statements recorded before it.
//!
//! Belief after `k` transactions is one function of the standing rows.

use std::collections::BTreeSet;

use super::one_pass::{At, Op, Precision, Span, Statement, Version};
use super::{Case, Day, Erased, HOLDS, Property, Value};

/// What one Episode said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// Values over the Valid time the Episode stated, either side of which may
    /// be unstated. A Correction's claim names what it replaces.
    Claim {
        values: Vec<(Property, Value)>,
        from: Option<At>,
        to: Option<At>,
        corrects: Vec<usize>,
        /// The write repeats what the graph held: "this was true at my
        /// Reference time". Its unstated sides are worked out on each read.
        repeat: bool,
        /// For the tests only: where to stand instead of the Reference time.
        seen: Option<Day>,
    },
    /// "Those statements start (or end) at this instant instead."
    Bound {
        targets: Vec<(usize, super::Side)>,
        at: At,
    },
    /// An End of validity: the properties stopped at `at`.
    End { props: Vec<Property>, at: At },
    /// A Retraction, or the rejecting half of a Correction: those statements
    /// were never true, over the stated time (all time when unstated).
    Reject {
        targets: Vec<usize>,
        from: Option<At>,
        to: Option<At>,
        /// The properties rejected, or all of them (#706).
        props: Option<Vec<Property>>,
    },
    /// The Edge of the row was replaced by Edge `newer`.
    Link { newer: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub place: usize,
    pub episode: usize,
    pub tx: usize,
    pub body: Body,
}

#[derive(Clone, Debug, Default)]
pub struct Log {
    pub rows: Vec<Row>,
    retractions: Vec<(usize, usize)>,
    erased: Vec<usize>,
    /// For the tests only: a repeat stands on the day it is aimed at, as if
    /// its Reference time fell inside the Version it repeats.
    pub seen_where_aimed: bool,
    /// For comparison: a repeat or an ending takes its dates from every
    /// standing statement, not only from those recorded before it.
    pub from_later_too: bool,
    /// The #703 rules: the Store marks a repeat, and dates are filled in three
    /// steps. Off, the rules of #706.
    pub marked: bool,
    /// #706 without rule 3: a row's values take dates together.
    pub together: bool,
    /// #706 without rule 2: a Correction rejects whole statements.
    pub whole_correction: bool,
    /// A statement takes dates only from those that took none themselves.
    pub from_originals: bool,
}

type Rank = (i64, i64, usize, usize);

/// One property of one claim, with the Valid time it has in a read.
#[derive(Clone, Copy, Debug)]
pub struct Held {
    pub row: usize,
    pub place: usize,
    pub property: Property,
    pub value: Value,
    /// As stated, after the statements of a bound.
    pub stated: Span,
    /// Stated, or worked out where unstated.
    pub span: Span,
    rank: Rank,
}

/// How a statement gets the sides it did not state.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// An ordinary write: they stay open.
    Written,
    /// An End of validity, or a Link's end.
    Ending,
    Repeat,
    Correction,
}

#[derive(Clone, Debug, Default)]
pub struct Belief {
    pub held: Vec<Held>,
    rejects: Vec<(usize, (i64, i64, usize), Span, Option<Vec<Property>>)>,
}

impl Belief {
    fn rejected(&self, h: &Held, d: Day) -> bool {
        self.rejects.iter().any(|(row, by, span, props)| {
            *row == h.row
                && *by >= (h.rank.0, h.rank.1, h.rank.2)
                && span.covers(d)
                && props.as_ref().is_none_or(|p| p.contains(&h.property))
        })
    }

    /// The statements in effect for a property of a place at a day.
    fn at(&self, place: usize, p: Property, d: Day) -> impl Iterator<Item = &Held> {
        self.held.iter().filter(move |h| {
            h.place == place && h.property == p && h.span.covers(d) && !self.rejected(h, d)
        })
    }

    fn value(&self, place: usize, p: Property, d: Day) -> Value {
        self.at(place, p, d)
            .max_by_key(|h| h.rank)
            .and_then(|h| h.value)
    }

    pub fn values(&self, c: &Case, place: usize, d: Day) -> [Value; 2] {
        let is_edge = place >= c.node_scopes.len();
        if is_edge && self.value(place, Property::Holds, d).is_none() {
            return [None; 2];
        }
        Property::ALL.map(|p| self.value(place, p, d))
    }

    fn bounds(&self, place: usize) -> impl Iterator<Item = (bool, At)> + '_ {
        let claims = self.held.iter().filter(move |h| h.place == place);
        let claims = claims.flat_map(|h| [(true, h.span.from), (false, h.span.to)]);
        let rejects = self
            .rejects
            .iter()
            .filter(move |r| self.held.iter().any(|h| h.row == r.0 && h.place == place))
            .flat_map(|r| [(false, r.2.from), (true, r.2.to)]);
        claims
            .chain(rejects)
            .filter_map(|(start, at)| Some((start, at?)))
    }

    /// The bound a Version has at `day`: the finest precision stated there on
    /// its own side, else on the other (ADR-0008).
    fn bound_at(&self, place: usize, start: bool, day: Day) -> At {
        let finest = |same: bool| {
            self.bounds(place)
                .filter(|&(s, at)| (s == start) == same && at.day == day)
                .map(|(_, at)| at.precision)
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
    pub fn version(&self, c: &Case, place: usize, d: Day) -> Span {
        let here = self.values(c, place, d);
        let days = || self.bounds(place).map(|(_, at)| at.day);
        let from = days()
            .filter(|&b| b <= d && self.values(c, place, b - 1) != here)
            .max();
        let to = days()
            .filter(|&b| d < b && self.values(c, place, b) != here)
            .min();
        Span {
            from: from.map(|b| self.bound_at(place, true, b)),
            to: to.map(|b| self.bound_at(place, false, b)),
        }
    }

    /// The stretch around `d`: the Version there, or, where the place holds
    /// nothing, the time between the nearest stated instants.
    fn around(&self, c: &Case, place: usize, d: Day) -> Span {
        if self.values(c, place, d) != [None; 2] {
            return self.version(c, place, d);
        }
        let days = || self.bounds(place).map(|(_, at)| at.day);
        Span {
            from: days()
                .filter(|&b| b <= d)
                .max()
                .map(|b| self.bound_at(place, true, b)),
            to: days()
                .filter(|&b| d < b)
                .min()
                .map(|b| self.bound_at(place, false, b)),
        }
    }

    /// What one property reads, an Edge's only while the Edge holds.
    fn one(&self, c: &Case, place: usize, p: Property, d: Day) -> Value {
        let is_edge = place >= c.node_scopes.len();
        if is_edge && p != Property::Holds && self.value(place, Property::Holds, d).is_none() {
            return None;
        }
        self.value(place, p, d)
    }

    /// The stretch around `d` over which the property reads `v`, or `None`
    /// where it does not read `v` at `d`.
    fn stretch(&self, c: &Case, place: usize, p: Property, v: Value, d: Day) -> Option<Span> {
        if self.at(place, p, d).next().is_none() || self.one(c, place, p, d) != v {
            return None;
        }
        let days = || self.bounds(place).map(|(_, at)| at.day);
        let from = days()
            .filter(|&b| b <= d && self.one(c, place, p, b - 1) != v)
            .max();
        let to = days()
            .filter(|&b| d < b && self.one(c, place, p, b) != v)
            .min();
        Some(Span {
            from: from.map(|b| self.bound_at(place, true, b)),
            to: to.map(|b| self.bound_at(place, false, b)),
        })
    }

    pub fn versions(&self, c: &Case, place: usize) -> Vec<Version> {
        let days: BTreeSet<Day> = self.bounds(place).map(|(_, at)| at.day).collect();
        let before = days.first().map_or(0, |&d| d - 1);
        let mut out: Vec<Version> = vec![];
        for d in std::iter::once(before).chain(days) {
            let values = self.values(c, place, d);
            let span = self.version(c, place, d);
            if values != [None; 2] && out.last().is_none_or(|v| v.span != span) {
                out.push(Version { span, values });
            }
        }
        out
    }
}

/// Keeps the latest (`max`) or earliest instant, in the finest precision
/// stated of it.
fn pick(best: &mut Option<At>, at: At, max: bool) {
    let better = best.is_none_or(|b| {
        if at.day == b.day {
            at.precision > b.precision
        } else {
            (at.day > b.day) == max
        }
    });
    if better {
        *best = Some(at);
    }
}

impl Log {
    pub fn new() -> Log {
        Log { ..Log::default() }
    }

    /// Whether Episode `e` remains and is not retracted after `k` transactions.
    pub fn episode_stands(&self, c: &Case, er: &Erased, k: usize, e: usize) -> bool {
        !er.episode_gone(c, e)
            && !self.erased.contains(&e)
            && !self.retractions.iter().any(|&(x, t)| x == e && t < k)
    }

    /// Belief after `k` transactions: the one function.
    pub fn belief(&self, c: &Case, er: &Erased, k: usize) -> Belief {
        let standing: Vec<bool> = self
            .rows
            .iter()
            .map(|r| r.tx < k && self.episode_stands(c, er, k, r.episode))
            .collect();
        let rank = |i: usize| -> Rank {
            let ep = c.ep(self.rows[i].episode);
            (ep.authority, ep.reference, self.rows[i].tx, i)
        };
        let live = || self.rows.iter().enumerate().filter(|&(i, _)| standing[i]);

        // 1. What each claim states, after the statements of a bound: of those
        //    that name it, the highest for each side that leaves it some time.
        let mut out = Belief::default();
        let mut moves: Vec<usize> = live()
            .filter(|(_, r)| matches!(r.body, Body::Bound { .. }))
            .map(|(i, _)| i)
            .collect();
        // One that names a statement of higher Authority than its own is held
        // whole.
        moves.retain(|&m| match &self.rows[m].body {
            Body::Bound { targets, .. } => targets
                .iter()
                .all(|&(t, _)| !standing[t] || rank(t).0 <= rank(m).0),
            _ => false,
        });
        moves.sort_by_key(|&i| std::cmp::Reverse(rank(i)));
        for (i, row) in live() {
            let (values, from, to): (Vec<(Property, Value)>, _, _) = match &row.body {
                Body::Claim {
                    values, from, to, ..
                } => (values.clone(), *from, *to),
                Body::End { props, at } => {
                    (props.iter().map(|&p| (p, None)).collect(), Some(*at), None)
                }
                _ => continue,
            };
            // Highest first. One gives way only to a higher statement of the
            // other side. If the result still has no time in it, the lowest
            // moves are dropped until it has.
            let own = Span { from, to };
            let mut set: Vec<(super::Side, At)> = vec![];
            let apply = |set: &[(super::Side, At)]| {
                set.iter().fold(own, |mut span, &(side, at)| {
                    match side {
                        super::Side::From => span.from = Some(at),
                        super::Side::To => span.to = Some(at),
                    }
                    span
                })
            };
            for &m in &moves {
                let Body::Bound { targets, at } = &self.rows[m].body else {
                    continue;
                };
                for &(_, side) in targets.iter().filter(|t| t.0 == i) {
                    if set.iter().any(|&(s, _)| s == side) {
                        continue;
                    }
                    let crosses_higher = set.iter().any(|&(_, other)| match side {
                        super::Side::From => at.day >= other.day,
                        super::Side::To => at.day <= other.day,
                    });
                    if !crosses_higher {
                        set.push((side, *at));
                    }
                }
            }
            while apply(&set).is_empty() && set.pop().is_some() {}
            let stated = apply(&set);
            for (property, value) in values {
                out.held.push(Held {
                    row: i,
                    place: row.place,
                    property,
                    value,
                    stated,
                    span: stated,
                    rank: rank(i),
                });
            }
        }
        for (_, row) in live() {
            if let Body::Reject {
                targets,
                from,
                to,
                props,
            } = &row.body
            {
                let span = Span {
                    from: *from,
                    to: *to,
                };
                let ep = c.ep(row.episode);
                let by = (ep.authority, ep.reference, row.tx);
                out.rejects
                    .extend(targets.iter().map(|&t| (t, by, span, props.clone())));
            }
        }

        // 2. A Link ends its Edge where the newer Edge is stated to start.
        for (i, row) in live() {
            let Body::Link { newer } = row.body else {
                continue;
            };
            let older_anchor = out
                .held
                .iter()
                .filter(|h| h.place == row.place && h.value.is_some())
                .map(|h| {
                    h.stated
                        .from
                        .map_or(c.ep(self.rows[h.row].episode).reference, |a| a.day)
                })
                .min();
            let mut start: Option<At> = None;
            for h in out
                .held
                .iter()
                .filter(|h| h.place == newer && h.property == Property::Holds && h.value.is_some())
            {
                if let Some(at) = h.stated.from
                    && older_anchor.is_none_or(|a| at.day > a)
                {
                    pick(&mut start, at, false);
                }
            }
            if start.is_some() {
                let stated = Span {
                    from: start,
                    to: None,
                };
                out.held.push(Held {
                    row: i,
                    place: row.place,
                    property: Property::Holds,
                    value: None,
                    stated,
                    span: stated,
                    rank: rank(i),
                });
            }
        }

        if !self.marked {
            self.in_order(c, &mut out);
            return out;
        }

        // 3. Work out what nobody stated, in three steps that each read only
        //    the step before, so there is no order to solve. A statement's
        //    stretch is the time around its instant over which the statements
        //    of the earlier steps change nothing.
        let kind = |row: usize| match &self.rows[row].body {
            Body::Claim {
                repeat, corrects, ..
            } if corrects.is_empty() && !*repeat => Kind::Written,
            Body::Claim { corrects, .. } if !corrects.is_empty() => Kind::Correction,
            Body::Claim { .. } => Kind::Repeat,
            _ => Kind::Ending,
        };
        // An ending lasts until the written statements next change.
        self.fill(c, &mut out, &[Kind::Written], Kind::Ending, &kind);
        // A repeat covers the stretch around its Reference time.
        self.fill(
            c,
            &mut out,
            &[Kind::Written, Kind::Ending],
            Kind::Repeat,
            &kind,
        );
        // A Correction applies where what it names applies. Those are earlier
        // rows, so they are filled already.
        for n in 0..out.held.len() {
            self.clip(&mut out, n);
        }
        out
    }

    /// Cuts a Correction's statement to where what it names applies.
    fn clip(&self, out: &mut Belief, n: usize) {
        let mine = out.held[n];
        let Body::Claim { corrects, .. } = &self.rows[mine.row].body else {
            return;
        };
        // Under #706, a property none of the named statements had is cut to
        // where they applied at all.
        let named = |h: &&Held| h.row < mine.row && corrects.contains(&h.row);
        let any_property = !self.marked
            && !out
                .held
                .iter()
                .filter(named)
                .any(|h| h.property == mine.property);
        let hull = out
            .held
            .iter()
            .filter(named)
            .filter(|h| any_property || h.property == mine.property)
            .map(|h| h.span)
            .reduce(|a, b| Span {
                from: a
                    .from
                    .zip(b.from)
                    .map(|(x, y)| if x.day <= y.day { x } else { y }),
                to: a
                    .to
                    .zip(b.to)
                    .map(|(x, y)| if x.day >= y.day { x } else { y }),
            });
        if let Some(hull) = hull {
            let span = &mut out.held[n].span;
            if let Some(at) = hull.from
                && span.from.is_none_or(|own| own.day < at.day)
            {
                span.from = Some(at);
            }
            if let Some(at) = hull.to
                && span.to.is_none_or(|own| at.day < own.day)
            {
                span.to = Some(at);
            }
        }
    }

    /// The rules of #706: no statement is marked as a repeat. Statements are
    /// filled in the order recorded, each from those before it.
    fn in_order(&self, c: &Case, out: &mut Belief) {
        let mut order: Vec<usize> = (0..out.held.len()).collect();
        order.sort_by_key(|&n| out.held[n].row);
        // Whether the statement took a date from an earlier one.
        let mut repeated = vec![false; out.held.len()];
        let mut at = 0;
        while at < order.len() {
            let row = out.held[order[at]].row;
            let len = order[at..]
                .iter()
                .take_while(|&&n| out.held[n].row == row)
                .count();
            let mine: Vec<usize> = order[at..at + len].to_vec();
            at += len;
            let ending = matches!(self.rows[row].body, Body::End { .. } | Body::Link { .. });
            if let Body::Claim { corrects, .. } = &self.rows[row].body
                && !corrects.is_empty()
            {
                for &n in &mine {
                    self.clip(out, n);
                }
                continue;
            }
            let rank = out.held[mine[0]].rank;
            let base = Belief {
                held: out
                    .held
                    .iter()
                    .enumerate()
                    .filter(|&(i, h)| h.row < row && !(self.from_originals && repeated[i]))
                    // An ending of lower Authority never cuts a statement short.
                    .filter(|(_, h)| {
                        ending
                            || h.rank.0 >= rank.0
                            || !matches!(
                                self.rows[h.row].body,
                                Body::End { .. } | Body::Link { .. }
                            )
                    })
                    .map(|(_, h)| *h)
                    .collect(),
                rejects: out.rejects.clone(),
            };
            let seen = match &self.rows[row].body {
                Body::Claim { seen, .. } => *seen,
                _ => None,
            };
            let reference = seen.unwrap_or(c.ep(self.rows[row].episode).reference);
            let inside = |stated: Span| {
                let mut anchor = reference;
                if let Some(from) = stated.from
                    && (anchor < from.day || ending)
                {
                    anchor = from.day;
                }
                if let Some(to) = stated.to
                    && anchor >= to.day
                {
                    anchor = to.day - 1;
                }
                anchor
            };
            // Under `together`, every value must hold, and all take the dates
            // of the place's Version.
            let all_hold = mine.iter().all(|&n| {
                let h = out.held[n];
                base.stretch(c, h.place, h.property, h.value, inside(h.stated))
                    .is_some()
            });
            for &n in &mine {
                let h = out.held[n];
                let anchor = inside(h.stated);
                let around = if ending {
                    Some(base.around(c, h.place, anchor))
                } else if self.together {
                    all_hold.then(|| base.around(c, h.place, anchor))
                } else {
                    base.stretch(c, h.place, h.property, h.value, anchor)
                };
                let Some(around) = around else { continue };
                let span = &mut out.held[n].span;
                let before = *span;
                span.from = span.from.or(around.from);
                span.to = span.to.or(around.to);
                repeated[n] = !ending && *span != before;
            }
        }
    }

    /// Gives each statement of kind `which` its unstated sides, from the
    /// statements of the kinds `base`.
    fn fill(
        &self,
        c: &Case,
        out: &mut Belief,
        base: &[Kind],
        which: Kind,
        kind: &impl Fn(usize) -> Kind,
    ) {
        for n in 0..out.held.len() {
            let mine = out.held[n];
            if kind(mine.row) != which {
                continue;
            }
            // An ending of lower Authority never cuts a statement short.
            let of_base = Belief {
                held: out
                    .held
                    .iter()
                    .filter(|h| {
                        base.contains(&kind(h.row))
                            || (which == Kind::Ending && kind(h.row) == which && h.row < mine.row)
                    })
                    .filter(|h| self.from_later_too || h.row < mine.row)
                    .filter(|h| kind(h.row) != Kind::Ending || h.rank.0 >= mine.rank.0)
                    .copied()
                    .collect(),
                rejects: out.rejects.clone(),
            };
            let seen = match &self.rows[mine.row].body {
                Body::Claim { seen, .. } => *seen,
                _ => None,
            };
            // Its Reference time, moved inside the sides it states.
            let mut anchor = seen.unwrap_or(c.ep(self.rows[mine.row].episode).reference);
            if let Some(at) = mine.stated.from
                && (anchor < at.day || which == Kind::Ending)
            {
                anchor = at.day;
            }
            if let Some(at) = mine.stated.to
                && anchor >= at.day
            {
                anchor = at.day - 1;
            }
            let around = of_base.around(c, mine.place, anchor);
            let span = &mut out.held[n].span;
            span.from = span.from.or(around.from);
            span.to = span.to.or(around.to);
        }
    }

    fn push(&mut self, place: usize, episode: usize, tx: usize, body: Body) {
        self.rows.push(Row {
            place,
            episode,
            tx,
            body,
        });
    }

    fn claim(&mut self, t: usize, s: &Statement, nodes: usize, corrects: Vec<usize>) {
        if s.values.is_empty() {
            return;
        }
        let says_holds = s.values.iter().any(|(p, _)| *p == Property::Holds);
        let holds = (s.place >= nodes && !says_holds).then_some(HOLDS);
        self.push(
            s.place,
            s.episode,
            t,
            Body::Claim {
                values: s.values.iter().copied().chain(holds).collect(),
                from: s.span.from,
                to: s.span.to,
                corrects,
                repeat: false,
                seen: None,
            },
        );
    }

    /// The statements in effect on a Version that state a value it holds: what
    /// a Correction, a Retraction or a statement of a bound names.
    fn cited(&self, c: &Case, b: &Belief, place: usize, d: Day) -> Vec<usize> {
        let version = b.version(c, place, d);
        let values = b.values(c, place, d);
        let properties = Property::ALL.into_iter().zip(values);
        let holds = (place >= c.node_scopes.len()).then_some(HOLDS);
        let held: Vec<(Property, Value)> = properties
            .filter(|(_, v)| v.is_some())
            .chain(holds)
            .collect();
        let start = |at: Option<At>| at.map_or(Day::MIN, |a| a.day);
        let end = |at: Option<At>| at.map_or(Day::MAX, |a| a.day);
        let rows: BTreeSet<usize> = b
            .held
            .iter()
            .filter(|h| {
                h.place == place
                    && held.contains(&(h.property, h.value))
                    && start(h.span.from) < end(version.to)
                    && start(version.from) < end(h.span.to)
                    && !b.rejected(h, d)
            })
            .map(|h| h.row)
            .collect();
        rows.into_iter().collect()
    }

    /// Stores a statement of a bound of the Version at `d`, naming every
    /// statement in effect there that has that side where the Version has it.
    fn move_bound(
        &mut self,
        c: &Case,
        (k, t): (usize, usize),
        (place, episode, d): (usize, usize, Day),
        side: super::Side,
        at: At,
        // What the same call states of the other side, judged with this one.
        other: Option<At>,
    ) -> bool {
        let b = self.belief(c, &Erased::default(), k);
        if b.values(c, place, d) == [None; 2] {
            return false;
        }
        let version = b.version(c, place, d);
        let pick_side = |s: Span| match side {
            super::Side::From => s.from,
            super::Side::To => s.to,
        };
        let old = pick_side(version).map(|a| a.day);
        if !self.episode_stands(c, &Erased::default(), k, episode) {
            return old == Some(at.day);
        }
        // Every statement that states the instant, on either side, moves with
        // it, as two Contributions that meet do today. Where none does, the
        // statements in effect take the date.
        let cited = self.cited(c, &b, place, d);
        let mut targets: Vec<(usize, super::Side)> = vec![];
        for h in b.held.iter().filter(|h| h.place == place) {
            for (s, at) in [
                (super::Side::From, h.stated.from),
                (super::Side::To, h.stated.to),
            ] {
                let link = matches!(self.rows[h.row].body, Body::Link { .. });
                if !link
                    && old.is_some()
                    && at.map(|a| a.day) == old
                    && !targets.contains(&(h.row, s))
                {
                    targets.push((h.row, s));
                }
            }
        }
        // So do the statements in effect that have the side there, and, for a
        // confirmation, those that leave it open: a Link ends them there.
        for r in cited {
            let has = b.held.iter().any(|h| {
                let there = pick_side(h.span).map(|a| a.day);
                h.row == r && (there == old || (there.is_none() && old == Some(at.day)))
            });
            if has && !targets.contains(&(r, side)) {
                targets.push((r, side));
            }
        }
        let other_side = |mut span: Span| {
            match side {
                super::Side::From => span.to = other.or(span.to),
                super::Side::To => span.from = other.or(span.from),
            }
            span
        };
        let mut next = other_side(version);
        match side {
            super::Side::From => next.from = Some(at),
            super::Side::To => next.to = Some(at),
        }
        let emptied = targets.iter().any(|&(row, s)| {
            b.held.iter().filter(|h| h.row == row).any(|h| {
                let mut span = other_side(h.span);
                match s {
                    super::Side::From => span.from = Some(at),
                    super::Side::To => span.to = Some(at),
                }
                span.is_empty()
            })
        });
        if old != Some(at.day) && (next.is_empty() || targets.is_empty() || emptied) {
            return false;
        }
        self.push(place, episode, t, Body::Bound { targets, at });
        true
    }

    /// Stores transaction `t`, and returns whether it is accepted.
    pub fn store(&mut self, c: &Case, t: usize, op: &Op) -> bool {
        let b = self.belief(c, &Erased::default(), t);
        let nodes = c.node_scopes.len();
        let stands = |log: &Log, e: usize| log.episode_stands(c, &Erased::default(), t, e);
        let none = |values: [Value; 2]| values == [None; 2];
        match *op {
            Op::Write(ref ws) => {
                if ws.iter().any(|w| !stands(self, w.episode)) {
                    return false;
                }
                for w in ws {
                    self.claim(t, w, nodes, vec![]);
                }
                true
            }
            Op::WriteUntil {
                ref statement,
                other,
                day,
            } => {
                let start = b.version(c, other, day).from;
                if !stands(self, statement.episode)
                    || none(b.values(c, other, day))
                    || (Span {
                        from: statement.span.from,
                        to: start,
                    })
                    .is_empty()
                    || start.is_none()
                {
                    return false;
                }
                self.claim(t, statement, nodes, vec![]);
                self.push(
                    statement.place,
                    statement.episode,
                    t,
                    Body::Link { newer: other },
                );
                true
            }
            Op::Correct { ref statement, day } => {
                let place = statement.place;
                if !stands(self, statement.episode) || none(b.values(c, place, day)) {
                    return false;
                }
                let targets = self.cited(c, &b, place, day);
                let Span { from, to } = statement.span;
                let props = (!self.whole_correction)
                    .then(|| statement.values.iter().map(|&(p, _)| p).collect());
                self.push(
                    place,
                    statement.episode,
                    t,
                    Body::Reject {
                        targets: targets.clone(),
                        from,
                        to,
                        props,
                    },
                );
                self.claim(t, statement, nodes, targets);
                true
            }
            Op::End { place, episode, at } => {
                let here = b.values(c, place, at.day);
                if !stands(self, episode) || none(here) || b.values(c, place, at.day - 1) != here {
                    return false;
                }
                let props = if place < nodes {
                    Property::ALL
                        .into_iter()
                        .zip(here)
                        .filter(|(_, v)| v.is_some())
                        .map(|(p, _)| p)
                        .collect()
                } else {
                    vec![Property::Holds]
                };
                self.push(place, episode, t, Body::End { props, at });
                true
            }
            Op::Retract {
                place,
                episode,
                day,
            } => {
                if !stands(self, episode) || none(b.values(c, place, day)) {
                    return false;
                }
                let targets = self.cited(c, &b, place, day);
                self.push(
                    place,
                    episode,
                    t,
                    Body::Reject {
                        targets,
                        from: None,
                        to: None,
                        props: None,
                    },
                );
                true
            }
            Op::RetractEpisode(e) => {
                self.retractions.push((e, t));
                true
            }
            Op::EraseEpisode(e) => {
                self.erased.push(e);
                true
            }
            // The latest-wins rule goes (issue 702).
            Op::SetRule(_) => false,
            Op::StateBound {
                place,
                episode,
                day,
                side,
                at,
            } => self.move_bound(c, (t, t), (place, episode, day), side, at, None),
            Op::EndAtStart {
                place,
                episode,
                day,
                other,
                other_day,
            } => {
                if !stands(self, episode)
                    || none(b.values(c, place, day))
                    || none(b.values(c, other, other_day))
                    || b.version(c, other, other_day).from.is_none()
                {
                    return false;
                }
                self.push(place, episode, t, Body::Link { newer: other });
                true
            }
            Op::Repeat {
                place,
                episode,
                day,
                span,
            } => {
                let here = b.values(c, place, day);
                if !stands(self, episode) || none(here) {
                    return false;
                }
                let before = self.rows.len();
                let values = Property::ALL
                    .into_iter()
                    .zip(here)
                    .filter(|(_, v)| v.is_some())
                    .collect();
                // A date it states that differs from the held one is a
                // statement of a bound, over what the others said and over its
                // own claim, so that Authority decides it as one thing.
                let version = b.version(c, place, day);
                let sides = [
                    (super::Side::From, span.from, version.from),
                    (super::Side::To, span.to, version.to),
                ];
                let mut claimed = span;
                let mut moved: Vec<(usize, super::Side)> = vec![];
                for (side, said, held) in sides {
                    let Some(at) = said else { continue };
                    // It states the date of what the others said too, so that a
                    // confirmed date is defended.
                    // Both are judged against the graph before the repeat.
                    let other = match side {
                        super::Side::From => span.to,
                        super::Side::To => span.from,
                    };
                    if span.is_empty()
                        || !self.move_bound(c, (t, t), (place, episode, day), side, at, other)
                    {
                        self.rows.truncate(before);
                        return false;
                    }
                    if held != Some(at) {
                        moved.push((self.rows.len() - 1, side));
                        match side {
                            super::Side::From => claimed.from = None,
                            super::Side::To => claimed.to = None,
                        }
                    }
                }
                let statement = Statement {
                    place,
                    episode,
                    span: claimed,
                    values,
                };
                let claim = self.rows.len();
                for (row, side) in moved {
                    if let Body::Bound { targets, .. } = &mut self.rows[row].body {
                        targets.push((claim, side));
                    }
                }
                self.claim(t, &statement, nodes, vec![]);
                let aimed = self.seen_where_aimed.then_some(day);
                if let Some(Body::Claim { repeat, seen, .. }) =
                    self.rows.last_mut().map(|r| &mut r.body)
                {
                    *repeat = true;
                    *seen = aimed;
                }
                true
            }
        }
    }
}
