//! Seam 1, an Episode's Speaker and Conversation (#677, ADR-0034), through the
//! Rust core's Store API against real Postgres. Both are optional and, as the
//! whole Episode is, immutable.

#![allow(clippy::unwrap_used)]

mod support;

use gnomon::{Conversation, NewEpisode, Scope};
use support::TestDb;

#[tokio::test]
async fn an_episode_reads_back_the_speaker_and_conversation_it_was_recorded_with() {
    let db = TestDb::migrated().await;
    let store = db.store().await;
    let t = db.default_tenant().await;
    let alice = store.as_user(support::user(t, &["support"]));

    let id = alice
        .record_episode(&NewEpisode {
            tenant: Some(t),
            speaker: Some("Priya Raman".into()),
            conversation: Some(Conversation::new("thread-42")),
            ..NewEpisode::new(
                Scope::new("support"),
                "I moved to Berlin.",
                support::utc(2026, 3, 1),
            )
        })
        .await
        .unwrap();

    let episode = alice.read_episode(t, id).await.unwrap().unwrap();
    assert_eq!(episode.speaker.as_deref(), Some("Priya Raman"));
    assert_eq!(episode.conversation, Some(Conversation::new("thread-42")));
}

#[tokio::test]
async fn an_episode_needs_neither_a_speaker_nor_a_conversation() {
    let db = TestDb::migrated().await;
    let store = db.store().await;
    let t = db.default_tenant().await;
    let alice = store.as_user(support::user(t, &["support"]));

    let id = alice
        .record_episode(&NewEpisode::new(
            Scope::new("support"),
            "An imported document.",
            support::utc(2026, 3, 1),
        ))
        .await
        .unwrap();

    let episode = alice.read_episode(t, id).await.unwrap().unwrap();
    assert_eq!(episode.speaker, None);
    assert_eq!(episode.conversation, None);
    assert_eq!(episode.authority, None);
}
