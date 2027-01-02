//! What each call stores, or why it is refused ("What a call stores").

use std::collections::{BTreeMap, BTreeSet};

use gnomon_model::statement::{
    Body, Call, Corrected, Date, EdgeId, EpisodeId, History, Instant, NewStatement, Period, Place,
    Property, PropertyName, Refusal, Side, StatementId, Value,
};

use super::About;
use super::property::Reading;
use super::timeline::Time;

/// The statements that a call adds, or why it is refused. It is worked out from
/// what is believed now, over the History before the call.
pub(crate) fn new_statements(history: &History, call: &Call) -> Result<Vec<NewStatement>, Refusal> {
    let (episode, place) = about(call);
    if (history.episodes.get(&episode)).is_none_or(|episode| episode.retracted.is_some()) {
        return Err(Refusal::EpisodeGone);
    }
    let now = About::of(history, place, None);
    let bodies = match call {
        Call::Contribute {
            values, from, to, ..
        } => contribute(place, values, *from, *to),
        Call::Correct {
            at,
            values,
            from,
            to,
            ..
        } => correct(&now, *at, values, *from, *to),
        Call::Retract { at, saw, .. } => retract(&now, *at, saw),
        Call::MoveDate {
            at,
            property,
            side,
            saw,
            to,
            ..
        } => move_date(&now.reading(property), *at, *side, *saw, *to),
        Call::End { properties, at, .. } => end(&now, properties, *at),
        Call::AddAlias { name, .. } => add_alias(name),
        Call::RetractAlias { name, .. } => retract_alias(&now, name),
        Call::Replace { older, newer, .. } => replace(&now, *older, *newer),
    }?;
    Ok(bodies
        .into_iter()
        .map(|body| NewStatement { place, body })
        .collect())
}

/// The Episode of a call, and the place it adds statements about.
fn about(call: &Call) -> (EpisodeId, Place) {
    match call {
        Call::Contribute { episode, place, .. }
        | Call::Correct { episode, place, .. }
        | Call::Retract { episode, place, .. }
        | Call::MoveDate { episode, place, .. }
        | Call::End { episode, place, .. } => (*episode, *place),
        Call::AddAlias { episode, node, .. } | Call::RetractAlias { episode, node, .. } => {
            (*episode, Place::Node(*node))
        }
        Call::Replace { episode, older, .. } => (*episode, Place::Edge(*older)),
    }
}

fn contribute(
    place: Place,
    values: &BTreeMap<PropertyName, Value>,
    from: Option<Date>,
    to: Option<Date>,
) -> Result<Vec<Body>, Refusal> {
    refuse_no_time(from, to)?;
    let mut values: Vec<(Property, Value)> = (values.iter())
        .map(|(name, value)| (Property::Named(name.clone()), value.clone()))
        .collect();
    if let Place::Edge(_) = place {
        values.push((Property::Holds, Value::held()));
    }
    let bodies = (values.into_iter()).map(|(property, value)| Body::Contribution {
        property,
        value,
        from,
        to,
    });
    something(bodies.collect())
}

fn correct(
    now: &About,
    at: Instant,
    values: &BTreeMap<PropertyName, Corrected>,
    from: Option<Date>,
    to: Option<Date>,
) -> Result<Vec<Body>, Refusal> {
    refuse_no_time(from, to)?;
    let mut values: Vec<(Property, Corrected)> = (values.iter())
        .map(|(name, corrected)| (Property::Named(name.clone()), corrected.clone()))
        .collect();
    // On an Edge the caller also saw that it held.
    if let Place::Edge(_) = now.place {
        let held = Corrected {
            saw: Some(Value::held()),
            value: Value::held(),
        };
        values.push((Property::Holds, held));
    }
    let saw = (values.iter()).map(|(property, corrected)| (property, corrected.saw.as_ref()));
    let replaces = behind_what_was_seen(now, at, saw)?;
    if values.iter().all(|(_, corrected)| corrected.saw.is_none()) {
        return Err(Refusal::Nothing);
    }
    Ok((values.into_iter())
        .map(|(property, corrected)| Body::Correction {
            property,
            value: corrected.value,
            from,
            to,
            replaces: replaces.clone(),
        })
        .collect())
}

fn retract(
    now: &About,
    at: Instant,
    saw: &BTreeMap<Property, Value>,
) -> Result<Vec<Body>, Refusal> {
    if saw.is_empty() {
        return Err(Refusal::Nothing);
    }
    let saw = saw.iter().map(|(property, value)| (property, Some(value)));
    let targets = behind_what_was_seen(now, at, saw)?;
    Ok(vec![Body::Retraction { targets }])
}

fn add_alias(name: &str) -> Result<Vec<Body>, Refusal> {
    if name.trim().is_empty() {
        return Err(Refusal::Nothing);
    }
    Ok(vec![Body::Alias { name: name.into() }])
}

fn retract_alias(now: &About, name: &str) -> Result<Vec<Body>, Refusal> {
    let targets = now.statements_of_alias(name);
    if targets.is_empty() {
        return Err(Refusal::Changed);
    }
    Ok(vec![Body::Retraction { targets }])
}

fn move_date(
    reading: &Reading,
    at: Instant,
    side: Side,
    saw: Period,
    to: Date,
) -> Result<Vec<Body>, Refusal> {
    let (value, run) = reading.around(at);
    if value.is_none() || run.on(side) != Some(saw) {
        return Err(Refusal::Changed);
    }
    let sides = reading.sides_to_move(at, side, saw.start());
    if sides.is_empty() {
        return Err(Refusal::Nothing);
    }
    let leaves_no_time = |side, time: Time| time.with(side, to.period).is_empty();
    if to.period.start() != saw.start()
        && (leaves_no_time(side, run)
            || (sides.iter()).any(|(_, side, time)| leaves_no_time(*side, *time)))
    {
        return Err(Refusal::NoTime);
    }
    let targets = sides.into_iter().map(|(id, side, _)| (id, side)).collect();
    Ok(vec![Body::Bound { targets, at: to }])
}

fn end(now: &About, properties: &BTreeSet<Property>, at: Date) -> Result<Vec<Body>, Refusal> {
    let start = at.period.start();
    let goes_on = |property: &&Property| {
        let reading = now.reading(property);
        let (value, _) = reading.around(start);
        value.is_some() && reading.around(start.just_before()).0 == value
    };
    let bodies = (properties.iter().filter(goes_on)).map(|property| Body::End {
        property: property.clone(),
        at,
    });
    something(bodies.collect())
}

/// `now` is about the older Edge.
fn replace(now: &About, older: EdgeId, newer: EdgeId) -> Result<Vec<Body>, Refusal> {
    let of_newer = About::of(now.history, Place::Edge(newer), None).reading(&Property::Holds);
    if older == newer
        || now.reading(&Property::Holds).runs().is_empty()
        || of_newer.runs().is_empty()
        || !of_newer.has_stated_start()
    {
        return Err(Refusal::Nothing);
    }
    Ok(vec![Body::Replacement { newer }])
}

/// The statements behind the readings at `at` of these properties, each given
/// with what the caller saw there.
fn behind_what_was_seen<'s>(
    now: &About,
    at: Instant,
    saw: impl Iterator<Item = (&'s Property, Option<&'s Value>)>,
) -> Result<BTreeSet<StatementId>, Refusal> {
    let mut behind = BTreeSet::new();
    for (property, saw) in saw {
        let reading = now.reading(property);
        if reading.around(at).0 != saw {
            return Err(Refusal::Changed);
        }
        behind.extend(reading.behind(at));
    }
    Ok(behind)
}

fn refuse_no_time(from: Option<Date>, to: Option<Date>) -> Result<(), Refusal> {
    let time = Time {
        from: from.map(|date| date.period),
        to: to.map(|date| date.period),
    };
    if time.is_empty() {
        return Err(Refusal::NoTime);
    }
    Ok(())
}

fn something(bodies: Vec<Body>) -> Result<Vec<Body>, Refusal> {
    if bodies.is_empty() {
        return Err(Refusal::Nothing);
    }
    Ok(bodies)
}
