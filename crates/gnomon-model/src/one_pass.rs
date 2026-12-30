//! PROTOTYPE, see `FINDINGS.md`. The merge and Erasure rules as one pass over a log of rows, to
//! compare with the model of the parent module.
//!
//! It differs in three ways:
//!
//! - A bound that a write takes from another Episode is stored on the write
//!   itself, not as a bound statement for each supplier. [`Taking`] says how it
//!   is judged later.
//! - A statement of a bound is one row that names every bound it moves. The
//!   rows apply in the order they were recorded, and one applies whole or not
//!   at all, so no set of held groups has to be solved.
//! - A Kind's rule is fixed once anything is stored, so no row records it.
//!
//! The merge itself, which picks a winner for each property and day, is the
//! same.

use super::{
    Case, Day, Episode, Erased, Erasure, HOLDS, Outcome, Property, Read, Rule, Side, Step, Tx,
    ValidTime, Value, Write, instant, writer,
};

/// How a merge judges a bound taken from another Episode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taking {
    /// It is the bound that the rows it was taken from have now.
    Rows,
    /// It is the instant it was, while any standing row states that instant, of
    /// the place it was taken from or of one that place took it from.
    Instant,
}

/// The bound a write took: the instant, the places whose rows may state it, and
/// the rows that had the bound where it was read. The places are the one it
/// was read from and, where that one had taken the same instant, those it took
/// it from: a repeat of an Edge that ends where another starts takes an end
/// that only the other Edge's rows state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Taken {
    at: Day,
    places: Vec<usize>,
    rows: Vec<(usize, Side)>,
}

/// One bound of a row: what its own Episode stated, and what it took. The
/// taken bound applies while it stands, and else the Episode's own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bound {
    own: Option<Day>,
    taken: Option<Taken>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Body {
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
    place: usize,
    episode: usize,
    tx: usize,
    ord: usize,
    body: Body,
}

/// One transaction: one of the parent model's, or one of the two that join
/// two places, which that model does not have.
#[derive(Clone, Debug)]
pub enum Op {
    Tx(Tx),
    /// A write that ends where the Version of place `other` that holds at
    /// `day` starts. Its own `valid.stop` is what its Episode stated.
    WriteUntil {
        write: Write,
        other: usize,
        day: Day,
    },
    /// A statement that the Version of `node` that holds at `day` ends where
    /// the Version of `other` that holds at `other_day` starts.
    EndAtStart {
        node: usize,
        episode: usize,
        day: Day,
        other: usize,
        other_day: Day,
    },
}

/// The log, and the Episode Retractions as (Episode, Recorded time).
#[derive(Clone, Debug)]
pub struct Log {
    pub taking: Taking,
    rule: Rule,
    pub rows: Vec<Row>,
    retractions: Vec<(usize, usize)>,
}

type Key = (i64, i64, usize, usize);

/// What one pass leaves: the Valid time of each row that counts.
struct State(Vec<Option<ValidTime>>);

fn side_of(v: ValidTime, side: Side) -> Option<Day> {
    match side {
        Side::From => v.start,
        Side::To => v.stop,
    }
}

fn moved(mut v: ValidTime, side: Side, at: Day) -> ValidTime {
    match side {
        Side::From => v.start = Some(at),
        Side::To => v.stop = Some(at),
    }
    v
}

fn empty(v: ValidTime) -> bool {
    matches!((v.start, v.stop), (Some(a), Some(b)) if a >= b)
}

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

    /// Whether each row stands after `k` transactions.
    fn standing(&self, c: &Case, er: &Erased, k: usize) -> Vec<bool> {
        let mut out: Vec<bool> = vec![];
        for row in &self.rows {
            let of = match &row.body {
                Body::Claim { of: Some(of), .. } => of.iter().any(|&i| out[i]),
                _ => true,
            };
            out.push(
                row.tx < k
                    && of
                    && !er.episode_gone(c, row.episode)
                    && !self.retracted(row.episode, k),
            );
        }
        out
    }

    /// Whether a standing row of one of `places` states the instant `at` itself.
    fn states(&self, standing: &[bool], places: &[usize], at: Day) -> bool {
        self.rows.iter().zip(standing).any(|(row, &stands)| {
            stands
                && places.contains(&row.place)
                && match &row.body {
                    Body::Claim { from, to, .. } => from.own == Some(at) || to.own == Some(at),
                    Body::Move { at: bound, .. } => bound.own == Some(at),
                }
        })
    }

    fn resolve(
        &self,
        c: &Case,
        standing: &[bool],
        so_far: &[Option<ValidTime>],
        bound: &Bound,
    ) -> Option<Day> {
        let taken = bound.taken.as_ref().and_then(|t| match self.taking {
            Taking::Instant => self.states(standing, &t.places, t.at).then_some(t.at),
            Taking::Rows => t
                .rows
                .iter()
                .filter_map(|&(i, side)| Some((i, side_of(so_far[i]?, side)?)))
                .max_by_key(|&(i, _)| self.key(c, &self.rows[i]))
                .map(|(_, at)| at),
        });
        taken.or(bound.own)
    }

    /// The one pass: each standing row in the order it was recorded. A repeat
    /// can state a start and an end, in two rows. Where the start is refused,
    /// it is tried once more after the end, which can make room for it.
    fn state(&self, c: &Case, er: &Erased, k: usize) -> State {
        let standing = self.standing(c, er, k);
        let mut valid: Vec<Option<ValidTime>> = vec![];
        // The statement that last moved each bound.
        let mut moved_by: Vec<[Option<Key>; 2]> = vec![[None; 2]; self.rows.len()];
        let mut refused: Option<usize> = None;
        for (i, row) in self.rows.iter().enumerate() {
            valid.push(None);
            if !standing[i] {
                continue;
            }
            match &row.body {
                Body::Claim { from, to, .. } => {
                    let v = ValidTime {
                        start: self.resolve(c, &standing, &valid, from),
                        stop: self.resolve(c, &standing, &valid, to),
                    };
                    valid[i] = (!empty(v)).then_some(v);
                }
                Body::Move { .. } => {
                    let applied = self.apply(c, &standing, &mut valid, &mut moved_by, i);
                    let before = refused.take().filter(|&j| self.rows[j].tx == row.tx);
                    if applied && let Some(j) = before {
                        self.apply(c, &standing, &mut valid, &mut moved_by, j);
                    }
                    refused = (!applied).then_some(i);
                }
            }
        }
        State(valid)
    }

    /// Applies the statement of a bound in row `i` to every bound it names
    /// that is left, or to none of them, and returns whether it did.
    fn apply(
        &self,
        c: &Case,
        standing: &[bool],
        valid: &mut [Option<ValidTime>],
        moved_by: &mut [[Option<Key>; 2]],
        i: usize,
    ) -> bool {
        let row = &self.rows[i];
        let Body::Move { targets, at } = &row.body else {
            return false;
        };
        let Some(at) = self.resolve(c, standing, valid, at) else {
            return false;
        };
        let mine = self.key(c, row);
        let targets: Vec<_> = targets
            .iter()
            .filter_map(|&(j, side)| Some((j, side, valid[j]?)))
            .collect();
        let refused = targets.iter().any(|&(j, side, v)| {
            let outranked = self.rule == Rule::Ranked
                && (c.ep(self.rows[j].episode).authority > mine.0
                    || moved_by[j][side as usize].is_some_and(|by| by > mine));
            outranked || empty(moved(v, side, at))
        });
        if !refused {
            for (j, side, _) in targets {
                valid[j] = valid[j].map(|v| moved(v, side, at));
                moved_by[j][side as usize] = Some(mine);
            }
        }
        !refused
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

    fn values(&self, c: &Case, state: &State, place: usize, d: Day) -> [Value; 2] {
        let is_edge = place >= c.node_scopes.len();
        if is_edge && self.value(c, state, place, Property::Holds, d).is_none() {
            return [None; 2];
        }
        Property::ALL.map(|p| self.value(c, state, place, p, d))
    }

    /// The rows of a place that count, each side with its bound.
    fn bounds<'a>(
        &'a self,
        state: &'a State,
        place: usize,
    ) -> impl Iterator<Item = (usize, Side, Option<Day>)> + 'a {
        self.rows
            .iter()
            .enumerate()
            .filter(move |(_, row)| row.place == place)
            .filter_map(|(i, _)| state.0[i].map(|v| (i, v)))
            .flat_map(|(i, v)| [(i, Side::From, v.start), (i, Side::To, v.stop)])
    }

    /// The start and the end of the Version of a place that holds at `d`.
    fn version(&self, c: &Case, state: &State, place: usize, d: Day) -> [Option<Day>; 2] {
        let here = self.values(c, state, place, d);
        let at = || self.bounds(state, place).filter_map(|(_, _, at)| at);
        [
            at().filter(|&b| b <= d && self.values(c, state, place, b - 1) != here)
                .max(),
            at().filter(|&b| d < b && self.values(c, state, place, b) != here)
                .min(),
        ]
    }

    fn take(&self, state: &State, place: usize, at: Day) -> Taken {
        let rows = self
            .bounds(state, place)
            .filter(|&(_, _, b)| b == Some(at))
            .map(|(i, side, _)| (i, side))
            .collect();
        let took = self
            .rows
            .iter()
            .filter(|row| row.place == place)
            .flat_map(|row| match &row.body {
                Body::Claim { from, to, .. } => vec![from, to],
                Body::Move { at, .. } => vec![at],
            })
            .filter_map(|bound| bound.taken.as_ref())
            .filter(|taken| taken.at == at)
            .flat_map(|taken| taken.places.iter().copied());
        let mut places: Vec<usize> = took.chain([place]).collect();
        places.sort_unstable();
        places.dedup();
        Taken { at, places, rows }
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
        let here = self.values(c, &state, place, day);
        let Some(at) = bound.own.or(bound.taken.as_ref().map(|t| t.at)) else {
            return false;
        };
        if here == [None; 2] {
            return false;
        }
        let [start, stop] = self.version(c, &state, place, day);
        let version = ValidTime { start, stop };
        let old = side_of(version, side);
        if self.retracted(episode, k) {
            // As the Store does, which takes a statement that moves nothing.
            return old == Some(at);
        }
        let targets: Vec<(usize, Side)> = self
            .bounds(&state, place)
            .filter(|&(_, s, b)| instant(s, b) == instant(side, old))
            .map(|(i, s, _)| (i, s))
            .collect();
        // Stating the bound the Version has is stored too: it moves nothing,
        // and holds the bound there once the others that stated it are gone.
        let refused = old != Some(at)
            && (empty(moved(version, side, at))
                || targets.is_empty()
                || targets
                    .iter()
                    .any(|&(i, s)| state.0[i].is_some_and(|v| empty(moved(v, s, at)))));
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

    fn own(at: Option<Day>) -> Bound {
        Bound {
            own: at,
            taken: None,
        }
    }

    fn took(&self, state: &State, place: usize, at: Option<Day>) -> Bound {
        Bound {
            own: None,
            taken: at.map(|at| self.take(state, place, at)),
        }
    }

    fn write(&mut self, c: &Case, t: usize, ord: usize, w: &Write, to: Bound) {
        if w.values.is_empty() {
            return;
        }
        let holds = (w.node >= c.node_scopes.len()).then_some(HOLDS);
        let values = w.values.iter().copied().chain(holds).collect();
        let from = Self::own(w.valid.start);
        self.claim((t, ord), (w.node, w.episode), values, [from, to], None);
    }

    fn step(&mut self, c: &Case, t: usize, op: &Op) -> bool {
        let state = self.state(c, &Erased::default(), t);
        let nodes = c.node_scopes.len();
        // The properties a place holds, and `holds` for an Edge.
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
        let tx = match op {
            Op::Tx(tx) => tx,
            Op::WriteUntil { write, other, day } => {
                if self.retracted(write.episode, t) {
                    return false;
                }
                let [start, _] = self.version(c, &state, *other, *day);
                let mut to = self.took(&state, *other, start);
                to.own = write.valid.stop;
                self.write(c, t, 0, write, to);
                return true;
            }
            Op::EndAtStart {
                node,
                episode,
                day,
                other,
                other_day,
            } => {
                let [start, _] = self.version(c, &state, *other, *other_day);
                let at = self.took(&state, *other, start);
                return self.state_bound(c, (t, t), (*node, *episode, *day), Side::To, at);
            }
        };
        match *tx {
            Tx::Writes(ref ws) => {
                if ws.iter().any(|w| self.retracted(w.episode, t)) {
                    return false;
                }
                for (ord, w) in ws.iter().enumerate() {
                    self.write(c, t, ord, w, Self::own(w.valid.stop));
                }
                true
            }
            Tx::EndValidity { node, episode, at } => {
                let here = self.values(c, &state, node, at);
                if self.retracted(episode, t)
                    || here == [None; 2]
                    || self.values(c, &state, node, at - 1) != here
                {
                    return false;
                }
                let [_, end] = self.version(c, &state, node, at);
                let values = if node < nodes {
                    nulls(held(here, node))
                } else {
                    vec![(Property::Holds, None)]
                };
                let bounds = [Self::own(Some(at)), self.took(&state, node, end)];
                self.claim((t, 0), (node, episode), values, bounds, None);
                true
            }
            Tx::Retract { node, episode, day } => {
                let here = self.values(c, &state, node, day);
                if self.retracted(episode, t) || here == [None; 2] {
                    return false;
                }
                let [start, end] = self.version(c, &state, node, day);
                let values = held(here, node);
                // The rows that state a value of the Version on one of its days.
                let of = self
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|&(i, row)| {
                        let overlaps = state.0[i].is_some_and(|v| {
                            instant(Side::From, v.start) < instant(Side::To, end)
                                && instant(Side::From, start) < instant(Side::To, v.stop)
                        });
                        row.place == node
                            && overlaps
                            && matches!(&row.body, Body::Claim { values: theirs, .. }
                                if theirs.iter().any(|v| values.contains(v)))
                    })
                    .map(|(i, _)| i)
                    .collect();
                let bounds = [start, end].map(|at| self.took(&state, node, at));
                self.claim((t, 0), (node, episode), nulls(values), bounds, Some(of));
                true
            }
            Tx::RetractEpisode(e) => {
                self.retractions.push((e, t));
                true
            }
            Tx::SetRule(rule) => {
                let free = self.rows.is_empty() || self.rule == rule;
                if free {
                    self.rule = rule;
                }
                free
            }
            Tx::StateBound {
                node,
                episode,
                day,
                side,
                at,
            } => {
                let at = Self::own(Some(at));
                self.state_bound(c, (t, t), (node, episode, day), side, at)
            }
            Tx::Restate {
                node,
                episode,
                day,
                from,
                to,
            } => {
                let here = self.values(c, &state, node, day);
                if self.retracted(episode, t) || here == [None; 2] {
                    return false;
                }
                let before = self.rows.len();
                let [start, end] = self.version(c, &state, node, day);
                let bounds = [(start, from), (end, to)].map(|(held, stated)| {
                    if held == stated {
                        Self::own(held)
                    } else {
                        self.took(&state, node, held)
                    }
                });
                self.claim((t, 0), (node, episode), held(here, node), bounds, None);
                for (side, stated) in [(Side::From, from), (Side::To, to)] {
                    let Some(at) = stated else { continue };
                    let state = self.state(c, &Erased::default(), t + 1);
                    if self.values(c, &state, node, day) == [None; 2] {
                        break;
                    }
                    let [start, stop] = self.version(c, &state, node, day);
                    let version = ValidTime { start, stop };
                    if side_of(version, side) == Some(at) || empty(moved(version, side, at)) {
                        continue;
                    }
                    let at = Self::own(Some(at));
                    if !self.state_bound(c, (t + 1, t), (node, episode, day), side, at) {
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

    /// Whether place `place` holds at `d` after everything, for an Edge with
    /// no value to read.
    pub fn holds(&self, c: &Case, er: &Erased, place: usize, d: Day) -> bool {
        let state = self.state(c, er, usize::MAX);
        self.value(c, &state, place, Property::Holds, d).is_some()
    }
}

/// Whether each transaction is accepted, and the log they leave. The case
/// gives the Episodes, Nodes and Edges, and its own sequence is not read.
pub fn log(c: &Case, taking: Taking, ops: &[Op]) -> (Vec<bool>, Log) {
    let mut log = Log {
        taking,
        rule: c.rule,
        rows: vec![],
        retractions: vec![],
    };
    for (p, &i) in c.edge_places.iter().enumerate() {
        let place = c.node_scopes.len() + p;
        let by = writer(c, c.edges[i].scope);
        let open = || Bound::default();
        log.claim((0, 0), (place, by), vec![HOLDS], [open(), open()], None);
    }
    let accepted = ops
        .iter()
        .enumerate()
        .map(|(t, op)| log.step(c, t, op))
        .collect();
    (accepted, log)
}

/// [`super::run`], by one pass.
pub fn run(c: &Case, taking: Taking, erasures: &[Erasure], last_day: u32) -> Outcome {
    let ops: Vec<Op> = c.sequence.iter().cloned().map(Op::Tx).collect();
    let (accepted, log) = log(c, taking, &ops);
    let mut er = Erased::default();
    let read = |er: &Erased| log.read(c, er, ops.len(), Day::from(last_day));
    let mut steps = vec![read(&er)];
    for &erasure in erasures {
        er = er.erase(erasure);
        steps.push(read(&er));
    }
    Outcome { accepted, steps }
}
