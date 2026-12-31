//! PROTOTYPE. The rough merge of `RULES.md`, over intervals.
//!
//! `timeline` cuts time at every date and reads each piece once. Nothing here
//! walks days.

use std::collections::BTreeSet;

use super::*;

const OPEN_START: Day = Day::MIN;
const OPEN_END: Day = Day::MAX;

type Rank = (i64, Day, usize, usize);

/// A statement that gives a property a value or a null, with its dates as they
/// are at the current step.
#[derive(Clone, Copy)]
struct Claim {
    index: usize,
    place: usize,
    property: Property,
    value: Option<Value>,
    from: Option<Date>,
    to: Option<Date>,
    rank: Rank,
}

/// A rejection of one claim over `[from, to)`.
#[derive(Clone, Copy)]
struct Reject {
    target: usize,
    from: Option<Date>,
    to: Option<Date>,
}

/// One run of days that reads the same.
#[derive(Clone, Copy, Debug)]
struct Run {
    from: Day,
    to: Day,
    value: Option<Value>,
}

struct Belief<'a> {
    w: &'a World,
    claims: Vec<Claim>,
    rejects: Vec<Reject>,
}

fn start(d: Option<Date>) -> Day {
    d.map_or(OPEN_START, |d| d.at.day)
}

fn end(d: Option<Date>) -> Day {
    d.map_or(OPEN_END, |d| d.at.day)
}

fn covers(from: Option<Date>, to: Option<Date>, day: Day) -> bool {
    start(from) <= day && day < end(to)
}

fn inside(fine: At, coarse: At) -> bool {
    fine.precision > coarse.precision && At::new(fine.day, coarse.precision).day == coarse.day
}

fn contains(coarse: At, fine: At) -> bool {
    At::new(fine.day, coarse.precision).day == coarse.day && fine.precision >= coarse.precision
}

impl<'a> Belief<'a> {
    fn rejected(&self, claim: usize, day: Day) -> bool {
        self.rejects
            .iter()
            .any(|r| r.target == claim && covers(r.from, r.to, day))
    }

    fn is_edge(&self, place: usize) -> bool {
        place >= self.w.nodes
    }

    /// The claims that bound a property's runs: its own, and on an Edge those
    /// of `Holds`.
    fn relevant(&self, place: usize, p: Property) -> impl Iterator<Item = &Claim> {
        let gate = self.is_edge(place);
        self.claims.iter().filter(move |c| {
            c.place == place && (c.property == p || (gate && c.property == Property::Holds))
        })
    }

    /// The dates of those claims, and of what rejects them, as (is a start,
    /// date).
    fn dates(&self, place: usize, p: Property) -> Vec<(bool, At)> {
        let mut out = vec![];
        for c in self.relevant(place, p) {
            out.extend(c.from.map(|d| (true, d.at)));
            out.extend(c.to.map(|d| (false, d.at)));
            for r in self.rejects.iter().filter(|r| r.target == c.index) {
                out.extend(r.from.map(|d| (false, d.at)));
                out.extend(r.to.map(|d| (true, d.at)));
            }
        }
        out
    }

    fn winner(&self, place: usize, p: Property, day: Day) -> Option<Value> {
        self.claims
            .iter()
            .filter(|c| c.place == place && c.property == p && covers(c.from, c.to, day))
            .filter(|c| !self.rejected(c.index, day))
            .max_by_key(|c| c.rank)
            .and_then(|c| c.value)
    }

    fn reading(&self, place: usize, p: Property, day: Day) -> Option<Value> {
        if self.is_edge(place)
            && p != Property::Holds
            && self.winner(place, Property::Holds, day).is_none()
        {
            return None;
        }
        self.winner(place, p, day)
    }

    /// The runs of a property, in order, over all time.
    fn timeline(&self, place: usize, p: Property) -> Vec<Run> {
        let cuts: BTreeSet<Day> = self.dates(place, p).iter().map(|d| d.1.day).collect();
        let mut edges = vec![OPEN_START];
        edges.extend(cuts);
        edges.push(OPEN_END);
        let mut out: Vec<Run> = vec![];
        for pair in edges.windows(2) {
            let (from, to) = (pair[0], pair[1]);
            let day = if from == OPEN_START {
                to.saturating_sub(1).min(0) - 1
            } else {
                from
            };
            let value = self.reading(place, p, day);
            match out.last_mut() {
                Some(last) if last.value == value => last.to = to,
                _ => out.push(Run { from, to, value }),
            }
        }
        out
    }

    fn run_at(&self, place: usize, p: Property, day: Day) -> Run {
        let runs = self.timeline(place, p);
        *runs
            .iter()
            .find(|r| r.from <= day && day < r.to)
            .expect("runs cover all time")
    }

    /// The date of a run's end that lies at `day`.
    fn at(&self, place: usize, p: Property, is_start: bool, day: Day) -> Option<At> {
        if day == OPEN_START || day == OPEN_END {
            return None;
        }
        let dates = self.dates(place, p);
        let finest = |same: bool| {
            dates
                .iter()
                .filter(|(s, at)| (*s == is_start) == same && at.day == day)
                .map(|(_, at)| at.precision)
                .max()
        };
        finest(true)
            .or_else(|| finest(false))
            .map(|precision| At { day, precision })
    }

    fn filled(&self, place: usize, p: Property, run: Run) -> (Option<Date>, Option<Date>) {
        let date = |is_start, day| {
            self.at(place, p, is_start, day).map(|at| Date {
                at,
                from_reference: false,
            })
        };
        (date(true, run.from), date(false, run.to))
    }
}

fn rank(w: &World, i: usize, s: &Statement) -> Rank {
    let e = w.episodes[s.episode];
    (e.authority, e.reference, s.tx, i)
}

/// The rejections that follow from the claims' dates as they are now.
fn rejections<'a>(
    _log: &'a [Statement],
    claims: &[Claim],
    live: impl Iterator<Item = (usize, &'a Statement)>,
    order: impl Fn(usize) -> (i64, Day, usize),
) -> Vec<Reject> {
    let mut rejects = vec![];
    for (i, s) in live {
        let (targets, property, from, to) = match &s.body {
            Body::Retraction { targets } => (targets, None, None, None),
            Body::Correction { replaces, .. } => {
                let Some(me) = claims.iter().find(|c| c.index == i) else {
                    continue;
                };
                (replaces, Some(me.property), me.from, me.to)
            }
            _ => continue,
        };
        for &t in targets {
            let same = claims
                .iter()
                .any(|c| c.index == t && property.is_none_or(|p| p == c.property));
            if same && order(t) <= order(i) {
                rejects.push(Reject {
                    target: t,
                    from,
                    to,
                });
            }
        }
    }

    rejects
}

/// Belief after `k` transactions, through step 4.
fn belief<'a>(w: &'a World, log: &[Statement], gone: &Gone, k: usize) -> Belief<'a> {
    belief_to(w, log, gone, k, true)
}

fn belief_to<'a>(w: &'a World, log: &[Statement], gone: &Gone, k: usize, fill: bool) -> Belief<'a> {
    let standing: Vec<bool> = log
        .iter()
        .map(|s| s.tx < k && gone.stands(s.episode, k))
        .collect();
    let live = || log.iter().enumerate().filter(|&(i, _)| standing[i]);
    let order = |i: usize| {
        let r = rank(w, i, &log[i]);
        (r.0, r.1, r.2)
    };

    // 1. Stated dates.
    let mut claims: Vec<Claim> = live()
        .filter_map(|(i, s)| {
            let (property, value, from, to) = match s.body {
                Body::Contribution {
                    property,
                    value,
                    from,
                    to,
                }
                | Body::Correction {
                    property,
                    value,
                    from,
                    to,
                    ..
                } => (property, Some(value), from, to),
                Body::End { property, at } => (property, None, Some(at), None),
                _ => return None,
            };
            Some(Claim {
                index: i,
                place: s.place,
                property,
                value,
                from,
                to,
                rank: rank(w, i, s),
            })
        })
        .collect();

    // 2. Bound statements.
    let mut bounds: Vec<(usize, &Vec<(usize, Side)>, Date)> = live()
        .filter_map(|(i, s)| match &s.body {
            Body::Bound { targets, at } => Some((i, targets, *at)),
            _ => None,
        })
        .filter(|&(i, targets, _)| {
            targets
                .iter()
                .all(|&(t, _)| !standing[t] || order(t).0 <= order(i).0)
        })
        .collect();
    bounds.sort_by_key(|&(i, ..)| std::cmp::Reverse(rank(w, i, &log[i])));
    for claim in &mut claims {
        let own = (claim.from, claim.to);
        let mut set: Vec<(Side, Date)> = vec![];
        let apply = |set: &[(Side, Date)]| {
            set.iter().fold(own, |mut span, &(side, date)| {
                match side {
                    Side::From => span.0 = Some(date),
                    Side::To => span.1 = Some(date),
                }
                span
            })
        };
        for &(_, targets, at) in &bounds {
            for &(_, side) in targets.iter().filter(|t| t.0 == claim.index) {
                if set.iter().any(|s| s.0 == side) {
                    continue;
                }
                let stated = match side {
                    Side::From => own.0,
                    Side::To => own.1,
                };
                let date = match stated {
                    Some(d) if contains(at.at, d.at) => d,
                    _ => at,
                };
                let crosses = set.iter().any(|&(_, other)| match side {
                    Side::From => date.at.day >= other.at.day,
                    Side::To => date.at.day <= other.at.day,
                });
                if !crosses {
                    set.push((side, date));
                }
            }
        }
        while {
            let (from, to) = apply(&set);
            start(from) >= end(to) && set.pop().is_some()
        } {}
        (claim.from, claim.to) = apply(&set);
    }

    let mut b = Belief {
        w,
        rejects: rejections(log, &claims, live(), order),
        claims,
    };

    // 3. A vaguer date reads as a finer one.
    let before = b.claims.clone();
    let states = |c: &Claim| {
        matches!(
            log[c.index].body,
            Body::Contribution { .. } | Body::Correction { .. }
        )
    };
    for n in 0..b.claims.len() {
        let x = before[n];
        if !states(&x) {
            continue;
        }
        for side in [Side::To, Side::From] {
            let pick = |c: &Claim| match side {
                Side::From => c.from,
                Side::To => c.to,
            };
            let Some(mine) = pick(&x) else { continue };
            let best = before
                .iter()
                .filter(|y| {
                    states(y)
                        && !matches!(&log[x.index].body, Body::Correction { replaces, .. } if replaces.contains(&y.index))
                        && y.place == x.place
                        && y.property == x.property
                        && y.value == x.value
                        && y.rank.0 >= x.rank.0
                        && start(y.from) < end(x.to)
                        && start(x.from) < end(y.to)
                })
                .filter_map(|y| Some((pick(y)?, y)))
                .filter(|(d, y)| {
                    let day = match side {
                        Side::From => d.at.day,
                        Side::To => d.at.day - 1,
                    };
                    !d.from_reference && inside(d.at, mine.at) && !b.rejected(y.index, day)
                })
                .max_by_key(|(d, y)| (d.at.precision, y.rank));
            let Some((date, _)) = best else { continue };
            let fine = Date {
                at: date.at,
                from_reference: mine.from_reference,
            };
            let mut next = b.claims[n];
            match side {
                Side::From => next.from = Some(fine),
                Side::To => next.to = Some(fine),
            }
            if start(next.from) < end(next.to) {
                b.claims[n] = next;
            }
        }
    }

    // A Correction rejects over its dates as step 3 leaves them.
    b.rejects = rejections(log, &b.claims, live(), order);
    if !fill {
        return b;
    }

    // 4. Dates nobody stated, in index order.
    let stated = b.claims.clone();
    let mut all: Vec<usize> = live()
        .filter(|(_, s)| {
            matches!(
                s.body,
                Body::Contribution { .. }
                    | Body::Correction { .. }
                    | Body::End { .. }
                    | Body::Replacement { .. }
            )
        })
        .map(|(i, _)| i)
        .collect();
    all.sort_unstable();
    let ending = |i: usize| matches!(log[i].body, Body::End { .. } | Body::Replacement { .. });
    let mut done: Vec<Claim> = vec![];
    for i in all {
        let s = &log[i];
        let my_rank = rank(w, i, s);
        let base = |cuts_low: bool| Belief {
            w,
            claims: done
                .iter()
                .filter(|c| cuts_low || !ending(c.index) || c.rank.0 >= my_rank.0)
                .copied()
                .collect(),
            rejects: b.rejects.clone(),
        };
        match &s.body {
            Body::Replacement { newer } => {
                let anchor = stated
                    .iter()
                    .filter(|c| {
                        c.place == s.place
                            && c.property == Property::Holds
                            && matches!(log[c.index].body, Body::Contribution { .. })
                    })
                    .map(|c| {
                        c.from
                            .map_or(w.episodes[log[c.index].episode].reference, |d| d.at.day)
                    })
                    .min();
                let new_start = stated
                    .iter()
                    .filter(|c| {
                        c.place == *newer
                            && c.property == Property::Holds
                            && c.value.is_some()
                            && c.from.is_some_and(|d| !b.rejected(c.index, d.at.day))
                    })
                    .filter_map(|c| c.from)
                    .filter(|d| anchor.is_some_and(|a| d.at.day > a))
                    .min_by_key(|d| (d.at.day, std::cmp::Reverse(d.at.precision)));
                let Some(from) = new_start else { continue };
                let run = base(true).run_at(s.place, Property::Holds, from.at.day);
                let to = base(true).filled(s.place, Property::Holds, run).1;
                done.push(Claim {
                    index: i,
                    place: s.place,
                    property: Property::Holds,
                    value: None,
                    from: Some(from),
                    to,
                    rank: my_rank,
                });
            }
            Body::End { .. } => {
                let mut me = *stated.iter().find(|c| c.index == i).expect("an End claims");
                let view = base(true);
                let day = start(me.from);
                let run = view.run_at(me.place, me.property, day);
                me.to = view.filled(me.place, me.property, run).1;
                done.push(me);
            }
            Body::Contribution { .. } => {
                let mut me = *stated.iter().find(|c| c.index == i).expect("it claims");
                let view = base(false);
                let mut anchor = w.episodes[s.episode].reference;
                anchor = anchor.max(start(me.from));
                anchor = anchor.min(end(me.to).saturating_sub(1));
                if view.reading(me.place, me.property, anchor) == me.value {
                    let run = view.run_at(me.place, me.property, anchor);
                    let (from, to) = view.filled(me.place, me.property, run);
                    me.from = me.from.or(from);
                    me.to = me.to.or(to);
                }
                done.push(me);
            }
            Body::Correction { replaces, .. } => {
                let mut me = *stated.iter().find(|c| c.index == i).expect("it claims");
                let named = |c: &&Claim| replaces.contains(&c.index);
                let hull = done
                    .iter()
                    .filter(named)
                    .filter(|c| c.property == me.property)
                    .map(|c| (c.from, c.to))
                    .reduce(|a, b| {
                        (
                            a.0.zip(b.0)
                                .map(|(x, y)| if x.at.day <= y.at.day { x } else { y }),
                            a.1.zip(b.1)
                                .map(|(x, y)| if x.at.day >= y.at.day { x } else { y }),
                        )
                    });
                if let Some((from, to)) = hull {
                    if start(from) > start(me.from) {
                        me.from = from;
                    }
                    if end(to) < end(me.to) {
                        me.to = to;
                    }
                }
                // Cut to nothing, it says nothing. It still rejects.
                if start(me.from) < end(me.to) {
                    done.push(me);
                }
            }
            _ => unreachable!(),
        }
    }
    b.claims = done;
    b
}

/// Belief after `k` transactions, day by day: `[place][property][day]`.
pub fn read(w: &World, log: &[Statement], gone: &Gone, k: usize) -> Vec<[Vec<Option<Cell>>; 3]> {
    let b = belief(w, log, gone, k);
    (0..w.places)
        .map(|place| {
            Property::ALL.map(|p| {
                let mut cells = vec![None; DAYS as usize];
                for run in b.timeline(place, p) {
                    let Some(value) = run.value else { continue };
                    let cell = Cell {
                        value,
                        from: b.at(place, p, true, run.from),
                        to: b.at(place, p, false, run.to),
                    };
                    for day in run.from.max(0)..run.to.min(DAYS) {
                        cells[day as usize] = Some(cell);
                    }
                }
                cells
            })
        })
        .collect()
}

/// The statements in effect that state what the caller saw, for each property
/// it saw that reads a value.
fn cited(b: &Belief, place: usize, properties: &[Property], day: Day) -> Vec<usize> {
    let mut out = BTreeSet::new();
    for &p in properties {
        let Some(value) = b.reading(place, p, day) else {
            continue;
        };
        let run = b.run_at(place, p, day);
        out.extend(
            b.claims
                .iter()
                .filter(|c| c.place == place && c.property == p && c.value == Some(value))
                .filter(|c| start(c.from) < end(c.to))
                .filter(|c| start(c.from) < run.to && run.from < end(c.to))
                .filter(|c| !b.rejected(c.index, day))
                .map(|c| c.index),
        );
    }
    out.into_iter().collect()
}

/// The statements the call adds at transaction `t`, or `None` when refused.
pub fn store(
    w: &World,
    log: &[Statement],
    gone: &Gone,
    t: usize,
    op: &Op,
) -> Option<Vec<Statement>> {
    let episode = match *op {
        Op::Contribute { episode, .. }
        | Op::Correct { episode, .. }
        | Op::Retract { episode, .. }
        | Op::MoveDate { episode, .. }
        | Op::End { episode, .. }
        | Op::Replace { episode, .. } => episode,
    };
    if !gone.stands(episode, t) {
        return None;
    }
    let b = belief(w, log, gone, t);
    let edge = |place: usize| place >= w.nodes;
    let new = |place, body| Statement {
        place,
        episode,
        tx: t,
        body,
    };
    let with_holds = |place: usize, values: &[(Property, Value)]| {
        let mut values = values.to_vec();
        if edge(place) && !values.iter().any(|v| v.0 == Property::Holds) {
            values.push((Property::Holds, HELD));
        }
        values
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
                    new(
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
            let there = if edge(*place) {
                b.reading(*place, Property::Holds, *day).is_some()
            } else {
                values
                    .iter()
                    .any(|v| b.reading(*place, v.0, *day).is_some())
            };
            if !there {
                return None;
            }
            let values = with_holds(*place, values);
            let seen: Vec<Property> = values.iter().map(|v| v.0).collect();
            let replaces = cited(&b, *place, &seen, *day);
            Some(
                values
                    .into_iter()
                    .map(|(property, value)| {
                        new(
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
            if properties
                .iter()
                .all(|&p| b.reading(*place, p, *day).is_none())
            {
                return None;
            }
            let targets = cited(&b, *place, properties, *day);
            Some(vec![new(*place, Body::Retraction { targets })])
        }
        &Op::MoveDate {
            place,
            day,
            property,
            side,
            at,
            ..
        } => {
            b.reading(place, property, day)?;
            let run = b.run_at(place, property, day);
            let old = match side {
                Side::From => run.from,
                Side::To => run.to,
            };
            if old == OPEN_START || old == OPEN_END {
                return None;
            }
            let pick = |c: &Claim, side| match side {
                Side::From => start(c.from),
                Side::To => end(c.to),
            };
            // Stated dates are those before step 4.
            let mut targets: BTreeSet<(usize, bool)> = BTreeSet::new();
            let stated = stated_dates(w, log, gone, t);
            for c in &stated {
                if c.place != place
                    || c.property != property
                    || !b.claims.iter().any(|x| x.index == c.index)
                {
                    continue;
                }
                for (s, d) in [(Side::From, c.from), (Side::To, c.to)] {
                    if d.is_some_and(|d| d.at.day == old) {
                        targets.insert((c.index, s == Side::To));
                    }
                }
            }
            for i in cited(&b, place, &[property], day) {
                let has = b
                    .claims
                    .iter()
                    .any(|c| c.index == i && pick(c, side) == old);
                if has && !matches!(log[i].body, Body::Replacement { .. }) {
                    targets.insert((i, side == Side::To));
                }
            }
            let moved = |mut from: Day, mut to: Day, side| {
                match side {
                    Side::From => from = at.at.day,
                    Side::To => to = at.at.day,
                }
                from >= to
            };
            let side_of = |to| if to { Side::To } else { Side::From };
            let emptied = targets.iter().any(|&(i, to)| {
                b.claims
                    .iter()
                    .filter(|c| c.index == i)
                    .any(|c| moved(start(c.from), end(c.to), side_of(to)))
            });
            let unchanged = old == at.at.day;
            if targets.is_empty() || (!unchanged && (moved(run.from, run.to, side) || emptied)) {
                return None;
            }
            Some(vec![new(
                place,
                Body::Bound {
                    targets: targets
                        .into_iter()
                        .map(|(i, to)| (i, side_of(to)))
                        .collect(),
                    at,
                },
            )])
        }
        Op::End {
            place,
            properties,
            at,
            ..
        } => {
            let day = at.at.day;
            let out: Vec<Statement> = properties
                .iter()
                .filter(|&&p| {
                    let here = b.reading(*place, p, day);
                    here.is_some() && b.reading(*place, p, day - 1) == here
                })
                .map(|&property| new(*place, Body::End { property, at: *at }))
                .collect();
            (!out.is_empty()).then_some(out)
        }
        &Op::Replace { older, newer, .. } => {
            let exists = |place| {
                b.timeline(place, Property::Holds)
                    .iter()
                    .any(|r| r.value.is_some())
            };
            let starts = stated_dates(w, log, gone, t).iter().any(|c| {
                c.place == newer
                    && c.property == Property::Holds
                    && c.from.is_some()
                    && matches!(log[c.index].body, Body::Contribution { .. })
            });
            (exists(older) && exists(newer) && starts)
                .then(|| vec![new(older, Body::Replacement { newer })])
        }
    }
}

/// The claims as step 3 leaves them.
fn stated_dates(w: &World, log: &[Statement], gone: &Gone, k: usize) -> Vec<Claim> {
    belief_to(w, log, gone, k, false).claims
}
