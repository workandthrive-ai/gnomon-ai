//! Seam 1, the Episodes of Search (#683, ADR-0035), through the Rust core's
//! Store API against real Postgres: Episodes come back in a list of their
//! own, with their own limit and BM25 counts, each once with its best
//! Passage.

#![allow(clippy::unwrap_used)]

mod support;

use gnomon::{
    AsOf, Conversation, ConversationFilter, EpisodeHit, EpisodeId, NewEpisode, NewNode, Passage,
    Patch, Scope, SearchRequest, SearchResults, SearchWeights, ValidTime,
};
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use support::erasure::{SCOPE, World, at, values};
use tokio_postgres::types::Type;

/// An Episode of the World's Tenant and Scope that says `content`.
fn saying(w: &World, content: &str, reference_time: Timestamp) -> NewEpisode {
    NewEpisode {
        tenant: Some(w.tenant),
        ..NewEpisode::new(Scope::new(SCOPE), content, reference_time)
    }
}

async fn record(w: &World, episode: &NewEpisode) -> EpisodeId {
    w.caller().record_episode(episode).await.unwrap()
}

/// Records `content` at a Reference time of 2026-03-01.
async fn said(w: &World, content: &str) -> EpisodeId {
    record(w, &saying(w, content, at(2026, 3, 1))).await
}

fn sqlstate(e: &gnomon::Error) -> &str {
    match e {
        gnomon::Error::Database(e) => e.code().unwrap_or_default(),
        other => panic!("expected a database error, got {other:?}"),
    }
}

fn current() -> AsOf {
    AsOf::current(Timestamp::now())
}

async fn search(w: &World, request: &SearchRequest<'_>) -> SearchResults {
    w.caller().search(w.tenant, request, 10).await.unwrap()
}

/// The Episodes a Search for `query` finds, in rank order.
async fn found(w: &World, query: &str) -> Vec<EpisodeHit> {
    search(w, &SearchRequest::text(query, current()))
        .await
        .episodes
}

/// Where a Passage sits, and its text.
fn passage(p: &Passage) -> (i32, i32, &str) {
    (p.ordinal, p.starts_at, &p.content)
}

#[tokio::test]
async fn an_episode_is_found_with_what_was_said_who_said_it_and_when() {
    // Two Episodes of two words each. For "alpha": N = 2, df = 1, so
    // idf = ln(1 + (2 - 1 + 0.5) / (1 + 0.5)) = ln 2; tf = 1 and the length is
    // the mean, so the word's part is 1 * 2.2 / (1 + 1.2) = 1. The BM25 score
    // is ln 2.
    let w = World::new().await;
    let id = record(
        &w,
        &NewEpisode {
            speaker: Some("Priya".into()),
            evidence: false,
            ..saying(&w, "Alpha.", at(2026, 3, 1))
        },
    )
    .await;
    said(&w, "gamma delta").await;

    let found = search(&w, &SearchRequest::text("alpha", current())).await;

    assert_eq!(found.results, []);
    let [hit] = found.episodes.as_slice() else {
        panic!("one Episode says alpha: {:?}", found.episodes);
    };
    assert_eq!(hit.episode, id);
    assert_eq!(hit.scope, Scope::new(SCOPE));
    assert_eq!(hit.speaker.as_deref(), Some("Priya"));
    assert_eq!(hit.reference_time, at(2026, 3, 1));
    assert!(!hit.evidence);
    assert_eq!(passage(&hit.passage), (0, 0, "Alpha."));
    assert_eq!(hit.rank, 1);
    // Fused as any result is: the full-text weight over 60 plus the rank.
    assert_eq!(hit.score, 1.0 / 61.0);
    let full_text = hit.full_text.unwrap();
    assert_eq!(full_text.rank, 1);
    assert!(
        (full_text.value - std::f64::consts::LN_2).abs() < 1e-12,
        "BM25 {} is not ln 2",
        full_text.value
    );
}

#[tokio::test]
async fn an_episode_is_found_by_its_speakers_name() {
    let w = World::new().await;
    let id = record(
        &w,
        &NewEpisode {
            speaker: Some("Priya Raman".into()),
            ..saying(&w, "The budget is late.", at(2026, 3, 1))
        },
    )
    .await;
    said(&w, "The roof is done.").await;

    let episodes: Vec<_> = found(&w, "raman").await.iter().map(|h| h.episode).collect();

    assert_eq!(episodes, [id]);
}

/// A Passage's worth of content that says `words` and ends at a line break,
/// padded by a run of `pad`, too long to be a word of the index (ADR-0061).
fn part(words: &str, pad: &str) -> String {
    format!("{words} {}\n", pad.repeat(1000))
}

#[tokio::test]
async fn a_long_episode_is_found_once_with_its_best_passage_and_where_it_sits() {
    let w = World::new().await;
    // The first and last Passages say alpha once, the middle one twice.
    let (first, middle, last) = (
        part("alpha", "é"),
        part("alpha alpha", "y"),
        part("alpha", "z"),
    );
    let id = said(&w, &format!("{first}{middle}{last}")).await;

    let hits = found(&w, "alpha").await;

    let [hit] = hits.as_slice() else {
        panic!("one Episode, however many of its Passages match: {hits:?}");
    };
    assert_eq!(hit.episode, id);
    assert_eq!(
        passage(&hit.passage),
        (1, first.chars().count() as i32, middle.as_str())
    );
}

#[tokio::test]
async fn of_passages_that_score_the_same_the_first_is_the_one_shown() {
    let w = World::new().await;
    let (first, second) = (part("alpha", "x"), part("alpha", "y"));
    said(&w, &format!("{first}{second}")).await;

    let hits = found(&w, "alpha").await;

    let shown: Vec<_> = hits.iter().map(|h| passage(&h.passage)).collect();
    assert_eq!(shown, [(0, 0, first.as_str())]);
}

/// The Episodes a Search finds, in rank order.
fn ids(hits: &[EpisodeHit]) -> Vec<EpisodeId> {
    hits.iter().map(|h| h.episode).collect()
}

/// The Episodes a Search for `query` finds at these instants.
async fn found_as_of(
    w: &World,
    query: &str,
    valid_at: Timestamp,
    known_at: Option<Timestamp>,
) -> Vec<EpisodeId> {
    let as_of = AsOf { valid_at, known_at };
    ids(&search(w, &SearchRequest::text(query, as_of)).await.episodes)
}

async fn episode(w: &World, id: EpisodeId) -> gnomon::Episode {
    w.caller()
        .read_episode(w.tenant, id)
        .await
        .unwrap()
        .unwrap()
}

/// The last instant before `t` that the Store can hold.
fn just_before(t: Timestamp) -> Timestamp {
    t - SignedDuration::from_micros(1)
}

#[tokio::test]
async fn an_episode_recorded_after_known_at_is_left_out() {
    let w = World::new().await;
    let id = said(&w, "I moved to Berlin.").await;
    let recorded = episode(&w, id).await.recorded_at;
    let now = Timestamp::now();

    assert_eq!(found_as_of(&w, "berlin", now, Some(recorded)).await, [id]);
    assert_eq!(
        found_as_of(&w, "berlin", now, Some(just_before(recorded))).await,
        []
    );
}

#[tokio::test]
async fn a_retracted_episode_is_left_out_from_its_retraction_on() {
    let w = World::new().await;
    let id = said(&w, "I moved to Berlin.").await;
    let retracted = w
        .caller()
        .retract_episode(w.tenant, id)
        .await
        .unwrap()
        .recorded_at;
    let now = Timestamp::now();

    assert_eq!(found_as_of(&w, "berlin", now, None).await, []);
    assert_eq!(found_as_of(&w, "berlin", now, Some(retracted)).await, []);
    assert_eq!(
        found_as_of(&w, "berlin", now, Some(just_before(retracted))).await,
        [id]
    );
}

#[tokio::test]
async fn valid_at_does_not_hide_an_episode() {
    // Said in 2026 about 2020, and read at valid-at instants before and
    // after it was said.
    let w = World::new().await;
    let id = said(&w, "I lived in Berlin in 2020.").await;

    for valid_at in [at(2020, 6, 1), at(1900, 1, 1), at(2100, 1, 1)] {
        assert_eq!(found_as_of(&w, "berlin", valid_at, None).await, [id]);
    }
}

#[tokio::test]
async fn a_conversation_filter_takes_only_that_conversation_or_all_but_it() {
    let w = World::new().await;
    let (chat, other, nowhere) = (
        Conversation::new("here"),
        Conversation::new("there"),
        Conversation::new("nowhere"),
    );
    let in_conversation = async |conversation: Option<&Conversation>, content: &str| {
        let episode = NewEpisode {
            conversation: conversation.cloned(),
            ..saying(&w, content, at(2026, 3, 1))
        };
        record(&w, &episode).await
    };
    // The longer the text, the lower it ranks: this Conversation's ranks last.
    let here = in_conversation(Some(&chat), "alpha beta gamma").await;
    let there = in_conversation(Some(&other), "alpha beta").await;
    let none = in_conversation(None, "alpha").await;
    let filtered = async |filter| {
        let request = SearchRequest::text("alpha", current()).conversation(filter);
        ids(&search(&w, &request).await.episodes)
    };

    assert_eq!(
        found_as_of(&w, "alpha", Timestamp::now(), None).await,
        [none, there, here]
    );
    assert_eq!(filtered(ConversationFilter::Only(&chat)).await, [here]);
    assert_eq!(
        filtered(ConversationFilter::AllBut(&chat)).await,
        [none, there]
    );
    assert_eq!(filtered(ConversationFilter::Only(&nowhere)).await, []);

    // The filter is applied before the limit, so the one Episode asked for
    // is found although two that it leaves out rank above it.
    let request = SearchRequest::text("alpha", current())
        .conversation(ConversationFilter::Only(&chat))
        .episode_limit(1);
    assert_eq!(ids(&search(&w, &request).await.episodes), [here]);
}

#[tokio::test]
async fn equal_scores_go_to_the_newer_episode() {
    // The same words, so the same score. Recorded in no order of Reference
    // time, and two of one Reference time.
    let w = World::new().await;
    let told = async |day| record(&w, &saying(&w, "alpha", at(2026, 3, day))).await;
    let second = told(2).await;
    let third = told(3).await;
    let first = told(1).await;
    let second_again = told(2).await;

    // Newer by Reference time, and at one Reference time by Recorded time.
    let newest_first = [third, second_again, second, first];
    assert_eq!(ids(&found(&w, "alpha").await), newest_first);

    // The tie is broken before the limit cuts it.
    for limit in 1..=3 {
        let request = SearchRequest::text("alpha", current()).episode_limit(limit);
        let hits = search(&w, &request).await.episodes;
        assert_eq!(ids(&hits), newest_first[..limit as usize], "limit {limit}");
    }
}

#[tokio::test]
async fn neither_list_changes_how_the_other_ranks() {
    let w = World::new().await;
    let cited = [
        w.episode(at(2024, 1, 1), None).await,
        w.episode(at(2024, 1, 1), None).await,
    ];
    let id = said(&w, "alpha beta").await;
    let request = SearchRequest::text("alpha", current());
    let episodes_alone = search(&w, &request).await.episodes;
    assert_eq!(ids(&episodes_alone), [id]);

    for (episode, name) in cited.into_iter().zip(["alpha works", "gamma delta"]) {
        w.node(
            "company",
            episode,
            ValidTime::UNKNOWN,
            json!({ "name": name }),
        )
        .await;
    }
    let both = search(&w, &request).await;

    // The Nodes leave the Episodes' counts as they were.
    assert_eq!(both.episodes, episodes_alone);
    // And the Episodes are not in the Nodes' counts: two names of two words,
    // one with alpha, so it scores ln 2.
    let [node] = both.results.as_slice() else {
        panic!("one Node is named alpha: {:?}", both.results);
    };
    let score = node.full_text.unwrap().value;
    assert!((score - std::f64::consts::LN_2).abs() < 1e-12, "{score}");
}

#[tokio::test]
async fn episodes_have_a_limit_of_their_own() {
    let w = World::new().await;
    for name in ["alpha works", "alpha labs"] {
        let e = w.episode(at(2024, 1, 1), None).await;
        w.node("company", e, ValidTime::UNKNOWN, json!({ "name": name }))
            .await;
    }
    for _ in 0..11 {
        said(&w, "alpha").await;
    }
    let request = SearchRequest::text("alpha", current());
    let lengths = async |request: SearchRequest<'_>, limit| {
        let found = w.caller().search(w.tenant, &request, limit).await.unwrap();
        (found.results.len(), found.episodes.len())
    };

    // Ten Episodes unless the request says, whatever the other limit.
    assert_eq!(lengths(request.clone(), 1).await, (1, 10));
    assert_eq!(lengths(request.clone().episode_limit(11), 1).await, (1, 11));
    assert_eq!(lengths(request.clone().episode_limit(3), 2).await, (2, 3));
    assert_eq!(lengths(request.clone().episode_limit(0), 2).await, (2, 0));
    let most = request.clone().episode_limit(i32::MAX);
    assert_eq!(lengths(most, 2).await, (2, 11));

    let refused = w
        .caller()
        .search(w.tenant, &request.clone().episode_limit(-1), 1)
        .await
        .unwrap_err();
    assert_eq!(sqlstate(&refused), "22023", "{refused}");
}

#[tokio::test]
async fn a_full_text_weight_of_0_finds_no_episode() {
    let w = World::new().await;
    said(&w, "alpha").await;
    let weighted = |full_text| {
        SearchRequest::text("alpha", current()).weights(SearchWeights {
            full_text,
            ..SearchWeights::default()
        })
    };

    assert_eq!(search(&w, &weighted(0.0)).await.episodes, []);
    assert_eq!(
        search(&w, &weighted(2.0)).await.episodes[0].score,
        2.0 / 61.0
    );
}

#[tokio::test]
async fn an_episode_is_found_by_the_transaction_that_recorded_it() {
    // The counts change at commit, so the Search adds the transaction's own
    // changes to the Passage counts, and not those of the Node it also
    // writes: N = 2 with the uncommitted Episode, df = 1 for `alpha` and not
    // for its other words, and with both of one length BM25 is ln 2.
    let w = World::new().await;
    said(&w, "gamma delta epsilon").await;
    let caller = w.caller();
    let mut tx = caller.transaction(w.tenant).await.unwrap();

    let id = tx
        .record_episode(&saying(&w, "alpha beta zeta", at(2026, 3, 1)))
        .await
        .unwrap();
    tx.create_node(
        &NewNode {
            tenant: Some(w.tenant),
            scope: Scope::new(SCOPE),
            kind: "company".into(),
        },
        &Patch::new(
            id,
            ValidTime::UNKNOWN,
            values(json!({ "name": "alpha alpha works" })),
        ),
    )
    .await
    .unwrap();
    let found = tx
        .search(&SearchRequest::text("alpha", current()), 10)
        .await
        .unwrap()
        .episodes;
    tx.rollback().await.unwrap();

    assert_eq!(ids(&found), [id]);
    let score = found[0].full_text.unwrap().value;
    assert!((score - std::f64::consts::LN_2).abs() < 1e-12, "{score}");
}

#[tokio::test]
async fn a_transaction_that_erased_every_episode_it_can_see_finds_none() {
    // The counts change at commit, so until then the Scope's Passages count
    // one and the transaction's own change takes that one away.
    let w = World::new().await;
    let id = said(&w, "alpha beta").await;
    let caller = w.caller();
    let mut tx = caller.transaction(w.tenant).await.unwrap();

    tx.erase_episode(id).await.unwrap();
    let found = tx
        .search(&SearchRequest::text("alpha", current()), 10)
        .await
        .unwrap();
    tx.rollback().await.unwrap();

    assert_eq!(found.episodes, []);
}

#[tokio::test]
async fn an_episode_of_a_hidden_scope_is_neither_found_nor_counted() {
    let w = World::new().await;
    let id = said(&w, "alpha beta").await;
    said(&w, "gamma delta").await;
    let hidden = NewEpisode {
        scope: Scope::new("billing"),
        ..saying(&w, "alpha alpha alpha", at(2026, 3, 1))
    };
    let billing = w
        .seeing(&["billing"])
        .record_episode(&hidden)
        .await
        .unwrap();
    let request = SearchRequest::text("alpha", current());

    let seen = search(&w, &request).await.episodes;
    assert_eq!(ids(&seen), [id]);
    let score = seen[0].full_text.unwrap().value;
    assert!((score - std::f64::consts::LN_2).abs() < 1e-12, "{score}");

    let both = w
        .seeing(&[SCOPE, "billing"])
        .search(w.tenant, &request, 10)
        .await
        .unwrap()
        .episodes;
    assert_eq!(ids(&both), [billing, id]);
}

#[tokio::test]
async fn a_direct_call_refuses_a_weight_as_search_does_and_takes_1_for_none() {
    // `gnomon.search` refuses such a weight first, so only a direct call of
    // the Episode function reaches its own check.
    let w = World::new().await;
    said(&w, "alpha").await;
    let mut client = w.db.login().await;
    let call =
        "select score from gnomon.search_episodes($1, 'alpha', null, null, null, null, 1, $2, $3)";
    for (weight, limit) in [
        (Some(-1.0), Some(10)),
        (Some(f64::NAN), Some(10)),
        (Some(f64::INFINITY), Some(10)),
        (Some(1.0), Some(0)),
        (Some(1.0), None),
    ] {
        let tx = w.raw(&mut client).await;
        let refused = tx
            .query_typed(
                call,
                &[
                    (&w.tenant.0, Type::UUID),
                    (&weight, Type::FLOAT8),
                    (&limit, Type::INT4),
                ],
            )
            .await
            .unwrap_err();
        assert_eq!(
            refused.code().map(|c| c.code()),
            Some("22023"),
            "{weight:?}, {limit:?}: {refused}"
        );
    }
    let tx = w.raw(&mut client).await;
    let scores: Vec<f64> = tx
        .query_typed(
            call,
            &[
                (&w.tenant.0, Type::UUID),
                (&None::<f64>, Type::FLOAT8),
                (&10, Type::INT4),
            ],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(scores, [1.0 / 61.0]);
}
