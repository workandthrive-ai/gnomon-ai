//! Seam 1, the length of a Scope (#677, ADR-0033), through the Rust core's
//! Store API against real Postgres. A Scope is 1 to 1,024 bytes, and the
//! Store refuses a write to any other.

#![allow(clippy::unwrap_used)]

mod support;

use std::time::Duration;

use gnomon::{
    DerivedCitation, EpisodeId, Error, NewEdge, NewEpisode, NewNode, NewSummary, Patch, Scope,
    ValidTime,
};
use serde_json::json;
use support::erasure::{SCOPE, World, at, values};

/// The Scopes the Store refuses: the empty one, one byte over the limit, and
/// one of 513 characters that is 1,026 bytes.
fn refused_scopes() -> [String; 3] {
    [String::new(), "s".repeat(1025), "é".repeat(513)]
}

#[track_caller]
fn assert_refused<T: std::fmt::Debug>(result: Result<T, Error>, scope: &str, what: &str) {
    match result {
        Err(Error::InvalidWrite(message)) => assert!(
            message.contains("1,024 bytes"),
            "{what}, {} bytes: {message}",
            scope.len()
        ),
        other => panic!(
            "{what}, {} bytes: expected the Scope refused, got {other:?}",
            scope.len()
        ),
    }
}

fn episode(w: &World, scope: &str) -> NewEpisode {
    NewEpisode {
        tenant: Some(w.tenant),
        ..NewEpisode::new(Scope::new(scope), "an Episode", at(2024, 1, 1))
    }
}

#[tokio::test]
async fn an_episode_is_recorded_in_a_scope_of_1024_bytes() {
    let w = World::new().await;
    // 512 characters of two bytes each.
    for scope in ["s".repeat(1024), "é".repeat(512)] {
        let caller = w.seeing(&[&scope]);
        let id = caller.record_episode(&episode(&w, &scope)).await.unwrap();
        let read = caller.read_episode(w.tenant, id).await.unwrap().unwrap();
        assert_eq!(read.scope, Scope::new(scope));
    }
}

#[tokio::test]
async fn an_episode_in_an_empty_or_too_long_scope_is_refused() {
    let w = World::new().await;
    for scope in refused_scopes() {
        let caller = w.seeing(&[&scope]);
        assert_refused(
            caller.record_episode(&episode(&w, &scope)).await,
            &scope,
            "record_episode",
        );
        assert_refused(
            caller
                .record_episode_with_id(EpisodeId(uuid::Uuid::new_v4()), &episode(&w, &scope))
                .await,
            &scope,
            "record_episode_with_id",
        );
    }
}

#[tokio::test]
async fn every_other_write_that_names_a_scope_refuses_an_empty_or_too_long_one() {
    let w = World::new().await;
    let good = w.episode_in(SCOPE, at(2024, 1, 1), "an Episode").await;
    let company = w
        .node_in(SCOPE, "company", good, json!({ "name": "Acme" }))
        .await;
    let account = w
        .node_in(SCOPE, "account", good, json!({ "plan": "gold" }))
        .await;
    for scope in refused_scopes() {
        let caller = w.seeing(&[SCOPE, &scope]);
        let patch = |v| Patch::new(good, ValidTime::UNKNOWN, values(v));
        assert_refused(
            caller
                .create_node(
                    &NewNode {
                        tenant: Some(w.tenant),
                        scope: Scope::new(&scope),
                        kind: "company".into(),
                    },
                    &patch(json!({ "name": "Initech" })),
                )
                .await,
            &scope,
            "create_node",
        );
        assert_refused(
            caller
                .create_edge(
                    &NewEdge {
                        tenant: Some(w.tenant),
                        scope: Scope::new(&scope),
                        kind: "owns".into(),
                        source: account,
                        target: company,
                    },
                    &patch(json!({ "share": 1 })),
                )
                .await,
            &scope,
            "create_edge",
        );
        assert_refused(
            w.write_summary(
                &caller,
                &NewSummary {
                    scope: Scope::new(&scope),
                    node: company,
                    content: "Acme.".into(),
                    as_of_valid: at(2024, 6, 1),
                    citations: vec![DerivedCitation::of(good)],
                },
            )
            .await,
            &scope,
            "write_summary",
        );
        assert_refused(
            w.worker_in(&scope)
                .erase_scope(w.tenant, &Scope::new(&scope))
                .await,
            &scope,
            "erase_scope",
        );
    }
}

/// A token may list a key that no Scope can have. It must not stop the
/// schedule of the caller's other Scopes.
#[tokio::test]
async fn scheduling_maintain_passes_over_a_claimed_scope_the_store_refuses() {
    let w = World::new().await;
    for scope in refused_scopes() {
        let other = format!("other-{}", scope.len());
        let caller = w.seeing(&[&scope, &other]);
        caller
            .schedule_maintain(w.tenant, Duration::from_secs(3600))
            .await
            .unwrap();
        let due = caller.count_due(w.tenant).await.unwrap();
        assert_eq!(due.maintains, 1, "{} bytes", scope.len());
    }
}

/// Every table where a Scope is first written checks it, including those no
/// Store call can reach with a refused Scope, such as `community`, whose
/// members must be Nodes of its own Scope.
#[tokio::test]
async fn each_table_where_a_scope_is_first_written_checks_it() {
    let w = World::new().await;
    let admin = w.db.admin().await;
    let checked: Vec<String> = admin
        .query(
            "select c.relname::text from pg_constraint k join pg_class c on c.oid = k.conrelid
             where k.contype = 'c'
               and pg_get_constraintdef(k.oid) = 'CHECK (gnomon.require_scope(scope))'
             order by 1",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        checked,
        [
            "community",
            "edge",
            "episode",
            "erasure_count",
            "maintain_request",
            "node",
            "summary",
        ]
    );
}
