//! Seam 1, the Episodes of Search by vector (#420, ADR-0035, ADR-0061),
//! through the Rust core's Store API against real Postgres: a Search with an
//! embedding finds an Episode by its Passages' vectors, fused with what the
//! full text finds.

#![allow(clippy::unwrap_used)]

mod support;

use gnomon::{
    AsOf, Conversation, ConversationFilter, EpisodeHit, EpisodeId, NewEpisode, Scope,
    SearchRequest, SearchWeights,
};
use jiff::{SignedDuration, Timestamp};
use support::erasure::{SCOPE, World, at};
use support::vectors::DIM;
use tokio_postgres::types::Type;

/// An Episode of the World's Tenant and Scope that says `content`.
fn saying(w: &World, content: &str, reference_time: Timestamp) -> NewEpisode {
    NewEpisode {
        tenant: Some(w.tenant),
        ..NewEpisode::new(Scope::new(SCOPE), content, reference_time)
    }
}

/// A vector `degrees` away from the first axis, so its cosine distance from
/// `toward(0.0)` grows with the angle.
fn toward(degrees: f32) -> Vec<f32> {
    let mut v = vec![0.0; DIM];
    let (sin, cos) = degrees.to_radians().sin_cos();
    v[0] = cos;
    v[1] = sin;
    v
}

/// Records `content` and stores `vector` for its first Passage.
async fn said(w: &World, content: &str, vector: &[f32]) -> EpisodeId {
    let id = w
        .caller()
        .record_episode(&saying(w, content, at(2026, 3, 1)))
        .await
        .unwrap();
    w.caller()
        .store_passage_embedding(w.tenant, id, 0, vector)
        .await
        .unwrap();
    id
}

fn current() -> AsOf {
    AsOf::current(Timestamp::now())
}

/// The Episodes a Search for `text` and the vector `toward(0.0)` finds.
async fn found(w: &World, text: &str) -> Vec<EpisodeHit> {
    let query = toward(0.0);
    let request = SearchRequest::text(text, current()).with_embedding(&query);
    w.caller()
        .search(w.tenant, &request, 10)
        .await
        .unwrap()
        .episodes
}

fn ids(hits: &[EpisodeHit]) -> Vec<EpisodeId> {
    hits.iter().map(|h| h.episode).collect()
}

#[tokio::test]
async fn an_episode_worded_differently_from_the_query_is_found_by_its_vector() {
    let w = World::new().await;
    let far = said(&w, "The roof is done.", &toward(80.0)).await;
    let near = said(&w, "My car needs new tyres.", &toward(10.0)).await;

    let hits = found(&w, "automobile").await;

    assert_eq!(ids(&hits), [near, far]);
    let hit = &hits[0];
    assert_eq!(hit.passage.content, "My car needs new tyres.");
    assert_eq!(hit.full_text, None);
    let vector = hit.vector.unwrap();
    assert_eq!(vector.rank, 1);
    // The cosine distance of two unit vectors 10 degrees apart.
    let distance = 1.0 - f64::from(10.0f32.to_radians().cos());
    assert!(
        (vector.value - distance).abs() < 1e-6,
        "{} is not {distance}",
        vector.value
    );
    assert_eq!(hit.rank, 1);
    assert_eq!(hit.score, 1.0 / 61.0);
}

/// Records `content` in `conversation` and stores one vector for each of its
/// Passages, in order.
async fn said_in(
    w: &World,
    conversation: Option<&str>,
    content: &str,
    vectors: &[Vec<f32>],
) -> EpisodeId {
    let episode = NewEpisode {
        conversation: conversation.map(Conversation::new),
        ..saying(w, content, at(2026, 3, 1))
    };
    let id = w.caller().record_episode(&episode).await.unwrap();
    for (ordinal, vector) in vectors.iter().enumerate() {
        w.caller()
            .store_passage_embedding(w.tenant, id, ordinal as i32, vector)
            .await
            .unwrap();
    }
    id
}

/// A Passage's worth of content that says `words` and ends at a line break,
/// padded by a run of `pad`, too long to be a word of the index (ADR-0061).
fn part(words: &str, pad: &str) -> String {
    format!("{words} {}\n", pad.repeat(1000))
}

#[tokio::test]
async fn a_long_episode_is_found_once_with_its_nearest_passage_and_where_it_sits() {
    let w = World::new().await;
    let (first, middle, last) = (part("one", "é"), part("two", "y"), part("three", "z"));
    let id = said_in(
        &w,
        None,
        &format!("{first}{middle}{last}"),
        &[toward(70.0), toward(5.0), toward(30.0)],
    )
    .await;

    let hits = found(&w, "automobile").await;

    assert_eq!(ids(&hits), [id]);
    let passage = &hits[0].passage;
    assert_eq!(
        (passage.ordinal, passage.starts_at, &*passage.content),
        (1, first.chars().count() as i32, &*middle)
    );
}

#[tokio::test]
async fn an_episode_that_both_branches_find_goes_first_and_scores_their_sum() {
    let w = World::new().await;
    let by_vector = said(&w, "My car needs new tyres.", &toward(10.0)).await;
    let by_both = said(&w, "The automobile is red.", &toward(20.0)).await;

    let hits = found(&w, "automobile").await;

    assert_eq!(ids(&hits), [by_both, by_vector]);
    assert_eq!(hits[0].vector.unwrap().rank, 2);
    assert_eq!(hits[0].full_text.unwrap().rank, 1);
    assert_eq!(hits[0].score, 1.0 / 61.0 + 1.0 / 62.0);
    assert_eq!(hits[1].full_text, None);
    assert_eq!(hits[1].score, 1.0 / 61.0);
}

#[tokio::test]
async fn an_episode_is_shown_with_the_passage_of_the_branch_that_ranks_it_better() {
    // The first Passage of `long` holds the word, and the second is near the
    // query. `long` is the only Episode with the word, so full text ranks it
    // first.
    let w = World::new().await;
    let long = said_in(
        &w,
        None,
        &format!("{}{}", part("automobile", "é"), part("tyres", "y")),
        &[toward(70.0), toward(20.0)],
    )
    .await;
    // Both rank it first: the full text's Passage is shown.
    assert_eq!(found(&w, "automobile").await[0].passage.ordinal, 0);

    // Another Episode says the word more often, so full text ranks `long`
    // second while the vector still ranks it first.
    said(&w, "automobile automobile", &toward(80.0)).await;
    let hits = found(&w, "automobile").await;
    let hit = hits.iter().find(|h| h.episode == long).unwrap();
    assert_eq!(
        (hit.vector.unwrap().rank, hit.full_text.unwrap().rank),
        (1, 2)
    );
    assert_eq!(hit.passage.ordinal, 1);

    // Another is nearer, so the vector ranks `long` second and full text
    // ranks it better again.
    said(&w, "nothing of it", &toward(0.0)).await;
    let hits = found(&w, "automobile").await;
    let hit = hits.iter().find(|h| h.episode == long).unwrap();
    assert_eq!(
        (hit.vector.unwrap().rank, hit.full_text.unwrap().rank),
        (2, 2)
    );
    assert_eq!(hit.passage.ordinal, 0);
}

/// The Episodes a Search by `toward(0.0)` alone finds in `request`'s terms.
async fn found_in(w: &World, request: &SearchRequest<'_>) -> Vec<EpisodeId> {
    ids(&w
        .caller()
        .search(w.tenant, request, 10)
        .await
        .unwrap()
        .episodes)
}

#[tokio::test]
async fn a_conversation_filter_applies_before_the_candidates_are_cut() {
    // 900 Episodes of one Conversation are nearer than the one of another and
    // the one of none, more than twice the pool of 400.
    let w = World::new().await;
    let thread = said_in(&w, Some("thread"), "lone", &[toward(40.0)]).await;
    let none = said_in(&w, None, "apart", &[toward(50.0)]).await;
    crowd(&w, "busy", 900).await;
    let query = toward(0.0);
    let of = |filter| {
        SearchRequest::text("", current())
            .with_embedding(&query)
            .conversation(filter)
    };
    let (busy, thread_key) = (Conversation::new("busy"), Conversation::new("thread"));

    assert_eq!(
        found_in(&w, &of(ConversationFilter::Only(&thread_key))).await,
        [thread]
    );
    assert_eq!(
        found_in(&w, &of(ConversationFilter::AllBut(&busy))).await,
        [thread, none]
    );
}

#[tokio::test]
async fn a_conversation_that_shares_anothers_key_stays_out() {
    // The bit scan knows a Conversation by a 64-bit hash, so two can share
    // one. No test can find such a pair, so the superuser gives one Episode's
    // vector the other's key.
    let w = World::new().await;
    let thread = said_in(&w, Some("thread"), "lone", &[toward(40.0)]).await;
    let other = said_in(&w, Some("other"), "apart", &[toward(10.0)]).await;
    let admin = w.db.admin().await;
    admin
        .execute(
            "update gnomon.passage_embedding
             set conversation_key = pg_catalog.hashtextextended('thread', 0)
             where episode_id = $1",
            &[&other.0],
        )
        .await
        .unwrap();
    let query = toward(0.0);
    let key = Conversation::new("thread");
    let request = SearchRequest::text("", current())
        .with_embedding(&query)
        .conversation(ConversationFilter::Only(&key));

    assert_eq!(found_in(&w, &request).await, [thread]);
}

/// Records `count` Episodes of `conversation` in one transaction, each with a
/// vector 1 degree from the query.
async fn crowd(w: &World, conversation: &str, count: usize) -> Vec<EpisodeId> {
    let near = toward(1.0);
    let mut tx = w.caller().transaction(w.tenant).await.unwrap();
    let mut ids = Vec::new();
    for i in 0..count {
        let episode = NewEpisode {
            conversation: Some(Conversation::new(conversation)),
            ..saying(w, &format!("crowd {i}"), at(2026, 3, 1))
        };
        let id = tx.record_episode(&episode).await.unwrap();
        tx.store_passage_embedding(id, 0, &near).await.unwrap();
        ids.push(id);
    }
    tx.commit().await.unwrap();
    ids
}

#[tokio::test]
async fn a_retraction_applies_before_the_candidates_are_cut() {
    let w = World::new().await;
    let kept = said(&w, "kept", &toward(40.0)).await;
    let retracted = crowd(&w, "busy", 900).await;
    let mut tx = w.caller().transaction(w.tenant).await.unwrap();
    for id in &retracted {
        tx.retract_episode(*id).await.unwrap();
    }
    tx.commit().await.unwrap();
    let query = toward(0.0);

    let request = SearchRequest::text("", current()).with_embedding(&query);

    assert_eq!(found_in(&w, &request).await, [kept]);
}

#[tokio::test]
async fn known_at_applies_before_the_candidates_are_cut() {
    let w = World::new().await;
    let early = said(&w, "early", &toward(40.0)).await;
    let between = w.caller().read_episode(w.tenant, early).await.unwrap();
    let between = between.unwrap().recorded_at;
    crowd(&w, "busy", 900).await;
    let query = toward(0.0);

    let request =
        SearchRequest::text("", AsOf::at(Timestamp::now(), between)).with_embedding(&query);

    assert_eq!(found_in(&w, &request).await, [early]);
}

#[tokio::test]
async fn a_retraction_hides_an_episode_from_its_own_instant_on() {
    let w = World::new().await;
    let id = said(&w, "I moved.", &toward(10.0)).await;
    let retracted = w
        .caller()
        .retract_episode(w.tenant, id)
        .await
        .unwrap()
        .recorded_at;
    let before = retracted - SignedDuration::from_micros(1);
    let query = toward(0.0);
    let at_known = |known_at| {
        SearchRequest::text("", AsOf::at(Timestamp::now(), known_at)).with_embedding(&query)
    };

    assert_eq!(found_in(&w, &at_known(retracted)).await, []);
    assert_eq!(found_in(&w, &at_known(before)).await, [id]);
}

#[tokio::test]
async fn equal_distances_go_to_the_newer_episode() {
    // Recorded oldest Reference time last, so the order of the IDs and of the
    // recording are both the reverse of the answer's.
    let w = World::new().await;
    let mut ids = Vec::new();
    for day in [3, 2, 1] {
        let episode = saying(&w, "ok", at(2026, 3, day));
        let id = w.caller().record_episode(&episode).await.unwrap();
        w.caller()
            .store_passage_embedding(w.tenant, id, 0, &toward(10.0))
            .await
            .unwrap();
        ids.push(id);
    }
    let query = toward(0.0);

    let request = SearchRequest::text("", current()).with_embedding(&query);

    assert_eq!(found_in(&w, &request).await, ids);
}

#[tokio::test]
async fn a_weight_of_0_leaves_its_branch_out() {
    let w = World::new().await;
    let by_vector = said(&w, "My car needs new tyres.", &toward(10.0)).await;
    let by_words = w
        .caller()
        .record_episode(&saying(&w, "automobile", at(2026, 3, 1)))
        .await
        .unwrap();
    let query = toward(0.0);
    let weighted = |vector, full_text| {
        SearchRequest::text("automobile", current())
            .with_embedding(&query)
            .weights(SearchWeights {
                vector,
                full_text,
                ..SearchWeights::default()
            })
    };

    assert_eq!(found_in(&w, &weighted(0.0, 1.0)).await, [by_words]);
    assert_eq!(found_in(&w, &weighted(1.0, 0.0)).await, [by_vector]);
    assert_eq!(found_in(&w, &weighted(0.0, 0.0)).await, []);
    assert_eq!(
        found_in(&w, &weighted(1.0, 2.0)).await,
        [by_words, by_vector]
    );
}

#[tokio::test]
async fn an_episode_of_a_hidden_scope_is_not_found_by_its_vector() {
    let w = World::new().await;
    let seen = said(&w, "seen", &toward(40.0)).await;
    let hidden = NewEpisode {
        scope: Scope::new("billing"),
        ..saying(&w, "hidden", at(2026, 3, 1))
    };
    let billing = w.seeing(&["billing"]);
    let id = billing.record_episode(&hidden).await.unwrap();
    billing
        .store_passage_embedding(w.tenant, id, 0, &toward(0.0))
        .await
        .unwrap();
    let query = toward(0.0);

    let request = SearchRequest::text("", current()).with_embedding(&query);

    assert_eq!(found_in(&w, &request).await, [seen]);
    let both = w
        .seeing(&[SCOPE, "billing"])
        .search(w.tenant, &request, 10)
        .await
        .unwrap()
        .episodes;
    assert_eq!(ids(&both), [id, seen]);
}

#[tokio::test]
async fn an_erased_episode_is_not_found_by_its_vector() {
    let w = World::new().await;
    let kept = said(&w, "kept", &toward(40.0)).await;
    let erased = said(&w, "erased", &toward(0.0)).await;
    w.caller().erase_episode(w.tenant, erased).await.unwrap();
    let query = toward(0.0);

    let request = SearchRequest::text("", current()).with_embedding(&query);

    assert_eq!(found_in(&w, &request).await, [kept]);
}

#[tokio::test]
async fn a_direct_call_refuses_a_vector_weight_and_a_limit_as_search_does() {
    // `gnomon.search` refuses these first, so only a direct call reaches the
    // checks of the Episode functions.
    let w = World::new().await;
    said(&w, "alpha", &toward(10.0)).await;
    let query = toward(0.0);
    let mut client = w.db.login().await;
    let fused = "select score from
                 gnomon.search_episodes($1, '', $2, null, null, null, $3, 1, $4)";
    let branch = "select distance from
                  gnomon.search_episodes_vector($1, $2, null, null, null, $4)
                  where $3::float8 is not null";
    for (call, weight, limit) in [
        (fused, -1.0, Some(10)),
        (fused, f64::NAN, Some(10)),
        (fused, f64::INFINITY, Some(10)),
        (fused, 1.0, Some(0)),
        (fused, 1.0, None),
        (branch, 1.0, Some(0)),
        (branch, 1.0, None),
    ] {
        let tx = w.raw(&mut client).await;
        let refused = tx
            .query_typed(
                call,
                &[
                    (&w.tenant.0, Type::UUID),
                    (&query, Type::FLOAT4_ARRAY),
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
    let rows = tx
        .query_typed(
            fused,
            &[
                (&w.tenant.0, Type::UUID),
                (&query, Type::FLOAT4_ARRAY),
                (&None::<f64>, Type::FLOAT8),
                (&10, Type::INT4),
            ],
        )
        .await
        .unwrap();
    let scores: Vec<f64> = rows.iter().map(|r| r.get(0)).collect();
    assert_eq!(scores, [1.0 / 61.0]);
    tx.rollback().await.unwrap();
    // One Episode is the least a call may ask for.
    let tx = w.raw(&mut client).await;
    let rows = tx
        .query_typed(
            branch,
            &[
                (&w.tenant.0, Type::UUID),
                (&query, Type::FLOAT4_ARRAY),
                (&1.0f64, Type::FLOAT8),
                (&1, Type::INT4),
            ],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn the_vector_branch_reads_each_candidate_by_its_keys() {
    // Under RLS the planner estimates one row for every scan (CODING_STANDARDS).
    // The plan must read the bits by one scan of their index, then look up the
    // Episode and the full vector of each of the 400 candidates by its key,
    // then the Episode of each of the 100 the branch gives and the Passage of
    // each result, also when the planner is pushed off nested loops. No timing
    // is asserted.
    let w = World::new().await;
    crowd(&w, "busy", 1_000).await;
    crowd(&w, "small", 3).await;
    let admin = w.db.admin().await;
    admin.batch_execute("vacuum analyze").await.unwrap();
    let query = toward(0.0);

    for (table, probes) in [
        ("gnomon.passage_embedding", 1 + 400),
        // The pool's candidates, then those of the branch, for their ties.
        ("gnomon.episode", 400 + 100),
        ("gnomon.passage", 10),
        ("gnomon.episode_retraction", 400),
    ] {
        for (setting, r, found) in support::texts::reads_of_call(
            &w,
            table,
            "select count(*)
             from gnomon.search_episodes($1, 'automobile', $2, null, null, null, 1, 1, 10)",
            &[(&w.tenant.0, Type::UUID), (&query, Type::FLOAT4_ARRAY)],
        )
        .await
        {
            assert_eq!(found, 10, "with {setting:?}");
            assert_eq!(
                (r.sequential_scans, r.index_scans),
                (0, probes),
                "with {setting:?}, {table} was read by {r:?}"
            );
        }
    }

    // The bit scan leaves out the other Conversations by the key on its index,
    // so only the three Episodes of this one are looked up.
    for (table, probes) in [("gnomon.passage_embedding", 1 + 3), ("gnomon.episode", 3)] {
        for (setting, r, found) in support::texts::reads_of_call(
            &w,
            table,
            "select count(*)
             from gnomon.search_episodes_vector($1, $2, null, 'small', null, 10)",
            &[(&w.tenant.0, Type::UUID), (&query, Type::FLOAT4_ARRAY)],
        )
        .await
        {
            assert_eq!(found, 3, "with {setting:?}");
            assert_eq!(
                (r.sequential_scans, r.index_scans),
                (0, probes),
                "with {setting:?}, {table} was read by {r:?}"
            );
        }
    }
}
