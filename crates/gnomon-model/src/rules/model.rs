//! PROTOTYPE. The separate model of `RULES.md`: the rules said point by point,
//! one day and one property at a time, with nothing clever.

use super::{
    At, Body, Cell, DAYS, Date, Day, Gone, HELD, Op, Precision, Property, Side, Statement, Value,
    World,
};

/// The days scanned. Dates lie in `0..DAYS`, so a run that reaches either edge
/// of this range is open.
const LO: Day = -2;
const HI: Day = DAYS + 2;
const N: usize = (HI - LO) as usize;

type Reading = [Option<Value>; N];
type Dates = [Option<Date>; 2];
type Rank = (i64, Day, usize, usize);

fn ix(day: Day) -> usize {
    (day.clamp(LO, HI - 1) - LO) as usize
}

fn side_ix(side: Side) -> usize {
    match side {
        Side::From => 0,
        Side::To => 1,
    }
}

fn no_time(d: Dates) -> bool {
    matches!(d, [Some(f), Some(t)] if f.at.day >= t.at.day)
}

fn covers(d: Dates, day: Day) -> bool {
    d[0].is_none_or(|f| f.at.day <= day) && d[1].is_none_or(|t| day < t.at.day)
}

fn property_of(body: &Body) -> Option<Property> {
    match body {
        Body::Contribution { property, .. }
        | Body::Correction { property, .. }
        | Body::End { property, .. } => Some(*property),
        Body::Replacement { .. } => Some(Property::Holds),
        Body::Retraction { .. } | Body::Bound { .. } => None,
    }
}

/// The value a statement gives. `None` is the null of an ending.
fn value_of(body: &Body) -> Option<Value> {
    match body {
        Body::Contribution { value, .. } | Body::Correction { value, .. } => Some(value),
        _ => None,
    }
}

fn is_ending(body: &Body) -> bool {
    matches!(body, Body::End { .. } | Body::Replacement { .. })
}

/// Step 1: the dates a statement holds. An End has `from = at` and no `to`.
fn held_dates(body: &Body) -> Dates {
    match body {
        Body::Contribution { from, to, .. } | Body::Correction { from, to, .. } => [*from, *to],
        Body::End { at, .. } => [Some(*at), None],
        _ => [None, None],
    }
}

/// The run of days around `day` over which the reading does not change. `None`
/// is an open side.
fn run(r: &Reading, day: Day) -> (Option<Day>, Option<Day>) {
    let v = r[ix(day)];
    let mut start = day.clamp(LO, HI - 1);
    while start > LO && r[ix(start - 1)] == v {
        start -= 1;
    }
    let mut end = day.clamp(LO, HI - 1) + 1;
    while end < HI && r[ix(end)] == v {
        end += 1;
    }
    ((start > LO).then_some(start), (end < HI).then_some(end))
}

/// Belief after `k` transactions.
struct Belief<'a> {
    w: &'a World,
    log: &'a [Statement],
    /// `tx < k` and the Episode stands.
    live: Vec<bool>,
    /// Statements that give a value or a null. A rejected one is still "in
    /// effect": rejection is per day and is asked separately.
    in_effect: Vec<bool>,
    /// The "stated dates": after steps 2 and 3, before step 4.
    stated: Vec<Dates>,
    /// The dates after step 4.
    dates: Vec<Dates>,
    rejected: Vec<[bool; N]>,
}

impl<'a> Belief<'a> {
    fn new(w: &'a World, log: &'a [Statement], gone: &Gone, k: usize) -> Self {
        let live: Vec<bool> = log
            .iter()
            .map(|s| s.tx < k && gone.stands(s.episode, k))
            .collect();
        let in_effect = log
            .iter()
            .zip(&live)
            .map(|(s, &l)| l && property_of(&s.body).is_some())
            .collect();
        let mut b = Belief {
            w,
            log,
            live,
            in_effect,
            stated: Vec::new(),
            dates: log.iter().map(|s| held_dates(&s.body)).collect(),
            rejected: Vec::new(),
        };
        b.bounds();
        // AMBIGUOUS: a Correction rejects over its "stated time", which is now
        // the time after steps 2 and 3. Step 3 itself asks what is rejected, so
        // that is circular. Chosen: step 3 asks with the Corrections' dates
        // after step 2, and everything later with their dates after step 3. It
        // could also use the held dates throughout, or need a fixed point.
        b.rejections();
        b.narrowing();
        b.rejections();
        b.stated = b.dates.clone();
        b.unstated();
        b
    }

    fn authority(&self, i: usize) -> i64 {
        self.w.episodes[self.log[i].episode].authority
    }

    fn reference(&self, i: usize) -> Day {
        self.w.episodes[self.log[i].episode].reference
    }

    fn rank(&self, i: usize) -> Rank {
        (self.authority(i), self.reference(i), self.log[i].tx, i)
    }

    fn live_indexes(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.log.len()).filter(|&i| self.live[i])
    }

    /// The rejections that follow from the dates as they are now.
    fn rejections(&mut self) {
        let log = self.log;
        let mut rejected = vec![[false; N]; log.len()];
        for r in self.live_indexes() {
            let (targets, only, from, to) = match &log[r].body {
                Body::Retraction { targets } => (targets, None, LO, HI),
                Body::Correction {
                    property, replaces, ..
                } => (
                    replaces,
                    Some(*property),
                    self.dates[r][0].map_or(LO, |d| d.at.day),
                    self.dates[r][1].map_or(HI, |d| d.at.day),
                ),
                _ => continue,
            };
            let a = self.rank(r);
            for &i in targets {
                if i >= log.len() || !self.live[i] {
                    continue;
                }
                let t = self.rank(i);
                if (t.0, t.1, t.2) > (a.0, a.1, a.2) {
                    continue;
                }
                if only.is_some() && property_of(&log[i].body) != only {
                    continue;
                }
                for day in from.max(LO)..to.min(HI) {
                    rejected[i][ix(day)] = true;
                }
            }
        }
        self.rejected = rejected;
    }

    /// Step 2.
    fn bounds(&mut self) {
        let log = self.log;
        let mut bounds: Vec<usize> = self
            .live_indexes()
            .filter(|&i| matches!(log[i].body, Body::Bound { .. }))
            .collect();
        bounds.sort_by_key(|&i| std::cmp::Reverse(self.rank(i)));

        let mut set = vec![[false; 2]; log.len()];
        let mut moves: Vec<Vec<usize>> = vec![Vec::new(); log.len()];
        for &b in &bounds {
            let Body::Bound { targets, at } = &log[b].body else {
                continue;
            };
            let standing = |i: usize| i < log.len() && self.live[i];
            if targets
                .iter()
                .any(|&(i, _)| standing(i) && self.authority(i) > self.authority(b))
            {
                continue;
            }
            for &(i, side) in targets {
                if !standing(i) {
                    continue;
                }
                let s = side_ix(side);
                if set[i][s] {
                    continue;
                }
                // AMBIGUOUS: here "the target's own stated date" cannot mean
                // the new definition (after steps 2 and 3), since this is step
                // 2. Chosen: the date the statement holds.
                let own = held_dates(&log[i].body)[s];
                // AMBIGUOUS: "the Bound's period contains the target's own
                // stated date" is taken as period inside period: the stated
                // date is as fine or finer and lies in the Bound's period. It
                // could also mean only that its first day lies in it, or
                // require it to be strictly finer (this differs on an equal
                // date with another `from_reference`).
                let keeps = own.is_some_and(|o| {
                    o.at.precision >= at.at.precision
                        && o.at.day >= at.at.day
                        && o.at.day < at.at.day + At::length(at.at.precision)
                });
                let mut new = self.dates[i];
                new[s] = if keeps { own } else { Some(*at) };
                // "Would leave no time against a side set by a higher one."
                if set[i][1 - s] && no_time(new) {
                    continue;
                }
                self.dates[i] = new;
                // AMBIGUOUS: a Bound that does not replace a finer date still
                // counts as having set the side, so a lower Bound cannot move
                // it. It could also count as not there at all, which lets a
                // lower Bound move a date that a higher one agreed with.
                set[i][s] = true;
                moves[i].push(s);
            }
        }
        // AMBIGUOUS: a target whose held dates alone leave no time keeps them;
        // there is nothing left to drop.
        for i in 0..log.len() {
            while no_time(self.dates[i]) {
                let Some(s) = moves[i].pop() else { break };
                self.dates[i][s] = held_dates(&log[i].body)[s];
            }
        }
    }

    /// Step 3.
    fn narrowing(&mut self) {
        let before = self.dates.clone();
        let says: Vec<usize> = self
            .live_indexes()
            .filter(|&i| value_of(&self.log[i].body).is_some())
            .collect();
        for &x in &says {
            let mut found: Dates = [None, None];
            for s in 0..2 {
                let Some(d) = before[x][s] else { continue };
                let mut best: Option<(Precision, Rank, Date)> = None;
                for &y in &says {
                    let Some(e) = before[y][s] else { continue };
                    // The day just inside Y's date.
                    let inside = if s == 0 { e.at.day } else { e.at.day - 1 };
                    if !matches!(&self.log[x].body, Body::Correction { replaces, .. } if replaces.contains(&y))
                        && self.log[y].place == self.log[x].place
                        && property_of(&self.log[y].body) == property_of(&self.log[x].body)
                        && value_of(&self.log[y].body) == value_of(&self.log[x].body)
                        && e.at.precision > d.at.precision
                        && e.at.day >= d.at.day
                        && e.at.day < d.at.day + At::length(d.at.precision)
                        && self.authority(y) >= self.authority(x)
                        && before[y][0]
                            .is_none_or(|f| before[x][1].is_none_or(|t| f.at.day < t.at.day))
                        && before[x][0]
                            .is_none_or(|f| before[y][1].is_none_or(|t| f.at.day < t.at.day))
                        && !e.from_reference
                        && !self.rejected[y][ix(inside)]
                    {
                        let key = (e.at.precision, self.rank(y), e);
                        if best.is_none_or(|b| (key.0, key.1) > (b.0, b.1)) {
                            best = Some(key);
                        }
                    }
                }
                found[s] = best.map(|b| b.2);
            }
            // AMBIGUOUS: "narrowing that would leave X with no time is not
            // done" is taken side by side. A narrowed end only moves later, so
            // the end is applied first and the start only if time remains. It
            // could also mean that neither side is narrowed.
            if let Some(to) = found[1] {
                self.dates[x][1] = Some(to);
            }
            if let Some(from) = found[0] {
                let new = [Some(from), self.dates[x][1]];
                if !no_time(new) {
                    self.dates[x] = new;
                }
            }
        }
    }

    /// The reading of one property of one place on every day, from the
    /// statements in effect that `keep` lets in.
    fn reading(&self, place: usize, property: Property, keep: &dyn Fn(usize) -> bool) -> Reading {
        let mine: Vec<usize> = (0..self.log.len())
            .filter(|&i| {
                self.in_effect[i]
                    && self.log[i].place == place
                    && property_of(&self.log[i].body) == Some(property)
                    && keep(i)
            })
            .collect();
        let mut out: Reading = [None; N];
        for day in LO..HI {
            out[ix(day)] = mine
                .iter()
                .copied()
                .filter(|&i| covers(self.dates[i], day) && !self.rejected[i][ix(day)])
                .max_by_key(|&i| self.rank(i))
                .and_then(|i| value_of(&self.log[i].body));
        }
        if property != Property::Holds && place >= self.w.nodes {
            let holds = self.reading(place, Property::Holds, keep);
            for (title, held) in out.iter_mut().zip(holds) {
                if held.is_none() {
                    *title = None;
                }
            }
        }
        out
    }

    /// The date of the boundary `day` on side `s` (0 start, 1 end) of a run:
    /// the finest precision stated for that day on its own side, else on the
    /// other side.
    fn boundary(
        &self,
        place: usize,
        property: Property,
        day: Day,
        s: usize,
        keep: &dyn Fn(usize) -> bool,
    ) -> At {
        let with_holds = property != Property::Holds && place >= self.w.nodes;
        let on = |side: usize| {
            let mut found = Vec::new();
            for (i, st) in self.log.iter().enumerate() {
                let of = property_of(&st.body);
                if st.place != place
                    || !(of == Some(property) || with_holds && of == Some(Property::Holds))
                {
                    continue;
                }
                if self.in_effect[i] && keep(i) {
                    if let Some(d) = self.dates[i][side] {
                        found.push(d.at);
                    }
                }
                // A Correction's stated `from` is an end and its `to` a start.
                // AMBIGUOUS: every standing Correction counts, also inside a
                // base that does not have it (a higher index), because all
                // standing rejections apply there. It could also count only
                // the Corrections that are in the base.
                let cuts = matches!(&st.body, Body::Correction { replaces, .. }
                if replaces.iter().any(|&t| {
                    let (by, of) = (self.rank(i), self.rank(t));
                    self.live[t]
                        && property_of(&self.log[t].body) == property_of(&st.body)
                        && (of.0, of.1, of.2) <= (by.0, by.1, by.2)
                }));
                if self.live[i] && cuts {
                    if let Some(d) = self.stated[i][1 - side] {
                        found.push(d.at);
                    }
                }
            }
            found
                .into_iter()
                .filter(|at| at.day == day)
                .map(|at| at.precision)
                .max()
        };
        // Every change of a reading is at one of these dates, so the fallback
        // should never be taken.
        let precision = on(s).or_else(|| on(1 - s)).unwrap_or(Precision::Day);
        At { day, precision }
    }

    /// Step 4.
    fn unstated(&mut self) {
        let log = self.log;
        for i in 0..log.len() {
            if !self.live[i] {
                continue;
            }
            let place = log[i].place;
            match &log[i].body {
                Body::Contribution {
                    property, value, ..
                } => {
                    let [from, to] = self.dates[i];
                    if from.is_some() && to.is_some() {
                        continue;
                    }
                    let mut anchor = self.reference(i);
                    if let Some(f) = from {
                        anchor = anchor.max(f.at.day);
                    }
                    if let Some(t) = to {
                        anchor = anchor.min(t.at.day - 1);
                    }
                    let auth = self.authority(i);
                    let filled = {
                        let keep = |j: usize| {
                            j < i && !(is_ending(&log[j].body) && self.authority(j) < auth)
                        };
                        let base = self.reading(place, *property, &keep);
                        if base[ix(anchor)] != Some(*value) {
                            continue;
                        }
                        let (start, end) = run(&base, anchor);
                        let date = |day: Day, s: usize| Date {
                            at: self.boundary(place, *property, day, s, &keep),
                            from_reference: false,
                        };
                        [
                            from.or_else(|| start.map(|d| date(d, 0))),
                            to.or_else(|| end.map(|d| date(d, 1))),
                        ]
                    };
                    self.dates[i] = filled;
                }
                Body::End { property, .. } => self.fill_end(i, *property),
                Body::Replacement { newer } => {
                    // AMBIGUOUS: "standing" is taken as "its Episode stands": a
                    // Contribution rejected by a Retraction or Correction still
                    // gives an anchor or a start. Corrections of `Holds` give
                    // neither, as the rule says Contribution.
                    let holds = |p: usize| {
                        (0..log.len()).filter(move |&j| {
                            log[j].place == p
                                && matches!(
                                    log[j].body,
                                    Body::Contribution {
                                        property: Property::Holds,
                                        ..
                                    }
                                )
                        })
                    };
                    let anchor = holds(place)
                        .filter(|&j| self.live[j])
                        .map(|j| self.stated[j][0].map_or(self.reference(j), |d| d.at.day))
                        .min();
                    let start = anchor.and_then(|a| {
                        (0..log.len())
                            .filter(|&j| {
                                self.live[j]
                                    && log[j].place == *newer
                                    && property_of(&log[j].body) == Some(Property::Holds)
                                    && value_of(&log[j].body).is_some()
                                    && self.stated[j][0]
                                        .is_some_and(|d| !self.rejected[j][ix(d.at.day)])
                            })
                            .filter_map(|j| self.stated[j][0])
                            .filter(|d| d.at.day > a)
                            // Of equal days, the finest.
                            .min_by_key(|d| (d.at.day, std::cmp::Reverse(d.at.precision)))
                    });
                    match start {
                        Some(d) => {
                            self.dates[i] = [Some(d), None];
                            self.fill_end(i, Property::Holds);
                        }
                        None => self.in_effect[i] = false,
                    }
                }
                Body::Correction {
                    property, replaces, ..
                } => {
                    let named: Vec<usize> = replaces
                        .iter()
                        .copied()
                        .filter(|&j| j < log.len() && self.live[j] && self.in_effect[j])
                        .collect();
                    let same: Vec<usize> = named
                        .iter()
                        .copied()
                        .filter(|&j| property_of(&log[j].body) == Some(*property))
                        .collect();
                    let hull_of = same;
                    // AMBIGUOUS: with no named statement standing (all erased or
                    // retracted) nothing is cut, so the Correction speaks over
                    // its whole stated time. "Applies only where what it
                    // replaces applied" could also mean it then says nothing.
                    // A named Replacement or Correction that says nothing does
                    // not count either.
                    if hull_of.is_empty() {
                        continue;
                    }
                    let mut new = self.dates[i];
                    // `None` when any of them is open: an open side cuts nothing.
                    let low: Option<Vec<Date>> =
                        hull_of.iter().map(|&j| self.dates[j][0]).collect();
                    let low = low.and_then(|v| {
                        v.into_iter()
                            .min_by_key(|d| (d.at.day, std::cmp::Reverse(d.at.precision)))
                    });
                    let high: Option<Vec<Date>> =
                        hull_of.iter().map(|&j| self.dates[j][1]).collect();
                    let high =
                        high.and_then(|v| v.into_iter().max_by_key(|d| (d.at.day, d.at.precision)));
                    // AMBIGUOUS: a side is replaced only where the hull is
                    // strictly inside it; on the same day the Correction keeps
                    // its own date and precision.
                    if let Some(l) = low {
                        if new[0].is_none_or(|f| f.at.day < l.at.day) {
                            new[0] = Some(l);
                        }
                    }
                    if let Some(h) = high {
                        if new[1].is_none_or(|t| t.at.day > h.at.day) {
                            new[1] = Some(h);
                        }
                    }
                    self.dates[i] = new;
                    // Cut to nothing: it says nothing. It still rejects.
                    if no_time(new) {
                        self.in_effect[i] = false;
                    }
                }
                Body::Retraction { .. } | Body::Bound { .. } => {}
            }
        }
    }

    /// An End's `to`, from the run of days around its start in its base.
    fn fill_end(&mut self, i: usize, property: Property) {
        let [Some(from), None] = self.dates[i] else {
            return;
        };
        let place = self.log[i].place;
        let to = {
            let keep = |j: usize| j < i;
            let base = self.reading(place, property, &keep);
            run(&base, from.at.day).1.map(|d| Date {
                at: self.boundary(place, property, d, 1, &keep),
                from_reference: false,
            })
        };
        self.dates[i][1] = to;
    }

    /// Step 5 on every day.
    fn now(&self, place: usize, property: Property) -> Reading {
        self.reading(place, property, &|_| true)
    }

    fn cell(&self, place: usize, property: Property, r: &Reading, day: Day) -> Option<Cell> {
        let value = r[ix(day)]?;
        let (start, end) = run(r, day);
        let all = |_: usize| true;
        Some(Cell {
            value,
            from: start.map(|d| self.boundary(place, property, d, 0, &all)),
            to: end.map(|d| self.boundary(place, property, d, 1, &all)),
        })
    }

    /// The statements in effect that state the value read at `day`, overlap its
    /// run of days and are not rejected at `day`. Empty when nothing is read.
    fn stating(&self, place: usize, property: Property, day: Day) -> Vec<usize> {
        let r = self.now(place, property);
        let Some(value) = r[ix(day)] else {
            return Vec::new();
        };
        let (start, end) = run(&r, day);
        let (start, end) = (start.unwrap_or(LO), end.unwrap_or(HI));
        (0..self.log.len())
            .filter(|&i| {
                self.in_effect[i]
                    && self.log[i].place == place
                    && property_of(&self.log[i].body) == Some(property)
                    && value_of(&self.log[i].body) == Some(value)
                    && (start..end).any(|d| covers(self.dates[i], d))
                    && !self.rejected[i][ix(day)]
            })
            .collect()
    }
}

/// Belief after `k` transactions. `result[place][property as usize][day]`.
pub fn read(w: &World, log: &[Statement], gone: &Gone, k: usize) -> Vec<[Vec<Option<Cell>>; 3]> {
    let b = Belief::new(w, log, gone, k);
    (0..w.places)
        .map(|place| {
            Property::ALL.map(|property| {
                let r = b.now(place, property);
                (0..DAYS)
                    .map(|day| b.cell(place, property, &r, day))
                    .collect()
            })
        })
        .collect()
}

/// The statements the call adds at transaction `t`, or `None` when refused.
pub fn store(
    w: &World,
    log: &[Statement],
    gone: &Gone,
    t: usize,
    op: &Op,
) -> Option<Vec<Statement>> {
    let episode = match op {
        Op::Contribute { episode, .. }
        | Op::Correct { episode, .. }
        | Op::Retract { episode, .. }
        | Op::MoveDate { episode, .. }
        | Op::End { episode, .. }
        | Op::Replace { episode, .. } => *episode,
    };
    if !gone.stands(episode, t) {
        return None;
    }
    let b = Belief::new(w, log, gone, t);
    let edge = |place: usize| place >= w.nodes;
    let reads = |place: usize, p: Property, day: Day| b.now(place, p)[ix(day)];
    let statement = |place: usize, body: Body| Statement {
        place,
        episode,
        tx: t,
        body,
    };
    // On an Edge `Holds` is added unless given, and goes last.
    // AMBIGUOUS: a `Holds` the caller gave is also moved last. It could also
    // keep its place among the values.
    let with_holds = |place: usize, values: &[(Property, Value)]| {
        let mut all = values.to_vec();
        if edge(place) && !all.iter().any(|v| v.0 == Property::Holds) {
            all.push((Property::Holds, HELD));
        }
        all.sort_by_key(|v| v.0 == Property::Holds);
        all
    };
    let sorted = |mut v: Vec<usize>| {
        v.sort_unstable();
        v.dedup();
        v
    };

    match op {
        Op::Contribute {
            place,
            values,
            from,
            to,
            ..
        } => Some(
            with_holds(*place, values)
                .into_iter()
                .map(|(property, value)| {
                    statement(
                        *place,
                        Body::Contribution {
                            property,
                            value,
                            from: *from,
                            to: *to,
                        },
                    )
                })
                .collect(),
        ),
        Op::Correct {
            place,
            day,
            values,
            from,
            to,
            ..
        } => {
            let seen = with_holds(*place, values);
            let allowed = if edge(*place) {
                reads(*place, Property::Holds, *day).is_some()
            } else {
                values.iter().any(|v| reads(*place, v.0, *day).is_some())
            };
            if !allowed {
                return None;
            }
            let replaces = sorted(
                seen.iter()
                    .flat_map(|v| b.stating(*place, v.0, *day))
                    .collect(),
            );
            Some(
                seen.into_iter()
                    .map(|(property, value)| {
                        statement(
                            *place,
                            Body::Correction {
                                property,
                                value,
                                from: *from,
                                to: *to,
                                replaces: replaces.clone(),
                            },
                        )
                    })
                    .collect(),
            )
        }
        Op::Retract {
            place,
            day,
            properties,
            ..
        } => {
            if !properties.iter().any(|&p| reads(*place, p, *day).is_some()) {
                return None;
            }
            // AMBIGUOUS: only the named properties are targeted. "As for a
            // Correction" could bring in `Holds` on an Edge (so that retracting
            // a Title retracts the Edge), and "naming Holds retracts the Edge"
            // could mean that its Title and Name statements are targeted too.
            // As chosen, a later `Holds` Contribution brings the old Title back.
            let targets = sorted(
                properties
                    .iter()
                    .flat_map(|&p| b.stating(*place, p, *day))
                    .collect(),
            );
            Some(vec![statement(*place, Body::Retraction { targets })])
        }
        Op::MoveDate {
            place,
            day,
            property,
            side,
            at,
            ..
        } => {
            let r = b.now(*place, *property);
            r[ix(*day)]?;
            let (start, end) = run(&r, *day);
            let s = side_ix(*side);
            // AMBIGUOUS: an open side has no day to move, so the call is
            // refused. It could also be read as giving the side its first date.
            let old = [start, end][s]?;
            let mut targets: Vec<(usize, usize)> = Vec::new();
            for (i, st) in log.iter().enumerate() {
                if !b.live[i]
                    || !b.in_effect[i]
                    || st.place != *place
                    || property_of(&st.body) != Some(*property)
                    || matches!(st.body, Body::Replacement { .. })
                {
                    continue;
                }
                for (side, d) in b.stated[i].into_iter().enumerate() {
                    if d.is_some_and(|d| d.at.day == old) {
                        targets.push((i, side));
                    }
                }
            }
            // AMBIGUOUS: the "Correction-style targets" are those of the named
            // property only, without the `Holds` a Correction adds on an Edge.
            // With them, a Title boundary made by `Holds` could be moved. As
            // chosen, it can only be moved if a Title statement has that date.
            for i in b.stating(*place, *property, *day) {
                if b.dates[i][s].is_some_and(|d| d.at.day == old) {
                    targets.push((i, s));
                }
            }
            targets.sort_unstable();
            targets.dedup();
            if targets.is_empty() {
                return None;
            }
            // AMBIGUOUS: "unless the date does not change" is taken as the same
            // first day (a change of precision only), and as lifting both
            // no-time refusals.
            if at.at.day != old {
                let empty_run = match side {
                    Side::From => end.is_some_and(|e| at.at.day >= e),
                    Side::To => start.is_some_and(|f| at.at.day <= f),
                };
                // AMBIGUOUS: target statements are judged on their dates after
                // step 4, filled ones included. Judging only stated dates would
                // refuse less, since a filled date is worked out again.
                let empty_target = targets.iter().any(|&(i, side)| {
                    let mut d = b.dates[i];
                    d[side] = Some(*at);
                    no_time(d)
                });
                if empty_run || empty_target {
                    return None;
                }
            }
            let targets = targets
                .into_iter()
                .map(|(i, s)| (i, if s == 0 { Side::From } else { Side::To }))
                .collect();
            Some(vec![statement(*place, Body::Bound { targets, at: *at })])
        }
        Op::End {
            place,
            properties,
            at,
            ..
        } => {
            let mut out: Vec<Statement> = Vec::new();
            for &property in properties {
                let r = b.now(*place, property);
                let here = r[ix(at.at.day)];
                let new = Body::End { property, at: *at };
                if here.is_some()
                    && here == r[ix(at.at.day - 1)]
                    && !out.iter().any(|s| s.body == new)
                {
                    out.push(statement(*place, new));
                }
            }
            (!out.is_empty()).then_some(out)
        }
        Op::Replace { older, newer, .. } => {
            let exists = |place: usize| b.now(place, Property::Holds).iter().any(Option::is_some);
            // AMBIGUOUS: "has a stated start" is taken as what the Replacement
            // itself looks for: a standing `Holds` Contribution of the newer
            // Edge with a stated `from` (a filled date does not count). It
            // could also mean the start of a run that the Edge reads.
            let has_start = log.iter().enumerate().any(|(i, s)| {
                b.live[i]
                    && s.place == *newer
                    && matches!(
                        s.body,
                        Body::Contribution {
                            property: Property::Holds,
                            ..
                        }
                    )
                    && b.stated[i][0].is_some()
            });
            if !exists(*older) || !exists(*newer) || !has_start {
                return None;
            }
            Some(vec![statement(*older, Body::Replacement { newer: *newer })])
        }
    }
}
