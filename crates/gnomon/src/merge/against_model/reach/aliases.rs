//! What the cases reach about the Aliases of a Node.

use super::*;

fn aliases(history: &History) -> BTreeSet<String> {
    statement_model::belief(history, NODE, None).aliases
}

/// The name that an Alias statement of the first Node gives, if it counts.
fn named<'a>(history: &History, s: &'a Statement) -> Option<&'a str> {
    match &s.body {
        Body::Alias { name } if s.place == NODE && counts_now(history, s) => Some(name),
        _ => None,
    }
}

/// Whether the model takes two Alias statements for one Alias.
fn are_one(history: &History, a: &Statement, b: &Statement) -> bool {
    aliases(&only(history, |s| s.id == a.id || s.id == b.id)).len() == 1
}

/// What a history reaches about the first Node, each by name.
pub(super) fn rules(history: &History) -> Vec<(&'static str, bool)> {
    let now = aliases(history);
    let differs = |other: &History| aliases(other) != now;
    let said: Vec<(&Statement, &str)> = (history.statements.iter())
        .filter_map(|s| Some((s, named(history, s)?)))
        .collect();
    let pair = |holds: &dyn Fn(&str, &str) -> bool| {
        said.iter().any(|(a, one)| {
            (said.iter()).any(|(b, other)| holds(one, other) && are_one(history, a, b))
        })
    };
    let only_names = only(history, |s| matches!(s.body, Body::Alias { .. }));
    let said_again = || {
        history.statements.iter().any(|r| {
            let Body::Retraction { targets } = &r.body else {
                return false;
            };
            counts_now(history, r)
                && said.iter().any(|(a, _)| {
                    targets.contains(&a.id)
                        && (said.iter()).any(|(b, _)| order(b) > order(r) && are_one(history, a, b))
                })
        })
    };
    vec![
        (
            "an Alias has two names that differ in case",
            pair(&|a, b| a.trim() != b.trim()),
        ),
        (
            "an Alias has two names that differ in the case of a letter outside ASCII",
            pair(&|a, b| !a.trim().eq_ignore_ascii_case(b.trim())),
        ),
        (
            "an Alias has two names that differ in outer spaces",
            pair(&|a, b| a != b && a.trim() == b.trim()),
        ),
        (
            "Authority decides an Alias",
            differs(&with_episodes(history, |episode| episode.authority = 0)),
        ),
        (
            "Reference time decides an Alias",
            differs(&with_episodes(history, |episode| {
                episode.reference = Instant::MIN;
            })),
        ),
        (
            "Recorded time decides an Alias",
            differs(&{
                let mut history = history.clone();
                for s in &mut history.statements {
                    s.recorded = Instant::MIN;
                }
                history
            }),
        ),
        (
            "stored order decides an Alias",
            aliases(&last_stored_first(&only_names)) != aliases(&only_names),
        ),
        (
            "a Retraction changes the Aliases",
            differs(&only(history, |s| {
                !matches!(s.body, Body::Retraction { .. })
            })),
        ),
        ("a name is stated again after a Retraction", said_again()),
        (
            "a known-at reads other Aliases than now",
            known_ats(history).into_iter().any(|at| {
                let past = statement_model::belief(history, NODE, at).aliases;
                !past.is_empty() && past != now
            }),
        ),
    ]
}

/// What a stored RetractAlias names, each by name.
pub(super) fn retracts(
    history: &History,
    call: &Call,
    answer: &Stored,
) -> [(&'static str, bool); 3] {
    let (name, episode, targets) = match (call, answer.as_deref()) {
        (Call::RetractAlias { name, episode, .. }, Ok([only])) => match &only.body {
            Body::Retraction { targets } => (name.as_str(), Some(episode), targets.clone()),
            _ => ("", None, BTreeSet::new()),
        },
        _ => ("", None, BTreeSet::new()),
    };
    let named: Vec<&Statement> = (history.statements.iter())
        .filter(|s| targets.contains(&s.id))
        .collect();
    let authority = |episode: &EpisodeId| history.episodes[episode].authority;
    [
        ("RetractAlias names several Statements", named.len() > 1),
        (
            "RetractAlias names one in another spelling",
            named
                .iter()
                .any(|s| matches!(&s.body, Body::Alias { name: said } if said != name)),
        ),
        (
            "RetractAlias names one of higher Authority",
            episode.is_some_and(|by| named.iter().any(|s| authority(&s.episode) > authority(by))),
        ),
    ]
}
