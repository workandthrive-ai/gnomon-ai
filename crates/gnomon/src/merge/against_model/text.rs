//! A failing case as text, in the words of the examples in `RULES.md`. A
//! Statement is named by its number and its position.

use std::fmt::Write as _;

use gnomon_model::statement::{
    Belief, Body, Call, Date, History, Instant, Period, Place, Precision, Property, PropertyName,
    Side, Statement, StatementId, Value,
};
use jiff::Timestamp;

use super::Stored;
use super::generator::{self, stored_at};

/// The time as text, or `None` within a day or so of [`Instant::MIN`] or
/// [`Instant::MAX`], which is out of the range of [`Timestamp`].
fn timestamp(at: Instant) -> Option<String> {
    let time = Timestamp::from_microsecond(at.microsecond()).ok()?;
    Some(time.to_string())
}

fn limit(at: Instant) -> String {
    match at.microsecond() < 0 {
        true => "the start of time".into(),
        false => "the end of time".into(),
    }
}

pub(super) fn time(at: Instant) -> String {
    timestamp(at).unwrap_or_else(|| limit(at))
}

fn period(period: Period) -> String {
    let Some(mut text) = timestamp(period.start()) else {
        return limit(period.start());
    };
    match period.precision() {
        Precision::Year => text.truncate(4),
        Precision::Month => text.truncate(7),
        Precision::Day => text.truncate(10),
        Precision::Instant => {}
    }
    text
}

fn date(date: Date) -> String {
    let mark = match date.from_reference {
        true => " (Reference time)",
        false => "",
    };
    period(date.period) + mark
}

fn dates(from: Option<Date>, to: Option<Date>) -> String {
    let side = |word, side: Option<Date>| side.map(|at| format!(" {word} {}", date(at)));
    [side("from", from), side("until", to)]
        .into_iter()
        .flatten()
        .collect()
}

fn property(property: &Property) -> &str {
    match property {
        Property::Named(PropertyName(name)) => name,
        Property::Holds => "Holds",
    }
}

fn listed<T>(items: impl IntoIterator<Item = T>, text: impl Fn(T) -> String) -> String {
    let items: Vec<String> = items.into_iter().map(text).collect();
    match items.is_empty() {
        true => "nothing".into(),
        false => items.join(", "),
    }
}

fn side(side: Side) -> &'static str {
    match side {
        Side::From => "start",
        Side::To => "end",
    }
}

fn id(id: StatementId) -> String {
    let (number, position) = stored_at(id);
    format!("{number}.{position}")
}

pub(super) fn belief(belief: &Belief) -> String {
    let mut text = String::new();
    for (name, runs) in &belief.properties {
        for run in runs {
            let side = |date: Option<Period>| date.map_or("open".into(), period);
            let (name, value) = (property(name), &run.value.0);
            let (from, to) = (side(run.from), side(run.to));
            let _ = write!(text, "\n  {name}: {value} from {from} until {to}");
        }
    }
    for alias in &belief.aliases {
        let _ = write!(text, "\n  the Alias {alias:?}");
    }
    if text.is_empty() {
        text.push_str("nothing");
    }
    text
}

pub(super) fn body(body: &Body) -> String {
    match body {
        Body::Contribution {
            property: name,
            value,
            from,
            to,
        } => format!("{}: {}{}", property(name), value.0, dates(*from, *to)),
        Body::Alias { name } => format!("the Alias {name:?}"),
        Body::Correction {
            property: name,
            value,
            from,
            to,
            replaces,
        } => format!(
            "correct {} to {}: {}{}",
            listed(replaces, |target| id(*target)),
            property(name),
            value.0,
            dates(*from, *to)
        ),
        Body::Retraction { targets } => format!("retract {}", listed(targets, |t| id(*t))),
        Body::End { property: name, at } => format!("{} ended on {}", property(name), date(*at)),
        Body::Bound { targets, at } => format!(
            "move {} to {}",
            listed(targets, |(target, of)| format!(
                "the {} of {}",
                side(*of),
                id(*target)
            )),
            date(*at)
        ),
        Body::Replacement { newer } => format!("replaced by {:?}", Place::Edge(*newer)),
    }
}

/// What a call stores, or why it is refused.
pub(super) fn stored(stored: &Stored) -> String {
    match stored {
        Ok(bodies) => listed(bodies, |stored| {
            format!("\n  {:?} {}", stored.place, body(&stored.body))
        }),
        Err(refusal) => format!("refused, {refusal:?}"),
    }
}

pub(super) fn call(call: &Call) -> String {
    let saw = |value: Option<&Value>| value.map_or("nothing".into(), |value| value.0.clone());
    match call {
        Call::Contribute {
            place,
            episode,
            values,
            from,
            to,
        } => format!(
            "Contribute about {place:?}, Episode {}: {}{}",
            episode.0,
            listed(values, |(name, value)| format!("{}: {}", name.0, value.0)),
            dates(*from, *to)
        ),
        Call::Correct {
            place,
            episode,
            at,
            values,
            from,
            to,
        } => format!(
            "Correct about {place:?}, Episode {}, at {}: {}{}",
            episode.0,
            time(*at),
            listed(values, |(name, corrected)| format!(
                "{}: {} (saw {})",
                name.0,
                corrected.value.0,
                saw(corrected.saw.as_ref())
            )),
            dates(*from, *to)
        ),
        Call::Retract {
            place,
            episode,
            at,
            saw,
        } => format!(
            "Retract about {place:?}, Episode {}, at {}: {}",
            episode.0,
            time(*at),
            listed(saw, |(name, value)| format!(
                "{}: {}",
                property(name),
                value.0
            ))
        ),
        Call::MoveDate {
            place,
            episode,
            at,
            property: name,
            side: of,
            saw,
            to,
        } => format!(
            "MoveDate about {place:?}, Episode {}, at {}: the {} of {} from {} to {}",
            episode.0,
            time(*at),
            side(*of),
            property(name),
            period(*saw),
            date(*to)
        ),
        Call::End {
            place,
            episode,
            properties,
            at,
        } => format!(
            "End about {place:?}, Episode {}: {} on {}",
            episode.0,
            listed(properties, |name| property(name).into()),
            date(*at)
        ),
        Call::AddAlias {
            node,
            episode,
            name,
        } => format!(
            "AddAlias about {:?}, Episode {}: {name:?}",
            Place::Node(*node),
            episode.0
        ),
        Call::RetractAlias {
            node,
            episode,
            name,
        } => format!(
            "RetractAlias about {:?}, Episode {}: {name:?}",
            Place::Node(*node),
            episode.0
        ),
        Call::Replace {
            older,
            newer,
            episode,
        } => format!(
            "Replace about {:?}, Episode {}: by {:?}",
            Place::Edge(*older),
            episode.0,
            Place::Edge(*newer)
        ),
    }
}

/// The statements in stored order.
pub(super) fn history(history: &History) -> String {
    let mut statements: Vec<&Statement> = history.statements.iter().collect();
    statements.sort_by_key(|s| (s.number, s.position));
    let mut text = String::new();
    for s in statements {
        let _ = write!(
            text,
            "  {} {:?} {}. Recorded {}, Episode {}",
            id(s.id),
            s.place,
            body(&s.body),
            time(s.recorded),
            s.episode.0
        );
        let _ = match history.episodes.get(&s.episode) {
            None => writeln!(text, " is gone"),
            Some(episode) => writeln!(
                text,
                ": Authority {}, Reference time {}, retracted {}",
                episode.authority,
                time(episode.reference),
                episode.retracted.map_or("never".into(), time),
            ),
        };
    }
    text
}

/// A kind of Statement that a failing case leaves out would hide what it shows.
#[test]
fn a_history_prints_every_kind_of_statement_that_is_drawn() {
    use gnomon_model::statement::{EdgeId, Episode, EpisodeId, NodeId};
    use std::collections::BTreeSet;

    let at = |text: &str, precision| Date {
        period: Period::containing(
            Instant::from_microsecond(
                (text.parse::<Timestamp>())
                    .expect("a timestamp")
                    .as_microsecond(),
            )
            .expect("a year in range"),
            precision,
        ),
        from_reference: false,
    };
    let march = at("2024-03-15T00:00:00Z", Precision::Month);
    let day = at("2024-03-15T00:00:00Z", Precision::Day);
    let p = || Property::Named(PropertyName("p".into()));
    let first = BTreeSet::from([generator::id(1, 0)]);
    let bodies = [
        Body::Contribution {
            property: p(),
            value: Value("a".into()),
            from: Some(march),
            to: None,
        },
        Body::Correction {
            property: p(),
            value: Value("b".into()),
            from: None,
            to: Some(Date {
                from_reference: true,
                ..day
            }),
            replaces: first.clone(),
        },
        Body::Retraction { targets: first },
        Body::End {
            property: p(),
            at: day,
        },
        Body::Bound {
            targets: BTreeSet::from([(generator::id(1, 0), Side::From)]),
            at: day,
        },
        Body::Alias {
            name: " Émile".into(),
        },
        Body::Replacement { newer: EdgeId(2) },
        Body::Contribution {
            property: Property::Holds,
            value: Value::held(),
            from: None,
            to: None,
        },
    ];
    let recorded = at("2024-06-01T00:00:00Z", Precision::Instant)
        .period
        .start();
    let statements = (1..).zip(bodies).map(|(number, body)| Statement {
        id: generator::id(number, 0),
        place: match number {
            ..=6 => Place::Node(NodeId(1)),
            _ => Place::Edge(EdgeId(1)),
        },
        episode: EpisodeId(u128::from(number > 1)),
        recorded,
        number,
        position: 0,
        body,
    });
    let episode = Episode {
        reference: recorded,
        authority: 1,
        retracted: None,
    };
    let printed = history(&History {
        episodes: [(EpisodeId(1), episode)].into(),
        statements: statements.collect(),
    });

    let recorded = "Recorded 2024-06-01T00:00:00Z";
    let gone = format!("{recorded}, Episode 0 is gone");
    let stays = format!(
        "{recorded}, Episode 1: Authority 1, Reference time 2024-06-01T00:00:00Z, retracted never"
    );
    let node = "Node(NodeId(1))";
    let edge = "Edge(EdgeId(1))";
    assert_eq!(
        printed.lines().collect::<Vec<_>>(),
        [
            format!("  1.0 {node} p: a from 2024-03. {gone}"),
            format!("  2.0 {node} correct 1.0 to p: b until 2024-03-15 (Reference time). {stays}"),
            format!("  3.0 {node} retract 1.0. {stays}"),
            format!("  4.0 {node} p ended on 2024-03-15. {stays}"),
            format!("  5.0 {node} move the start of 1.0 to 2024-03-15. {stays}"),
            format!("  6.0 {node} the Alias \" Émile\". {stays}"),
            format!("  7.0 {edge} replaced by Edge(EdgeId(2)). {stays}"),
            format!("  8.0 {edge} Holds: true. {stays}"),
        ]
    );
}

/// Some callers look after every date, which is past the last time that
/// `Timestamp` holds. Printing that must not hide why the sides differ.
#[test]
fn a_call_that_looks_after_every_date_is_printed() {
    use gnomon_model::statement::{EpisodeId, NodeId};

    let last = Period::containing(Instant::MAX, Precision::Day);
    let printed = call(&Call::MoveDate {
        place: Place::Node(NodeId(1)),
        episode: EpisodeId(1),
        at: Instant::MAX,
        property: Property::Named(PropertyName("p".into())),
        side: Side::From,
        saw: last,
        to: Date {
            period: last,
            from_reference: false,
        },
    });
    assert_eq!(
        printed,
        "MoveDate about Node(NodeId(1)), Episode 1, at the end of time: \
         the start of p from the end of time to the end of time"
    );
}
