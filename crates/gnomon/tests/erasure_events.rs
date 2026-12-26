//! The event of an Erasure (#498, ADR-0051): one for each Erasure whose
//! transaction commits, with the Operation, the Tenant ID, the row counts,
//! the outcome and the duration, and none for one that fails or rolls back.
//!
//! The conformance runners hold the same event to each case's erasure steps
//! over the Rust API, HTTP and MCP. These tests cover what no case can set
//! up: a Transaction the caller holds, and a commit that fails.

#![allow(clippy::unwrap_used)]

mod support;
#[path = "support/telemetry.rs"]
mod telemetry;

use gnomon::{Error, ValidTime};
use serde_json::json;
use support::erasure::{World, at};
use telemetry::{Capture, Erasure};

/// The counts, outcome and Operation of an event, without what differs from
/// run to run: its Tenant, its duration and its message.
fn counts(event: &Erasure) -> Vec<(&str, &str)> {
    event
        .iter()
        .filter(|(name, _)| !["tenant", "duration", "message"].contains(name))
        .map(|(name, value)| (*name, value.as_str()))
        .collect()
}

/// What an event of `operation` that removed this much holds.
fn erased<'a>(
    operation: &'a str,
    [episodes, nodes, edges]: [&'a str; 3],
    [recomputed_nodes, recomputed_edges]: [&'a str; 2],
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("erased_edges", edges),
        ("erased_episodes", episodes),
        ("erased_nodes", nodes),
        ("operation", operation),
        ("outcome", "ok"),
        ("recomputed_edges", recomputed_edges),
        ("recomputed_nodes", recomputed_nodes),
    ]
}

/// Two Nodes and the Edge that joins them, each from an Episode of its own.
async fn joined(w: &World) -> (gnomon::NodeId, gnomon::NodeId, gnomon::EdgeId) {
    let e = w.episode(at(2024, 1, 1), None).await;
    let account = w
        .node("account", e, ValidTime::UNKNOWN, json!({ "plan": "basic" }))
        .await;
    let company = w
        .node("company", e, ValidTime::UNKNOWN, json!({ "name": "Acme" }))
        .await;
    let edge = w
        .edge(
            account,
            company,
            e,
            ValidTime::UNKNOWN,
            json!({ "share": 7 }),
        )
        .await;
    (account, company, edge)
}

#[tokio::test]
async fn an_erasure_of_an_edge_emits_one_event_with_its_counts() {
    let telemetry = Capture::install();
    let w = World::new().await;
    let tenant = w.tenant.to_string();
    let (_, _, edge) = joined(&w).await;

    w.erase_edge(edge).await;

    let events = telemetry.erasures(&tenant);
    assert_eq!(events.len(), 1, "{events:?}");
    let expected = erased("erase_edge", ["0", "0", "1"], ["0", "0"]);
    assert_eq!(counts(&events[0]), expected);
    let duration: f64 = events[0]["duration"].parse().unwrap();
    assert!(duration > 0.0, "{duration}");
    telemetry.assert_only_allowed("an Erasure of an Edge");
}

/// Each count of an event, from a call whose five counts all differ, so that
/// no two of them can change places.
#[tokio::test]
async fn an_erasure_of_an_episode_counts_what_it_erased_and_recomputed() {
    let telemetry = Capture::install();
    let w = World::new().await;
    let tenant = w.tenant.to_string();
    let before = [joined(&w).await, joined(&w).await];
    let e = w.episode(at(2024, 1, 2), None).await;
    // Four Nodes and two Edges that other Episodes describe too.
    for (account, company, edge) in before {
        let plan = json!({ "plan": "gold" });
        w.write(account, e, ValidTime::UNKNOWN, plan).await;
        let name = json!({ "name": "Acme Ltd" });
        w.write(company, e, ValidTime::UNKNOWN, name).await;
        w.write_edge(edge, e, ValidTime::UNKNOWN, json!({ "share": 8 }))
            .await;
    }
    // Only this Episode describes these five Nodes and three Edges.
    let alone = json!({ "name": "Alone" });
    w.node("company", e, ValidTime::UNKNOWN, alone).await;
    let owner = json!({ "plan": "free" });
    let owner = w.node("account", e, ValidTime::UNKNOWN, owner).await;
    for name in ["One", "Two", "Three"] {
        let values = json!({ "name": name });
        let owned = w.node("company", e, ValidTime::UNKNOWN, values).await;
        let values = json!({ "share": 1 });
        w.edge(owner, owned, e, ValidTime::UNKNOWN, values).await;
    }

    w.erase(e).await;

    let events = telemetry.erasures(&tenant);
    assert_eq!(events.len(), 1, "{events:?}");
    let expected = erased("erase_episode", ["1", "5", "3"], ["4", "2"]);
    assert_eq!(counts(&events[0]), expected);
    telemetry.assert_only_allowed("an Erasure of an Episode");
}

#[tokio::test]
async fn an_erasure_of_a_node_and_of_a_scope_count_what_they_erased() {
    let telemetry = Capture::install();
    let w = World::new().await;
    let tenant = w.tenant.to_string();
    let (account, _, _) = joined(&w).await;
    let episodes = [
        w.episode_in("billing", at(2024, 1, 2), "one").await,
        w.episode_in("billing", at(2024, 1, 3), "two").await,
    ];
    for name in ["One", "Two", "Three"] {
        let values = json!({ "name": name });
        w.node_in("billing", "company", episodes[0], values).await;
    }

    w.erase_node(account).await;
    w.erase_scope("billing").await;

    let events = telemetry.erasures(&tenant);
    assert_eq!(events.len(), 2, "{events:?}");
    let expected = erased("erase_node", ["0", "1", "1"], ["0", "0"]);
    assert_eq!(counts(&events[0]), expected);
    let expected = erased("erase_scope", ["2", "3", "0"], ["0", "0"]);
    assert_eq!(counts(&events[1]), expected);
    telemetry.assert_only_allowed("an Erasure of a Node and of a Scope");
}

#[tokio::test]
async fn a_held_transaction_emits_the_events_of_its_erasures_when_it_commits() {
    let telemetry = Capture::install();
    let w = World::new().await;
    let tenant = w.tenant.to_string();
    let (account, _, edge) = joined(&w).await;
    let caller = w.caller();

    let mut tx = caller.transaction(w.tenant).await.unwrap();
    tx.erase_edge(edge).await.unwrap();
    tx.erase_node(account).await.unwrap();
    assert_eq!(telemetry.erasures(&tenant), [], "nothing has committed");
    tx.commit().await.unwrap();

    let events = telemetry.erasures(&tenant);
    let operations: Vec<&str> = events.iter().map(|e| e["operation"].as_str()).collect();
    assert_eq!(operations, ["erase_edge", "erase_node"]);
}

#[tokio::test]
async fn an_erasure_that_is_rolled_back_emits_no_event() {
    let telemetry = Capture::install();
    let w = World::new().await;
    let tenant = w.tenant.to_string();
    let (account, _, edge) = joined(&w).await;
    let caller = w.caller();

    let mut tx = caller.transaction(w.tenant).await.unwrap();
    tx.erase_edge(edge).await.unwrap();
    tx.rollback().await.unwrap();

    let mut tx = caller.transaction(w.tenant).await.unwrap();
    tx.erase_edge(edge).await.unwrap();
    drop(tx);

    // A later call that fails leaves the transaction only to roll back.
    let mut tx = caller.transaction(w.tenant).await.unwrap();
    tx.erase_edge(edge).await.unwrap();
    let again = tx.erase_edge(edge).await.unwrap_err();
    assert!(matches!(again, Error::InvalidWrite(_)), "{again:?}");
    let committed = tx.commit().await.unwrap_err();
    assert!(matches!(committed, Error::RolledBack), "{committed:?}");

    assert_eq!(telemetry.erasures(&tenant), []);
    // The Edge is still there, so none of the three committed.
    w.erase_node(account).await;
    assert_eq!(telemetry.erasures(&tenant)[0]["erased_edges"], "1");
}

#[tokio::test]
async fn an_erasure_that_fails_emits_no_event() {
    let telemetry = Capture::install();
    let w = World::new().await;
    let tenant = w.tenant.to_string();
    let absent = gnomon::EdgeId(w.tenant.0);

    let error = w.caller().erase_edge(w.tenant, absent).await.unwrap_err();

    assert!(matches!(error, Error::InvalidWrite(_)), "{error:?}");
    assert_eq!(telemetry.erasures(&tenant), []);
}

/// The Erasure succeeds and COMMIT then fails, as a deferred constraint can
/// make it.
#[tokio::test]
async fn an_erasure_whose_commit_fails_emits_no_event() {
    let telemetry = Capture::install();
    let w = World::new().await;
    let tenant = w.tenant.to_string();
    let (_, _, edge) = joined(&w).await;
    w.db.admin()
        .await
        .batch_execute(
            "create function public.refuse() returns trigger language plpgsql as
               $$ begin raise exception 'refused at commit'; end $$;
             create constraint trigger refuse after delete on gnomon.edge
               deferrable initially deferred
               for each row execute function public.refuse()",
        )
        .await
        .unwrap();

    let error = w.caller().erase_edge(w.tenant, edge).await.unwrap_err();

    assert!(matches!(error, Error::Database(_)), "{error:?}");
    assert_eq!(telemetry.erasures(&tenant), []);
}
