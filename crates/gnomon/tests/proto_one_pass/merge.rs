//! PROTOTYPE. The one-pass merge as one Rust function over the rows of one
//! Node or Edge, for timing against `gnomon.merge_candidates`. The rules are
//! those of `gnomon_model::one_pass`, without its day-by-day reads.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Map, Value};
use uuid::Uuid;

/// Microseconds since the epoch. The two infinities are the ends of the range.
pub type At = i64;

/// `gnomon.time_precision`: unknown, year, month, day, instant.
pub type Precision = i16;

#[derive(Clone, Copy, Debug)]
pub struct Bound {
    pub at: At,
    pub precision: Precision,
}

/// What a write took from another place. `supported` says whether a standing
/// row of those places states the instant, which the query that loads the row
/// works out through the index on the places.
#[derive(Clone, Debug)]
pub struct Taken {
    pub bound: Bound,
    pub supported: bool,
    pub lapsed: Option<At>,
}

#[derive(Clone, Debug)]
pub struct Claim {
    pub id: i64,
    pub episode: Uuid,
    pub property: String,
    pub value: Value,
    pub place: Option<String>,
    pub from: Bound,
    pub to: Bound,
    pub taken: [Option<Taken>; 2],
    pub authority: i32,
    pub reference: At,
    pub episode_recorded: At,
    pub recorded: At,
}

#[derive(Clone, Debug)]
pub struct Statement {
    /// The order it was recorded in.
    pub id: i64,
    /// The Contributions it names, and whether by their start.
    pub targets: Vec<(i64, bool)>,
    pub at: Bound,
    pub episode: Uuid,
    pub authority: i32,
    pub reference: At,
    pub recorded: At,
}

#[derive(Clone, Debug, Default)]
pub struct Rows {
    /// In the order they were recorded.
    pub claims: Vec<Claim>,
    /// In the order they were recorded.
    pub statements: Vec<Statement>,
    /// Each retracted Episode and when.
    pub retracted: HashMap<Uuid, At>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cite {
    pub property: String,
    pub episode: Uuid,
    pub place: Option<String>,
    /// Recorded by the step being merged.
    pub fresh: bool,
    pub reference: At,
    pub episode_recorded: At,
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub from: At,
    pub from_precision: Option<Precision>,
    pub to: At,
    pub to_precision: Option<Precision>,
    pub props: Map<String, Value>,
    pub cites: Vec<Cite>,
}

type Key = (i32, At, At, i64);

/// A claim's index, its bounds within the window and their precisions.
type Clipped = (usize, At, At, Option<Precision>, Option<Precision>);

#[derive(Clone, Copy)]
struct Valid {
    bounds: [Bound; 2],
}

fn empty(bounds: [Bound; 2]) -> bool {
    bounds[0].at >= bounds[1].at
}

/// One pass over the statements. `Err` names one that gives way.
fn apply(
    rows: &Rows,
    standing: &[bool],
    claimed: &[Option<Valid>],
    index: &HashMap<i64, usize>,
    held: &HashSet<usize>,
    ranked: bool,
) -> Result<Vec<Option<Valid>>, usize> {
    let mut valid = claimed.to_vec();
    let mut moved: Vec<[Option<(Key, usize)>; 2]> = vec![[None; 2]; claimed.len()];
    let mut refused: Option<usize> = None;
    let one = |i: usize,
               valid: &mut Vec<Option<Valid>>,
               moved: &mut Vec<[Option<(Key, usize)>; 2]>|
     -> Result<bool, usize> {
        let s = &rows.statements[i];
        let key: Key = (
            if ranked { s.authority } else { 0 },
            s.reference,
            s.recorded,
            s.id,
        );
        let targets: Vec<(usize, usize, Valid)> = s
            .targets
            .iter()
            .filter_map(|&(claim, start)| {
                let j = *index.get(&claim)?;
                Some((j, usize::from(!start), valid[j]?))
            })
            .collect();
        if ranked
            && targets.iter().any(|&(j, side, _)| {
                rows.claims[j].authority > key.0 || moved[j][side].is_some_and(|(by, _)| by > key)
            })
        {
            return Ok(false);
        }
        let with = |mut v: Valid, side: usize| {
            v.bounds[side] = s.at;
            v.bounds
        };
        let crossed: Vec<_> = targets
            .iter()
            .filter(|&&(_, side, v)| empty(with(v, side)))
            .collect();
        if !crossed.is_empty() {
            let lower: Option<Vec<(Key, usize)>> = crossed
                .into_iter()
                .map(|&(j, side, _)| {
                    let other = moved[j][1 - side]?;
                    let gives_way = rows.statements[other.1].recorded != s.recorded
                        && (!ranked || other.0 < key)
                        && !claimed[j].is_some_and(|v| empty(with(v, side)));
                    gives_way.then_some(other)
                })
                .collect();
            return match lower.and_then(|l| l.into_iter().min()) {
                Some((_, m)) => Err(m),
                None => Ok(false),
            };
        }
        for (j, side, _) in targets {
            if let Some(v) = valid[j].as_mut() {
                v.bounds[side] = s.at;
            }
            moved[j][side] = Some((key, i));
        }
        Ok(true)
    };
    for i in 0..rows.statements.len() {
        if !standing[i] || held.contains(&i) {
            continue;
        }
        let applied = one(i, &mut valid, &mut moved)?;
        let before = refused
            .take()
            .filter(|&j| rows.statements[j].recorded == rows.statements[i].recorded);
        if applied && let Some(j) = before {
            one(j, &mut valid, &mut moved)?;
        }
        refused = (!applied).then_some(i);
    }
    Ok(valid)
}

#[derive(Clone, Default)]
struct Segment<'a> {
    /// For each property: the winner, and every claim there.
    properties: BTreeMap<&'a str, (Key, &'a Value, Vec<usize>)>,
}

/// The Versions that the rows recorded by `step` give over `window`.
pub fn merge(rows: &Rows, step: At, window: (At, At), is_edge: bool) -> Vec<Candidate> {
    let ranked = true;
    let (w0, w1) = window;
    let retracted = |e: &Uuid| rows.retracted.get(e).is_some_and(|&t| t <= step);
    let claimed: Vec<Option<Valid>> = rows
        .claims
        .iter()
        .map(|c| {
            if c.recorded > step || retracted(&c.episode) {
                return None;
            }
            let mut bounds = [c.from, c.to];
            for (bound, taken) in bounds.iter_mut().zip(&c.taken) {
                if let Some(t) = taken
                    && t.supported
                    && t.lapsed.is_none_or(|l| l > step)
                {
                    *bound = t.bound;
                }
            }
            (!empty(bounds)).then_some(Valid { bounds })
        })
        .collect();
    let valid = if rows.statements.is_empty() {
        claimed
    } else {
        let index: HashMap<i64, usize> = rows
            .claims
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id, i))
            .collect();
        let standing: Vec<bool> = rows
            .statements
            .iter()
            .map(|s| s.recorded <= step && !retracted(&s.episode))
            .collect();
        let mut held = HashSet::new();
        loop {
            match apply(rows, &standing, &claimed, &index, &held, ranked) {
                Ok(valid) => break valid,
                Err(i) => {
                    held.insert(i);
                }
            }
        }
    };

    // The claims clipped to the window, with the precision of each bound that
    // was not clipped.
    let clipped: Vec<Clipped> = valid
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            let [from, to] = (*v)?.bounds;
            (from.at < w1 && to.at > w0).then(|| {
                (
                    i,
                    from.at.max(w0),
                    to.at.min(w1),
                    (from.at >= w0).then_some(from.precision),
                    (to.at <= w1).then_some(to.precision),
                )
            })
        })
        .collect();
    let mut instants: BTreeMap<At, (Option<Precision>, Option<Precision>)> = BTreeMap::new();
    instants.entry(w0).or_default();
    instants.entry(w1).or_default();
    for &(_, from, to, fp, tp) in &clipped {
        let start = &mut instants.entry(from).or_default().0;
        *start = (*start).max(fp);
        let end = &mut instants.entry(to).or_default().1;
        *end = (*end).max(tp);
    }
    let at: Vec<At> = instants.keys().copied().collect();
    let precisions: Vec<_> = instants.values().copied().collect();
    let mut segments: Vec<Segment> = vec![Segment::default(); at.len().saturating_sub(1)];
    for &(i, from, to, _, _) in &clipped {
        let c = &rows.claims[i];
        let key: Key = (c.authority, c.reference, c.recorded, c.id);
        let first = at.partition_point(|&a| a < from);
        let last = at.partition_point(|&a| a < to);
        for segment in &mut segments[first..last] {
            let entry = segment
                .properties
                .entry(&c.property)
                .or_insert_with(|| (key, &c.value, vec![]));
            if key > entry.0 {
                entry.0 = key;
                entry.1 = &c.value;
            }
            entry.2.push(i);
        }
    }

    let mut out: Vec<Candidate> = vec![];
    let mut cited: HashSet<(usize, usize)> = HashSet::new();
    let mut listed: HashSet<(usize, &str, Uuid, Option<&str>, bool)> = HashSet::new();
    let mut open: Option<usize> = None;
    for (n, segment) in segments.iter().enumerate() {
        let mut props = Map::new();
        let mut holds = !is_edge && segment.properties.values().any(|p| !p.1.is_null());
        for (&name, &(_, value, _)) in &segment.properties {
            if is_edge && name == "holds" {
                holds = !value.is_null();
            } else if !value.is_null() {
                props.insert(name.to_owned(), value.clone());
            }
        }
        if !holds {
            open = None;
            continue;
        }
        let (start, end) = (precisions[n], precisions[n + 1]);
        match open {
            Some(v) if out[v].props == props => {
                out[v].to = at[n + 1];
                out[v].to_precision = end.1.or(end.0);
            }
            _ => {
                open = Some(out.len());
                out.push(Candidate {
                    from: at[n],
                    from_precision: start.0.or(start.1),
                    to: at[n + 1],
                    to_precision: end.1.or(end.0),
                    props,
                    cites: vec![],
                });
            }
        }
        let v = out.len() - 1;
        for (_, value, claims) in segment.properties.values() {
            if value.is_null() {
                continue;
            }
            for &i in claims {
                let c = &rows.claims[i];
                if &c.value != *value || !cited.insert((v, i)) {
                    continue;
                }
                let fresh = c.recorded == step;
                if listed.insert((v, &c.property, c.episode, c.place.as_deref(), fresh)) {
                    out[v].cites.push(Cite {
                        property: c.property.clone(),
                        episode: c.episode,
                        place: c.place.clone(),
                        fresh,
                        reference: c.reference,
                        episode_recorded: c.episode_recorded,
                    });
                }
            }
        }
    }
    out
}
