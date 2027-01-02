//! The reference model of the merge and Erasure rules (ADR-0007), and the
//! oracle the database is compared against (ADR-0031).
//!
//! It is a point-wise specification of the merge: for each property, Node,
//! known-at and valid-at instant, the winner is chosen from the Contributions
//! in effect. It does not model the SQL's segments, window functions or
//! replay.
//!
//! Time is whole days. Recorded time is the index of a transaction in the
//! sequence, and every transaction has committed. A read "after `k`
//! transactions" sees the first `k`.
//!
//! A Kind ranks unless it is set to latest-wins (ADR-0034), and its merge rule
//! can change partway through the sequence. The model has one Kind for all its
//! Nodes, so it does not state how a child Kind takes a setting. Each
//! Contribution and each bound statement records the rule in force when its
//! transaction stored it, and the merge reads only those recorded rules
//! (ADR-0055).
//!
//! A repeat of a Version borrows the bounds it needs from the Episodes that
//! stated them (ADR-0058). It stores only the bounds its own Episode stated.
//! An End of validity does the same for the end of the Version it ends, and a
//! Retraction for both bounds of the Version it retracts. A Retraction counts
//! for nothing once every Episode that cited that Version is erased or
//! retracted. A borrowed bound is a bound statement owned by each Episode that
//! supplied the instant, so it goes when every one of them does. An Episode
//! that states a borrowed instant later becomes one of those suppliers.
//!
//! The model's places are Nodes and, where a case asks for them, Edges: a
//! place is anything whose Versions the merge computes, and the merge is the
//! same for both. A repeat borrows only for an Edge: an End of validity and a
//! Retraction borrow for a Node too.
//!
//! The database is compared with [`run`], its As-of reads, and with [`runs`],
//! the Versions its merge computes. The rest is public for the property tests
//! of the model, `tests/properties.rs`.
//!
//! [`statement`] is not part of it. That module holds the data of the new
//! Store core, which the merge function and a second model share (ADR-0066).
//! That second model is `statement_model`, and it uses nothing of this one.

pub mod statement;
#[cfg(feature = "model")]
pub mod statement_model;

use std::collections::BTreeSet;
use std::ops::Range;

/// A day of the Valid-time axis.
pub type Day = i64;

/// A half-open Valid time `[start, stop)` (ADR-0008). An unknown start
/// (`None`) reads as open, and `None` as the stop is the open end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidTime {
    pub start: Option<Day>,
    pub stop: Option<Day>,
}

impl ValidTime {
    pub fn covers(&self, d: Day) -> bool {
        self.start.is_none_or(|from| from <= d) && self.stop.is_none_or(|to| d < to)
    }
}

/// A merge rule (ADR-0007, ADR-0055). Ranked merge orders by Authority
/// first; latest-wins does not. A Kind nobody set ranks (ADR-0034).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rule {
    LatestWins,
    #[default]
    Ranked,
}

/// A bound of a Valid time: its start or its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    From,
    To,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Property {
    Name,
    Aliases,
    /// The built-in property that says an Edge holds (ADR-0007): an Edge has
    /// no Version on a day where no Contribution of it wins with a value. An
    /// Edge place starts with the one that creates it ([`elaborate`]), each
    /// write and repeat of it states another, and an End of validity or a
    /// Retraction of it states a null. A Node has none. No read returns it.
    Holds,
}

impl Property {
    /// The properties a read returns.
    pub const ALL: [Property; 2] = [Property::Name, Property::Aliases];
}

/// What a statement that an Edge holds states.
const HOLDS: (Property, Value) = (Property::Holds, Some("true"));

/// A stated value, or `None` for a JSON null, which ends the property over its
/// Valid time. Values are opaque tokens.
pub type Value = Option<&'static str>;

#[derive(Clone, Copy, Debug, Default)]
pub struct Episode {
    pub scope: usize,
    pub reference: i64,
    pub authority: i64,
}

/// One write of a batch: a Node, the Episode it cites, a Valid time and the
/// properties it states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Write {
    pub node: usize,
    pub episode: usize,
    pub valid: ValidTime,
    pub values: Vec<(Property, Value)>,
}

/// One transaction of the sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tx {
    /// A batch of writes to Nodes, in one transaction.
    Writes(Vec<Write>),
    /// A Retraction of the Version of a place that holds at `day`, citing an
    /// Episode (ADR-0007).
    Retract {
        node: usize,
        episode: usize,
        day: Day,
    },
    /// An End of validity of a Node at a day, citing an Episode.
    EndValidity {
        node: usize,
        episode: usize,
        at: Day,
    },
    /// Retract Episode.
    RetractEpisode(usize),
    /// The Kind of every Node takes this rule from here on.
    SetRule(Rule),
    /// A statement of one bound of the current Version of a Node that holds
    /// at `day`, citing an Episode: its start or its end is `at`.
    StateBound {
        node: usize,
        episode: usize,
        day: Day,
        side: Side,
        at: Day,
    },
    /// A repeat of the Version of a place that holds at `day`, citing an
    /// Episode, that states `from` and `to` as its Valid time (ADR-0058). It
    /// states the Version's values. A bound the Version has, and the Episode
    /// states as it is, is the Episode's own. Any other bound of the Version
    /// is borrowed, and a bound the Episode states that differs, and that the
    /// Version can take, is then stated over the Version as `StateBound` does.
    /// A bound the Version leaves unknown is left unknown and borrows nothing.
    /// The Store refuses the whole transaction where one of the statements is
    /// refused.
    Restate {
        node: usize,
        episode: usize,
        day: Day,
        from: Option<Day>,
        to: Option<Day>,
    },
}

/// An Edge: its Scope and its endpoints. The first Episode of its Scope wrote
/// it.
#[derive(Clone, Copy, Debug)]
pub struct EdgeAt {
    pub scope: usize,
    pub source: usize,
    pub target: usize,
}

/// The Episodes, Nodes and Edges by index, and the transactions in order.
#[derive(Clone, Debug)]
pub struct Case {
    /// The rule of the Nodes' Kind before the first transaction.
    pub rule: Rule,
    pub episodes: Vec<Episode>,
    /// The Scope of each Node.
    pub node_scopes: Vec<usize>,
    pub edges: Vec<EdgeAt>,
    /// The Edges, by index, whose Versions the case writes. Place
    /// `node_scopes.len() + i` is Edge `edge_places[i]`: its Contributions
    /// go with it when it is erased, and with its Scope and its endpoints.
    pub edge_places: Vec<usize>,
    pub sequence: Vec<Tx>,
}

impl Case {
    /// The number of places: the Nodes, then the Edges of `edge_places`.
    pub fn places(&self) -> usize {
        self.node_scopes.len() + self.edge_places.len()
    }

    /// Episode `e`, or one of Scope 0 at time 0 where there is none.
    pub fn ep(&self, e: usize) -> Episode {
        self.episodes.get(e).copied().unwrap_or_default()
    }

    /// The case as if Episode `e` never existed.
    pub fn without_episode(&self, e: usize) -> Case {
        Case {
            sequence: self.sequence.iter().map(|tx| tx.without(e)).collect(),
            ..self.clone()
        }
    }
}

/// A Contribution as stored: a value or a null of one Episode for one property
/// of a Node over a Valid time, as stated. `tx` is its Recorded time, `ord` its
/// write order within the transaction, and `rule` the rule in force when it
/// was stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contribution {
    pub node: usize,
    pub episode: usize,
    pub property: Property,
    pub value: Value,
    pub valid: ValidTime,
    pub tx: usize,
    pub ord: usize,
    pub rule: Rule,
}

/// A bound statement as stored: one Episode says that one bound of the
/// Contribution `contribution` (its index in [`Stored::contributions`]) is
/// `at`. The statements one call of a transaction stores form one group and
/// record one rule. `ord` is the order of the statement within its call.
/// A borrowed bound is not a statement about the Contribution: the Episode
/// stated the instant for the same place, or for the one it was borrowed from,
/// and supplies it to a Contribution whose write did not state it (ADR-0058).
/// It ranks below every other statement and is never held. Each is a group of its
/// own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundStatement {
    pub contribution: usize,
    pub episode: usize,
    pub side: Side,
    pub at: Day,
    pub tx: usize,
    /// The call within the transaction that stored it.
    pub call: usize,
    pub ord: usize,
    pub rule: Rule,
    pub borrowed: bool,
}

/// What the sequence stored.
#[derive(Clone, Debug, Default)]
pub struct Stored {
    pub contributions: Vec<Contribution>,
    pub bounds: Vec<BoundStatement>,
    /// Each Episode Retraction, as (Episode, Recorded time).
    pub retractions: Vec<(usize, usize)>,
    /// Each Retraction of a Version, as the transaction that stored it and the
    /// Episodes that cited the Version then. Every Contribution of that
    /// transaction is the Retraction's.
    pub retracted_versions: Vec<(usize, BTreeSet<usize>)>,
    /// The Kind's rule after the transactions stored so far.
    pub rule: Rule,
}

impl Stored {
    /// Whether Episode `e` is retracted for a read after `k` transactions.
    pub fn retracted_by(&self, e: usize, k: usize) -> bool {
        self.retractions.iter().any(|&(x, t)| x == e && t < k)
    }
}

/// Whether the Retraction that transaction `tx` stored has nothing left to
/// retract in a read after `k` transactions: every Episode that cited the
/// Version it retracts is erased, or retracted by then. It then counts for
/// nothing (ADR-0058). False for a transaction that stored no Retraction.
pub fn nothing_left(c: &Case, s: &Stored, er: &Erased, k: usize, tx: usize) -> bool {
    s.retracted_versions.iter().any(|(t, cited)| {
        *t == tx
            && cited
                .iter()
                .all(|&e| er.episode_gone(c, e) || s.retracted_by(e, k))
    })
}

/// One Erasure, of the Episode, Node, Edge or Scope of that index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Erasure {
    Episode(usize),
    Node(usize),
    Edge(usize),
    Scope(usize),
}

/// What the Erasures so far erased. Erasure deletes rows: an erased Episode's
/// Contributions, statements and Episode Retraction are gone, and what remains
/// is merged again (ADR-0007).
#[derive(Clone, Debug, Default)]
pub struct Erased {
    pub episodes: Vec<usize>,
    pub nodes: Vec<usize>,
    pub edges: Vec<usize>,
    pub scopes: Vec<usize>,
}

impl Erased {
    /// What is erased after one more Erasure.
    pub fn erase(mut self, erasure: Erasure) -> Erased {
        match erasure {
            Erasure::Episode(e) => self.episodes.push(e),
            Erasure::Node(n) => self.nodes.push(n),
            Erasure::Edge(i) => self.edges.push(i),
            Erasure::Scope(x) => self.scopes.push(x),
        }
        self
    }

    /// What is erased once Episode `e` is erased too.
    pub fn erase_episode(&self, e: usize) -> Erased {
        self.clone().erase(Erasure::Episode(e))
    }

    pub fn episode_gone(&self, c: &Case, e: usize) -> bool {
        self.episodes.contains(&e) || self.scopes.contains(&c.ep(e).scope)
    }

    pub fn node_gone(&self, c: &Case, n: usize) -> bool {
        let scope = c.node_scopes.get(n).copied().unwrap_or(0);
        self.nodes.contains(&n) || self.scopes.contains(&scope)
    }
}

/// Whether a Contribution counts in a read after `k` transactions: it was
/// recorded by then, and it stands ([`stands`]). Where it counts is its Valid
/// time as its bound statements leave it ([`valid`]).
pub fn counts(c: &Case, s: &Stored, er: &Erased, k: usize, x: &Contribution) -> bool {
    x.tx < k && stands(c, s, er, k, x)
}

/// Whether a Contribution's Episode remains and is not retracted after `k`
/// transactions, and it is no Contribution of a Retraction with nothing left
/// to retract ([`nothing_left`]).
pub fn stands(c: &Case, s: &Stored, er: &Erased, k: usize, x: &Contribution) -> bool {
    !er.episode_gone(c, x.episode)
        && !s.retracted_by(x.episode, k)
        && !nothing_left(c, s, er, k, x.tx)
}

/// A group of bound statements: the transaction that stored it and the call
/// within that transaction. A borrowed bound is in no group (ADR-0058).
pub type Group = (usize, usize);

fn group_of(b: &BoundStatement) -> Group {
    (b.tx, b.call)
}

/// Whether a group of bound statements is held for Authority in a read after
/// `k` transactions (ADR-0008, #182): it records ranked merge, and a
/// Contribution it names that stands ([`stands`]) outranks the group's Episode.
fn group_lacks_authority(c: &Case, s: &Stored, er: &Erased, k: usize, group: Group) -> bool {
    let of_group = |b: &&BoundStatement| group_of(b) == group && !b.borrowed;
    s.bounds.iter().filter(of_group).any(|b| {
        let x = &s.contributions[b.contribution];
        b.rule == Rule::Ranked
            && stands(c, s, er, k, x)
            && c.ep(x.episode).authority > c.ep(b.episode).authority
    })
}

/// Whether a bound statement's Episode states it in a read after `k`
/// transactions: it was recorded by then, and its Episode remains and is not
/// retracted by then.
fn stated(c: &Case, s: &Stored, er: &Erased, k: usize, b: &BoundStatement) -> bool {
    b.tx < k && !er.episode_gone(c, b.episode) && !s.retracted_by(b.episode, k)
}

/// The bound statements that rank for their bounds in a read after `k`
/// transactions: stated by then, naming a Contribution that counts, and not
/// held for Authority. Under the ranked merge it records, a statement is held
/// for Authority when its Episode's Authority is below that of the
/// Contribution's Episode, or its group is. A statement held for Authority
/// chooses no rule (ADR-0055), and one held for what would become of its
/// bounds ([`groups_held_for_a_bound`]) still does. A borrowed bound does not
/// rank with them: it is never held and every one of them is taken before it
/// (ADR-0058).
fn ranking_statements(c: &Case, s: &Stored, er: &Erased, k: usize) -> Vec<BoundStatement> {
    s.bounds
        .iter()
        .filter(|b| {
            let x = &s.contributions[b.contribution];
            !b.borrowed
                && stated(c, s, er, k, b)
                && counts(c, s, er, k, x)
                && !(b.rule == Rule::Ranked
                    && (c.ep(b.episode).authority < c.ep(x.episode).authority
                        || group_lacks_authority(c, s, er, k, group_of(b))))
        })
        .copied()
        .collect()
}

/// The borrowed bound Contribution `i` has on one side, if any: it applies
/// where no statement is taken. Its Episodes all supply one instant, so any is
/// as good as another (ADR-0058).
fn borrowed_bound(
    c: &Case,
    s: &Stored,
    er: &Erased,
    k: usize,
    i: usize,
    side: Side,
) -> Option<BoundStatement> {
    s.bounds
        .iter()
        .find(|b| b.borrowed && b.contribution == i && b.side == side && stated(c, s, er, k, b))
        .copied()
}

/// The groups of bound statements that a read after `k` transactions holds
/// whole for what would become of their bounds (ADR-0008, #576, #577): a
/// ranked group of which a row is not the statement taken for the bound it
/// names, and a group of either rule that would leave a Contribution with no
/// Valid time.
pub fn groups_held_for_a_bound(c: &Case, s: &Stored, er: &Erased, k: usize) -> Vec<Group> {
    resolve(c, s, er, k, &ranking_statements(c, s, er, k)).0
}

/// Those of [`groups_held_for_a_bound`] held so that no Contribution is left
/// with no Valid time (#577).
pub fn groups_held_for_an_empty_valid_time(
    c: &Case,
    s: &Stored,
    er: &Erased,
    k: usize,
) -> Vec<Group> {
    resolve(c, s, er, k, &ranking_statements(c, s, er, k)).1
}

/// A group to hold so that a Contribution is not left with no Valid time.
enum Skip {
    /// The lower of the two statements taken for its bounds.
    Lower(Group),
    /// The one statement taken, which lies at or past the other bound the
    /// Contribution has without a statement.
    Alone(Group),
}

/// Of the statements that rank, `rows`: the groups held for what would become
/// of their bounds, and those of them held for an empty Valid time.
///
/// Lost bounds are resolved first ([`lost_bounds`]). While a Contribution is
/// then left with no Valid time, one more group is held and the lost bounds
/// are resolved again without the groups held so far. A group held because it
/// stands alone stays held, and those skipped as the lower of two are judged
/// again, since they may have lost only to it.
fn resolve(
    c: &Case,
    s: &Stored,
    er: &Erased,
    k: usize,
    rows: &[BoundStatement],
) -> (Vec<Group>, Vec<Group>) {
    let mut outranked: Vec<Group> = vec![];
    let mut alone: Vec<Group> = vec![];
    loop {
        let empty = [alone.as_slice(), outranked.as_slice()].concat();
        let held = lost_bounds(c, rows, &empty);
        match next_to_skip(c, s, er, k, rows, &held, &alone) {
            None => return (held, empty),
            Some(Skip::Lower(group)) => outranked.push(group),
            Some(Skip::Alone(group)) => {
                alone.push(group);
                outranked.clear();
            }
        }
    }
}

/// The groups held once lost bounds are resolved, the `skipped` ones among
/// them.
///
/// Groups are resolved from the top of the merge order down: a ranked group
/// counts only if each of its rows is taken once the groups above it that
/// count are in place. That is the same as holding the highest group that has
/// a row not taken, and again, until no group does, so a group that loses a
/// bound to a higher group does not hold the lower group that shares another
/// bound with it. A group recorded under latest-wins is never held for a lost
/// bound.
fn lost_bounds(c: &Case, rows: &[BoundStatement], skipped: &[Group]) -> Vec<Group> {
    let mut held = skipped.to_vec();
    loop {
        let highest = rows
            .iter()
            .filter(|b| b.rule == Rule::Ranked && !held.contains(&group_of(b)))
            .filter(|b| taken_among(c, rows, &held, b.contribution, b.side) != Some(**b))
            .max_by_key(|b| statement_key(c, Rule::Ranked, b));
        match highest {
            Some(b) => held.push(group_of(b)),
            None => return held,
        }
    }
}

/// The place of a statement's group in the merge order across two bounds: the
/// greater is the higher. Ranked merge orders a group where it orders one of
/// the bounds the group names, by Authority, Reference time and Recorded time.
/// Otherwise latest-wins orders it, by Recorded time alone, below every group
/// ranked merge orders at Authority 0.
fn place(
    c: &Case,
    rows: &[BoundStatement],
    b: &BoundStatement,
) -> (i64, Option<i64>, Group, usize) {
    let ranked = rows.iter().filter(|g| group_of(g) == group_of(b)).any(|g| {
        rows.iter()
            .filter(|x| x.contribution == g.contribution && x.side == g.side)
            .max_by_key(|x| (x.tx, x.call, x.ord))
            .is_some_and(|x| x.rule == Rule::Ranked)
    });
    let ep = c.ep(b.episode);
    let (authority, reference) = if ranked {
        (ep.authority, Some(ep.reference))
    } else {
        (0, None)
    };
    (authority, reference, group_of(b), b.ord)
}

/// The next group to hold, once the groups `held` are left out: of the
/// Contributions whose taken statements leave no Valid time, the highest of
/// the lower statements of two. Else, of the statements that stand alone, the
/// highest that none could save, and else the lowest. A statement could save
/// one if it ranks for the other bound, would leave a Valid time there, and is
/// in no group of `held_alone`, those held for standing alone.
fn next_to_skip(
    c: &Case,
    s: &Stored,
    er: &Erased,
    k: usize,
    rows: &[BoundStatement],
    held: &[Group],
    held_alone: &[Group],
) -> Option<Skip> {
    let mut lower: Vec<BoundStatement> = vec![];
    let mut alone: Vec<BoundStatement> = vec![];
    for i in rows.iter().map(|b| b.contribution) {
        let own = s.contributions[i].valid;
        let from = taken_among(c, rows, held, i, Side::From);
        let to = taken_among(c, rows, held, i, Side::To);
        let at = |taken: Option<BoundStatement>, side, own| {
            taken
                .or_else(|| borrowed_bound(c, s, er, k, i, side))
                .map(|b| b.at)
                .or(own)
        };
        let start = at(from, Side::From, own.start);
        let stop = at(to, Side::To, own.stop);
        if !matches!((start, stop), (Some(start), Some(stop)) if start >= stop) {
            continue;
        }
        match (from, to) {
            (Some(a), Some(b)) => lower.push(std::cmp::min_by_key(a, b, |x| place(c, rows, x))),
            (a, b) => alone.extend(a.or(b)),
        }
    }
    let highest = |xs: Vec<BoundStatement>| {
        xs.into_iter()
            .max_by_key(|b| place(c, rows, b))
            .map(|b| group_of(&b))
    };
    let savable = |x: &BoundStatement| {
        rows.iter()
            .filter(|y| y.contribution == x.contribution && y.side != x.side)
            .filter(|y| !held_alone.contains(&group_of(y)))
            .any(|y| match x.side {
                Side::From => x.at < y.at,
                Side::To => y.at < x.at,
            })
    };
    let (savable, lost): (Vec<_>, Vec<_>) = alone.into_iter().partition(savable);
    let lowest = |xs: Vec<BoundStatement>| {
        xs.into_iter()
            .min_by_key(|b| place(c, rows, b))
            .map(|b| group_of(&b))
    };
    highest(lower)
        .map(Skip::Lower)
        .or_else(|| highest(lost).or_else(|| lowest(savable)).map(Skip::Alone))
}

/// Whether the group of bound statements that call `call` of transaction `tx`
/// stored is held whole in a read after `k` transactions (ADR-0008, #182,
/// #576, #577): for Authority, or for what would become of its bounds
/// ([`groups_held_for_a_bound`]). A borrowed bound is in no group (ADR-0058).
pub fn group_held(c: &Case, s: &Stored, er: &Erased, k: usize, tx: usize, call: usize) -> bool {
    group_lacks_authority(c, s, er, k, (tx, call))
        || groups_held_for_a_bound(c, s, er, k).contains(&(tx, call))
}

/// Whether a bound statement counts for its Contribution in a read after `k`
/// transactions: it is stated by then, the Contribution counts, and it is not
/// held, for Authority or for what would become of its bounds. A borrowed
/// bound is never held, whatever the Authority of the Episode that supplied it
/// (ADR-0058).
pub fn statement_counts(c: &Case, s: &Stored, er: &Erased, k: usize, b: &BoundStatement) -> bool {
    if b.borrowed {
        return stated(c, s, er, k, b);
    }
    let rows = ranking_statements(c, s, er, k);
    rows.contains(b) && !resolve(c, s, er, k, &rows).0.contains(&group_of(b))
}

/// A merge key. Tuples order lexicographically.
pub type Key = (i64, i64, usize, usize);

/// The merge order under `rule`: under ranked merge Authority first, then
/// Reference time, then Recorded time, then write order. The greatest wins.
pub fn key(c: &Case, rule: Rule, x: &Contribution) -> Key {
    let ep = c.ep(x.episode);
    let authority = if rule == Rule::Ranked {
        ep.authority
    } else {
        0
    };
    (authority, ep.reference, x.tx, x.ord)
}

/// The order of the bound statements about one bound of a Contribution under
/// `rule`: under ranked merge Authority first, then Reference time, then
/// Recorded time, then the call and the order within it; under latest-wins the
/// latest recorded. The greatest is taken.
fn statement_key(c: &Case, rule: Rule, b: &BoundStatement) -> (i64, i64, usize, usize, usize) {
    let ep = c.ep(b.episode);
    match rule {
        Rule::Ranked => (ep.authority, ep.reference, b.tx, b.call, b.ord),
        Rule::LatestWins => (0, 0, b.tx, b.call, b.ord),
    }
}

/// The statement taken for one bound of Contribution `i` among `rows`, the
/// statements that rank, leaving out the groups `held`. The rule of the latest
/// recorded of all of `rows` orders them, so a held group still chooses it,
/// and the resolution cannot flip it (ADR-0055).
fn taken_among(
    c: &Case,
    rows: &[BoundStatement],
    held: &[Group],
    i: usize,
    side: Side,
) -> Option<BoundStatement> {
    let here = || {
        rows.iter()
            .filter(|b| b.contribution == i && b.side == side)
    };
    let rule = here().max_by_key(|b| (b.tx, b.call, b.ord))?.rule;
    here()
        .filter(|b| !held.contains(&group_of(b)))
        .max_by_key(|b| statement_key(c, rule, b))
        .copied()
}

/// The bound statement taken for one bound of Contribution `i`, if any: of
/// those that rank, the rule of the latest recorded orders them, and the
/// groups held for what would become of their bounds take no part. A borrowed
/// bound is taken only where no other statement counts ([`borrowed_bound`]).
pub fn taken(
    c: &Case,
    s: &Stored,
    er: &Erased,
    k: usize,
    i: usize,
    side: Side,
) -> Option<BoundStatement> {
    let rows = ranking_statements(c, s, er, k);
    taken_among(c, &rows, &resolve(c, s, er, k, &rows).0, i, side)
        .or_else(|| borrowed_bound(c, s, er, k, i, side))
}

/// The Valid time of Contribution `i` in a read after `k` transactions: each
/// bound is the one the statement taken for it gives, else its own.
pub fn valid(c: &Case, s: &Stored, er: &Erased, k: usize, i: usize) -> ValidTime {
    let own = s.contributions[i].valid;
    ValidTime {
        start: taken(c, s, er, k, i, Side::From)
            .map(|b| b.at)
            .or(own.start),
        stop: taken(c, s, er, k, i, Side::To).map(|b| b.at).or(own.stop),
    }
}

/// The rule that chooses between Contributions in effect at one place: that
/// of the latest recorded of them (ADR-0055).
pub fn rule_of(xs: &[Contribution]) -> Rule {
    xs.iter()
        .max_by_key(|x| (x.tx, x.ord))
        .map_or(Rule::default(), |x| x.rule)
}

/// The greatest Contribution by merge key under `rule`, the first of equals.
/// `Iterator::max_by_key` takes the last, so this folds.
fn max_by_key(c: &Case, rule: Rule, xs: Vec<Contribution>) -> Option<Contribution> {
    xs.into_iter().reduce(|best, x| {
        if key(c, rule, &best) < key(c, rule, &x) {
            x
        } else {
            best
        }
    })
}

/// The Contributions in effect for one property of a Node at a day.
pub fn candidates(
    c: &Case,
    s: &Stored,
    er: &Erased,
    k: usize,
    node: usize,
    p: Property,
    d: Day,
) -> Vec<Contribution> {
    s.contributions
        .iter()
        .enumerate()
        .filter(|&(i, x)| {
            x.node == node
                && x.property == p
                && counts(c, s, er, k, x)
                && valid(c, s, er, k, i).covers(d)
        })
        .map(|(_, x)| *x)
        .collect()
}

/// The winning Contribution of a property, if any, under the rule of the
/// latest recorded Contribution in effect there.
pub fn winner(
    c: &Case,
    s: &Stored,
    er: &Erased,
    k: usize,
    node: usize,
    p: Property,
    d: Day,
) -> Option<Contribution> {
    let xs = candidates(c, s, er, k, node, p, d);
    max_by_key(c, rule_of(&xs), xs)
}

/// The value of a property at a day: the winner's, where a null is none.
pub fn value_at(
    c: &Case,
    s: &Stored,
    er: &Erased,
    k: usize,
    node: usize,
    p: Property,
    d: Day,
) -> Value {
    winner(c, s, er, k, node, p, d).and_then(|w| w.value)
}

/// Whether a place can hold values at a day: a Node always can, and an Edge
/// where it holds.
fn holds(c: &Case, s: &Stored, er: &Erased, k: usize, node: usize, d: Day) -> bool {
    node < c.node_scopes.len() || value_at(c, s, er, k, node, Property::Holds, d).is_some()
}

/// An As-of read of a Node: the values of the Version at the day, empty where
/// there is none.
pub type Read = Vec<(Property, &'static str)>;

pub fn read_at(c: &Case, s: &Stored, er: &Erased, k: usize, node: usize, d: Day) -> Read {
    if place_gone(c, s, er, node) || !holds(c, s, er, k, node, d) {
        return vec![];
    }
    Property::ALL
        .iter()
        .filter_map(|&p| value_at(c, s, er, k, node, p, d).map(|v| (p, v)))
        .collect()
}

/// A Version of a Node the merge should hold: the days `[start, stop)`, the
/// values it holds over them, and the Episodes it cites, each with the
/// property.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub start: Day,
    pub stop: Day,
    pub values: Read,
    pub citations: BTreeSet<(Property, usize)>,
}

/// The Versions of Node `node` over the days of `window`, in a read after `k`
/// transactions, in order of their days. Days in a row on which the Node holds
/// equal values share one Version, whichever Contributions give them, and a
/// day on which it holds none is in no Version. A Version cites, for each
/// value it holds, every Episode with a Contribution in effect on one of its
/// days that states that value.
pub fn runs(
    c: &Case,
    s: &Stored,
    er: &Erased,
    k: usize,
    node: usize,
    window: Range<Day>,
) -> Vec<Run> {
    let mut runs: Vec<Run> = vec![];
    for d in window {
        let values = read_at(c, s, er, k, node, d);
        if values.is_empty() {
            continue;
        }
        let citations = values.iter().flat_map(|&(p, v)| {
            candidates(c, s, er, k, node, p, d)
                .into_iter()
                .filter(move |x| x.value == Some(v))
                .map(move |x| (p, x.episode))
        });
        match runs.last_mut() {
            Some(run) if run.stop == d && run.values == values => {
                run.citations.extend(citations);
                run.stop = d + 1;
            }
            _ => runs.push(Run {
                start: d,
                stop: d + 1,
                citations: citations.collect(),
                values,
            }),
        }
    }
    runs
}

/// The Episode that wrote the Edges of Scope `scope`: its first.
fn writer(c: &Case, scope: usize) -> usize {
    c.episodes
        .iter()
        .position(|e| e.scope == scope)
        .unwrap_or(0)
}

/// Whether Edge `i` remains: not erased, nor its Scope or an endpoint, and a
/// row still names it. The Episode that wrote it keeps it, and so does any
/// Episode with a Contribution to it that remains: the Store deletes an Edge
/// only once nothing names it. An Erasure deletes a Retraction once every
/// Episode that cited its Version is erased, so it names nothing then.
pub fn edge_remains(c: &Case, s: &Stored, er: &Erased, i: usize) -> bool {
    let Some(edge) = c.edges.get(i) else {
        return false;
    };
    let writer = writer(c, edge.scope);
    let place = c
        .edge_places
        .iter()
        .position(|&k| k == i)
        .map(|p| c.node_scopes.len() + p);
    let named = !er.episode_gone(c, writer)
        || s.contributions.iter().any(|x| {
            Some(x.node) == place
                && !er.episode_gone(c, x.episode)
                && !nothing_left(c, s, er, 0, x.tx)
        });
    !(er.edges.contains(&i)
        || er.scopes.contains(&edge.scope)
        || er.node_gone(c, edge.source)
        || er.node_gone(c, edge.target))
        && named
}

/// Whether place `n` is gone: a Node erased or in an erased Scope, or an Edge
/// that does not remain ([`edge_remains`]).
pub fn place_gone(c: &Case, s: &Stored, er: &Erased, n: usize) -> bool {
    match n
        .checked_sub(c.node_scopes.len())
        .and_then(|p| c.edge_places.get(p))
    {
        Some(&edge) => !edge_remains(c, s, er, edge),
        None => er.node_gone(c, n),
    }
}

/// The values of a Node at a day after the first `t` transactions, nothing
/// erased, in the order of [`Property::ALL`]. An Edge that does not hold there
/// has none.
fn values_at(c: &Case, s: &Stored, t: usize, node: usize, d: Day) -> [Value; 2] {
    let none = Erased::default();
    if !holds(c, s, &none, t, node, d) {
        return [None; 2];
    }
    Property::ALL.map(|p| value_at(c, s, &none, t, node, p, d))
}

/// The bounds of the Contributions of Node `node` that count after `t`
/// transactions, as their bound statements leave them. Values change only at
/// one of them, and every bound is a whole day.
fn bounds_of(c: &Case, s: &Stored, t: usize, node: usize) -> Vec<Day> {
    let none = Erased::default();
    s.contributions
        .iter()
        .enumerate()
        .filter(|&(_, x)| x.node == node && counts(c, s, &none, t, x))
        .flat_map(|(i, _)| {
            let v = valid(c, s, &none, t, i);
            [v.start, v.stop]
        })
        .flatten()
        .collect()
}

/// The end of the Version of Node `node` that holds at `d` after `t`
/// transactions: the first bound after `d` where the values change, or the
/// open end.
fn version_end(c: &Case, s: &Stored, t: usize, node: usize, d: Day) -> Option<Day> {
    let here = values_at(c, s, t, node, d);
    bounds_of(c, s, t, node)
        .into_iter()
        .filter(|&b| d < b && values_at(c, s, t, node, b) != here)
        .min()
}

/// The start of the Version of Node `node` that holds at `d` after `t`
/// transactions: the last bound at or before `d` where the values change, or
/// the unknown start.
fn version_start(c: &Case, s: &Stored, t: usize, node: usize, d: Day) -> Option<Day> {
    let here = values_at(c, s, t, node, d);
    bounds_of(c, s, t, node)
        .into_iter()
        .filter(|&b| b <= d && values_at(c, s, t, node, b - 1) != here)
        .max()
}

/// A bound as an instant of the Valid-time axis: `None` is the unknown start
/// on the `From` side and the open end on the `To` side.
fn instant(side: Side, bound: Option<Day>) -> (i8, Day) {
    match (side, bound) {
        (_, Some(d)) => (0, d),
        (Side::From, None) => (-1, 0),
        (Side::To, None) => (1, 0),
    }
}

/// The Contributions of a batch of writes recorded at `t` under `rule`. A
/// write of values to a place of `edges_from` on, an Edge, states `holds` too.
fn write_contributions(
    t: usize,
    rule: Rule,
    edges_from: usize,
    ws: &[Write],
) -> impl Iterator<Item = Contribution> + '_ {
    ws.iter().enumerate().flat_map(move |(ord, w)| {
        let holds = (w.node >= edges_from && !w.values.is_empty()).then_some(HOLDS);
        w.values
            .iter()
            .copied()
            .chain(holds)
            .map(move |(property, value)| Contribution {
                node: w.node,
                episode: w.episode,
                property,
                value,
                valid: w.valid,
                tx: t,
                ord,
                rule,
            })
    })
}

/// The Episodes that cite the Version of a place that holds at `day` after
/// `t` transactions, whose days are `start` to `end`: each with a Contribution
/// in effect on one of those days that states the value the place holds there,
/// `holds` among them ([`runs`]).
fn citing(
    c: &Case,
    s: &Stored,
    t: usize,
    node: usize,
    day: Day,
    (start, end): (Option<Day>, Option<Day>),
) -> BTreeSet<usize> {
    let none = Erased::default();
    // The values change only at a bound, so one day of each segment will do.
    let bounds = bounds_of(c, s, t, node);
    let before = bounds
        .iter()
        .min()
        .filter(|_| start.is_none())
        .map(|&b| b - 1);
    let days = bounds
        .iter()
        .copied()
        .filter(|&b| start.is_none_or(|x| x <= b) && end.is_none_or(|x| b < x))
        .chain(before)
        .chain([day]);
    let mut out = BTreeSet::new();
    for d in days {
        for p in [Property::Name, Property::Aliases, Property::Holds] {
            let Some(v) = value_at(c, s, &none, t, node, p, d) else {
                continue;
            };
            out.extend(
                candidates(c, s, &none, t, node, p, d)
                    .into_iter()
                    .filter(|x| x.value == Some(v))
                    .map(|x| x.episode),
            );
        }
    }
    out
}

/// Stores a statement of a bound of the Version of Node `node` that holds at
/// `day`, at transaction `t`, and returns whether the Store accepts it
/// (`gnomon.state_bound_of`). It states that bound of every Contribution of
/// the Node that counts and has it, as its bound statements leave it, on
/// either side: so the Version and its neighbour move together. Stating the
/// bound the Version has moves nothing. Either way the Episode supplies what
/// is already borrowed at the instant it states ([`supply`]). It is refused
/// where no Version holds at `day`, where the Version or one of those
/// Contributions would be left empty, where no Contribution has the bound, and
/// where the Episode is retracted (ADR-0028).
fn state_bound(c: &Case, s: &mut Stored, t: usize, tx: &Tx) -> bool {
    let Tx::StateBound {
        node,
        episode,
        day,
        side,
        at,
    } = *tx
    else {
        return false;
    };
    state_bound_in(c, s, (t, t, 0), (node, episode, day), (side, at))
}

/// One statement of a bound, as [`state_bound`] says, made by call `call` of
/// transaction `t` and reading what is stored after `k` transactions. A call of
/// a transaction that already stored rows reads them with `k = t + 1`.
fn state_bound_in(
    c: &Case,
    s: &mut Stored,
    (k, t, call): (usize, usize, usize),
    (node, episode, day): (usize, usize, Day),
    (side, at): (Side, Day),
) -> bool {
    if !values_at(c, s, k, node, day).iter().any(Option::is_some) {
        return false;
    }
    let (start, end) = (
        version_start(c, s, k, node, day),
        version_end(c, s, k, node, day),
    );
    let old = match side {
        Side::From => start,
        Side::To => end,
    };
    if old == Some(at) {
        supply(s, t, node, episode, at);
        return true;
    }
    // A Valid time is non-empty when its start is before its end.
    let empty =
        |from: Option<Day>, to: Option<Day>| matches!((from, to), (Some(f), Some(t)) if f >= t);
    let moved = |v: ValidTime, side: Side| match side {
        Side::From => empty(Some(at), v.stop),
        Side::To => empty(v.start, Some(at)),
    };
    if moved(ValidTime { start, stop: end }, side) {
        return false;
    }
    let none = Erased::default();
    let old = instant(side, old);
    let stated: Vec<(usize, Side, ValidTime)> = s
        .contributions
        .iter()
        .enumerate()
        .filter(|&(_, x)| x.node == node && counts(c, s, &none, k, x))
        .flat_map(|(i, _)| {
            let v = valid(c, s, &none, k, i);
            [(i, Side::From, v), (i, Side::To, v)]
        })
        .filter(|&(_, side, v)| {
            let bound = match side {
                Side::From => v.start,
                Side::To => v.stop,
            };
            instant(side, bound) == old
        })
        .collect();
    if stated.is_empty()
        || stated.iter().any(|&(_, side, v)| moved(v, side))
        || s.retracted_by(episode, k)
    {
        return false;
    }
    let rule = s.rule;
    s.bounds.extend(
        stated
            .into_iter()
            .enumerate()
            .map(|(ord, (contribution, side, _))| BoundStatement {
                contribution,
                episode,
                side,
                at,
                tx: t,
                call,
                ord,
                rule,
                borrowed: false,
            }),
    );
    supply(s, t, node, episode, at);
    true
}

/// The Episodes that state the instant `at` for place `node` after `t`
/// transactions: of a Contribution whose bound it is, on either side, its own
/// Episode where the Contribution states it, and the Episode of each counting
/// statement that does, a borrowed bound among them (ADR-0058).
fn suppliers(c: &Case, s: &Stored, t: usize, node: usize, at: Day) -> BTreeSet<usize> {
    let none = Erased::default();
    let mut out = BTreeSet::new();
    for (i, x) in s.contributions.iter().enumerate() {
        if x.node != node || !counts(c, s, &none, t, x) {
            continue;
        }
        let v = valid(c, s, &none, t, i);
        for (side, bound, own) in [
            (Side::From, v.start, x.valid.start),
            (Side::To, v.stop, x.valid.stop),
        ] {
            if bound != Some(at) {
                continue;
            }
            if own == Some(at) {
                out.insert(x.episode);
            }
            out.extend(
                s.bounds
                    .iter()
                    .filter(|b| {
                        b.contribution == i
                            && b.side == side
                            && b.at == at
                            && statement_counts(c, s, &none, t, b)
                    })
                    .map(|b| b.episode),
            );
        }
    }
    out
}

/// Records, for each Contribution of transaction `t` from index `first` on, a
/// borrowed bound statement of `side` at `at` for each Episode in `from`: the
/// Episodes that supplied the instant (ADR-0058). None is in a group, since a
/// ranked merge never holds a borrowed bound.
fn borrow(s: &mut Stored, t: usize, first: usize, side: Side, at: Day, from: &BTreeSet<usize>) {
    let rule = s.rule;
    for contribution in first..s.contributions.len() {
        for &episode in from {
            s.bounds.push(BoundStatement {
                contribution,
                episode,
                side,
                at,
                tx: t,
                call: 0,
                ord: 0,
                rule,
                borrowed: true,
            });
        }
    }
}

/// Makes Episode `episode`, which states the instant `at` for place `node` in
/// transaction `t`, a supplier of each bound borrowed at that instant there
/// (ADR-0058): one borrowed bound statement for each Contribution and side
/// with one from a supplier that is not retracted, which is what an Erasure of
/// the supplier would leave. A retracted Episode states nothing.
fn supply(s: &mut Stored, t: usize, node: usize, episode: usize, at: Day) {
    if s.retracted_by(episode, t) {
        return;
    }
    let borrowed: Vec<(usize, Side)> = s
        .bounds
        .iter()
        .filter(|b| {
            b.borrowed
                && b.at == at
                && !s.retracted_by(b.episode, t)
                && s.contributions[b.contribution].node == node
        })
        .map(|b| (b.contribution, b.side))
        .collect();
    let rule = s.rule;
    for (contribution, side) in borrowed {
        let supplies = s.bounds.iter().any(|b| {
            b.borrowed && b.contribution == contribution && b.side == side && b.episode == episode
        });
        if !supplies {
            s.bounds.push(BoundStatement {
                contribution,
                episode,
                side,
                at,
                tx: t,
                call: 0,
                ord: 0,
                rule,
                borrowed: true,
            });
        }
    }
}

/// Stores a repeat of the Version of a place that holds at `day` at
/// transaction `t`, and returns whether the Store accepts it (`restate` of the
/// Pipeline over `gnomon.write_edge_borrowing`). It is refused where the
/// Episode is retracted (ADR-0028) or no Version holds at `day`. Each bound of
/// the Version it leaves unknown is left unknown. One the Episode states as
/// the Version has it is the Episode's own, on its Contribution, and the others
/// are borrowed, with one borrowed bound statement for each Episode that
/// supplies the instant. Then each bound the Episode states that differs, the
/// start before the end, is stated over the Version, unless the Version cannot
/// take it. One of these statements refused refuses the whole transaction.
/// Where a start leaves no value at `day`, the repeat stops: what it stored so
/// far stays, and the end is not stated, as `restate` of the Pipeline does
/// (#630).
fn restate(c: &Case, s: &mut Stored, t: usize, tx: &Tx) -> bool {
    let Tx::Restate {
        node,
        episode,
        day,
        from,
        to,
    } = *tx
    else {
        return false;
    };
    let here = values_at(c, s, t, node, day);
    if s.retracted_by(episode, t) || !here.iter().any(Option::is_some) {
        return false;
    }
    let before = s.clone();
    let held = [
        (Side::From, version_start(c, s, t, node, day), from),
        (Side::To, version_end(c, s, t, node, day), to),
    ];
    // The bound the Contribution states, and the instant it borrows.
    let plan = held.map(|(side, held, stated)| match held {
        None => (side, None, None),
        Some(h) if stated == Some(h) => (side, Some(h), None),
        Some(h) => (side, None, Some((h, suppliers(c, s, t, node, h)))),
    });
    let first = s.contributions.len();
    let rule = s.rule;
    let holds = (node >= c.node_scopes.len()).then_some(HOLDS);
    for (property, value) in Property::ALL.into_iter().zip(here).chain(holds) {
        if value.is_some() {
            s.contributions.push(Contribution {
                node,
                episode,
                property,
                value,
                valid: ValidTime {
                    start: plan[0].1,
                    stop: plan[1].1,
                },
                tx: t,
                ord: 0,
                rule,
            });
        }
    }
    for (side, own, borrowed) in plan {
        if let Some(at) = own {
            supply(s, t, node, episode, at);
        }
        if let Some((at, from)) = borrowed {
            borrow(s, t, first, side, at, &from);
        }
    }
    // What the Episode stated over the Version, read as the transaction has
    // left it. Each statement is a call of its own, and the borrowed bounds
    // above, which are never in a group, share call 0 with the first.
    let k = t + 1;
    for (call, (side, stated)) in [(Side::From, from), (Side::To, to)].into_iter().enumerate() {
        let Some(at) = stated else { continue };
        if !values_at(c, s, k, node, day).iter().any(Option::is_some) {
            break;
        }
        let fits = match side {
            Side::From => version_end(c, s, k, node, day).is_none_or(|end| at < end),
            Side::To => version_start(c, s, k, node, day).is_none_or(|start| start < at),
        };
        if fits && !state_bound_in(c, s, (k, t, call), (node, episode, day), (side, at)) {
            *s = before;
            return false;
        }
    }
    true
}

/// Stores a Retraction of the Version of a place that holds at `day` at
/// transaction `t`, and returns whether the Store accepts it
/// (`gnomon.write_ending`). It is refused where the Episode is retracted
/// (ADR-0028) or no Version with values holds at `day`. It is held as nulls of
/// each property of that Version, and of `holds` for an Edge, at its Episode's
/// rank. Neither bound of the Version is its own: each is borrowed from the
/// Episodes that stated it (ADR-0058).
fn retract(c: &Case, s: &mut Stored, t: usize, tx: &Tx) -> bool {
    let Tx::Retract { node, episode, day } = *tx else {
        return false;
    };
    let here = values_at(c, s, t, node, day);
    if s.retracted_by(episode, t) || !here.iter().any(Option::is_some) {
        return false;
    }
    let start = version_start(c, s, t, node, day);
    let end = version_end(c, s, t, node, day);
    let cited = citing(c, s, t, node, day, (start, end));
    let held = [(Side::From, start), (Side::To, end)]
        .map(|(side, bound)| bound.map(|at| (side, at, suppliers(c, s, t, node, at))));
    let first = s.contributions.len();
    let holds = (node >= c.node_scopes.len()).then_some(HOLDS);
    let nulls = Property::ALL
        .into_iter()
        .zip(here)
        .chain(holds)
        .filter(|(_, v)| v.is_some())
        .map(|(property, _)| Contribution {
            node,
            episode,
            property,
            value: None,
            valid: ValidTime {
                start: None,
                stop: None,
            },
            tx: t,
            ord: 0,
            rule: s.rule,
        });
    s.contributions.extend(nulls);
    s.retracted_versions.push((t, cited));
    for (side, at, from) in held.into_iter().flatten() {
        borrow(s, t, first, side, at, &from);
    }
    true
}

/// Stores transaction `t`, and returns whether the Store accepts it. A
/// retracted Episode takes no new Contribution (ADR-0028), so the Store
/// refuses a whole batch that cites one. An End of validity needs a current
/// Version that holds across its day, not one that starts there. It is held as
/// nulls, from its day, of each property of a Node's Version, or of `holds`
/// alone for an Edge (ADR-0007), at its Episode's rank. The end of that
/// Version is not the ending's own: it is borrowed from the Episodes that
/// stated it (ADR-0058). Every row records the rule in force.
fn step(c: &Case, s: &mut Stored, t: usize, tx: &Tx) -> bool {
    match *tx {
        Tx::Writes(ref ws) => {
            if ws.iter().any(|w| s.retracted_by(w.episode, t)) {
                return false;
            }
            let edges_from = c.node_scopes.len();
            s.contributions
                .extend(write_contributions(t, s.rule, edges_from, ws));
            // A write of nothing is one of an Episode the case is without
            // ([`Case::without_episode`]), and states no bound.
            for w in ws.iter().filter(|w| !w.values.is_empty()) {
                for at in [w.valid.start, w.valid.stop].into_iter().flatten() {
                    supply(s, t, w.node, w.episode, at);
                }
            }
            true
        }
        Tx::EndValidity { node, episode, at } => {
            let here = values_at(c, s, t, node, at);
            if s.retracted_by(episode, t)
                || !here.iter().any(Option::is_some)
                || values_at(c, s, t, node, at - 1) != here
            {
                return false;
            }
            // The ending states only its own instant. The end of the Version
            // is borrowed from the Episodes that stated it, which the Store
            // works out before it stores the ending (ADR-0058). Some Episode
            // always did: a Version ends where a Contribution that counts has
            // a bound, and that bound is its own or a statement's.
            let end = version_end(c, s, t, node, at).map(|e| (e, suppliers(c, s, t, node, e)));
            let first = s.contributions.len();
            let valid = ValidTime {
                start: Some(at),
                stop: None,
            };
            let properties: Vec<Property> = if node < c.node_scopes.len() {
                let held = Property::ALL.into_iter().zip(here);
                held.filter(|(_, v)| v.is_some()).map(|(p, _)| p).collect()
            } else {
                vec![Property::Holds]
            };
            let nulls = properties.into_iter().map(|property| Contribution {
                node,
                episode,
                property,
                value: None,
                valid,
                tx: t,
                ord: 0,
                rule: s.rule,
            });
            s.contributions.extend(nulls);
            supply(s, t, node, episode, at);
            if let Some((end, from)) = end {
                borrow(s, t, first, Side::To, end, &from);
            }
            true
        }
        Tx::RetractEpisode(e) => {
            if !s.retracted_by(e, t) {
                s.retractions.push((e, t));
            }
            true
        }
        Tx::SetRule(rule) => {
            s.rule = rule;
            true
        }
        Tx::Retract { .. } => retract(c, s, t, tx),
        Tx::StateBound { .. } => state_bound(c, s, t, tx),
        Tx::Restate { .. } => restate(c, s, t, tx),
    }
}

/// Whether the Store accepts each transaction, and what the whole sequence
/// stores. Each Edge place starts with the Contribution of `holds` that created
/// it: of the Episode that wrote it, over all time, under the case's first
/// rule. It states no value a read returns, but a statement of a bound the
/// Edge leaves unknown names it, so under ranked merge an Episode of lower
/// Authority than the writer's is held there (#182). It is stored at
/// transaction 0, which no read of an Edge place before that transaction
/// needs, since the Edge then holds no value.
pub fn elaborate(c: &Case) -> (Vec<bool>, Stored) {
    let mut s = Stored {
        rule: c.rule,
        ..Stored::default()
    };
    for (p, &i) in c.edge_places.iter().enumerate() {
        let Some(edge) = c.edges.get(i) else { continue };
        s.contributions.push(Contribution {
            node: c.node_scopes.len() + p,
            episode: writer(c, edge.scope),
            property: Property::Holds,
            value: HOLDS.1,
            valid: ValidTime {
                start: None,
                stop: None,
            },
            tx: 0,
            ord: 0,
            rule: c.rule,
        });
    }
    let accepted = c
        .sequence
        .iter()
        .enumerate()
        .map(|(t, tx)| step(c, &mut s, t, tx))
        .collect();
    (accepted, s)
}

/// What the whole sequence stores.
pub fn stored(c: &Case) -> Stored {
    elaborate(c).1
}

impl Tx {
    /// The transaction as if Episode `e` never existed. Its writes keep their
    /// place in the batch with nothing stated, so write order stays aligned,
    /// and its other transactions become empty batches, so Recorded times stay
    /// aligned.
    fn without(&self, e: usize) -> Tx {
        match *self {
            Tx::Writes(ref ws) => Tx::Writes(
                ws.iter()
                    .map(|w| Write {
                        values: if w.episode == e {
                            vec![]
                        } else {
                            w.values.clone()
                        },
                        ..*w
                    })
                    .collect(),
            ),
            Tx::EndValidity { episode, .. }
            | Tx::Retract { episode, .. }
            | Tx::StateBound { episode, .. }
            | Tx::Restate { episode, .. }
                if episode == e =>
            {
                Tx::Writes(vec![])
            }
            Tx::RetractEpisode(x) if x == e => Tx::Writes(vec![]),
            Tx::EndValidity { .. }
            | Tx::Retract { .. }
            | Tx::StateBound { .. }
            | Tx::Restate { .. }
            | Tx::RetractEpisode(_)
            | Tx::SetRule(_) => self.clone(),
        }
    }
}

/// What the model expects of a case before the first Erasure, or after one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// Whether each Edge of the case remains.
    pub edges: Vec<bool>,
    /// `reads[k - 1][node][day]` is the read after `k` transactions.
    pub reads: Vec<Vec<Vec<Read>>>,
}

/// What the model expects of a case and its Erasures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Whether the Store accepts each transaction.
    pub accepted: Vec<bool>,
    /// `steps[0]` is before any Erasure and `steps[n]` after the first `n`.
    pub steps: Vec<Step>,
}

/// The whole case run through the model: the Erasures come after the
/// sequence, in order, and every Node is read at each day from 0 to
/// `last_day`.
pub fn run(c: &Case, erasures: &[Erasure], last_day: u32) -> Outcome {
    let (accepted, s) = elaborate(c);
    let step = |er: &Erased| Step {
        edges: (0..c.edges.len())
            .map(|i| edge_remains(c, &s, er, i))
            .collect(),
        reads: (1..=c.sequence.len())
            .map(|k| {
                (0..c.places())
                    .map(|node| {
                        (0..=last_day)
                            .map(|d| read_at(c, &s, er, k, node, Day::from(d)))
                            .collect()
                    })
                    .collect()
            })
            .collect(),
    };
    let mut er = Erased::default();
    let mut steps = vec![step(&er)];
    for &erasure in erasures {
        er = er.erase(erasure);
        steps.push(step(&er));
    }
    Outcome { accepted, steps }
}
