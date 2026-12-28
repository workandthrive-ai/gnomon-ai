//! Holds every erasure step of the conformance cases to the event of an
//! Erasure (#498): a step that answers `ok` emitted one, with the step's
//! Operation and the counts of its own response, and any other step emitted
//! none. It reads the capture of `telemetry.rs`, so only the runners whose
//! calls run in the test process use it: Rust, HTTP and MCP.
//!
//! This module is not part of `support`: a runner declares it with `#[path]`
//! beside `telemetry`, and its crate needs `gnomon_conformance`.

use std::collections::BTreeSet;
use std::sync::Mutex;

use gnomon_conformance::{Caller, Outcome, Reply, Surface};
use serde_json::Value;

use crate::telemetry::{Capture, Erasure};

/// The Erasure Operations.
const ERASURES: [&str; 4] = ["erase_edge", "erase_episode", "erase_node", "erase_scope"];

/// The Erasure Operations that answered `ok` while the cases ran.
#[derive(Default)]
pub struct Erasures(Mutex<BTreeSet<&'static str>>);

impl Erasures {
    /// `surface`, with each of its calls held to the event of an Erasure.
    pub fn checking<'a, S: Surface>(&'a self, surface: &'a S) -> Checked<'a, S> {
        Checked {
            surface,
            erased: &self.0,
        }
    }

    /// Fails unless each of the four ran and answered `ok`, so that a suite
    /// that lost its cases does not pass.
    pub fn assert_all_four_ran(&self) {
        let ran = self.0.lock().unwrap();
        assert!(
            ran.iter().eq(ERASURES.iter()),
            "not every Erasure ran: {ran:?}"
        );
    }
}

pub struct Checked<'a, S> {
    surface: &'a S,
    erased: &'a Mutex<BTreeSet<&'static str>>,
}

impl<S: Surface> Surface for Checked<'_, S> {
    async fn call(&self, caller: &Caller, operation: &str, input: Value) -> Reply {
        let telemetry = Capture::install();
        let before = telemetry.erasures(&caller.tenant).len();
        let reply = self.surface.call(caller, operation, input).await;
        let emitted = telemetry.erasures(&caller.tenant).split_off(before);
        let erasure = ERASURES.into_iter().find(|name| *name == operation);
        match (erasure, &reply.outcome) {
            (Some(erasure), Outcome::Ok(response)) => {
                assert_eq!(emitted.len(), 1, "{operation}: {emitted:?}");
                assert_reports(&emitted[0], erasure, response);
                self.erased.lock().unwrap().insert(erasure);
            }
            _ => assert_eq!(emitted, [], "{operation} erased nothing"),
        }
        reply
    }
}

/// `event` reports `operation` and what its `response` names.
fn assert_reports(event: &Erasure, operation: &str, response: &Value) {
    let count = |of: &str| response[of].as_array().map_or(0, Vec::len);
    // Erase Episode erases its one Episode, which its response does not name.
    let episodes = match operation {
        "erase_episode" => 1,
        _ => count("erased_episodes"),
    };
    let expected = [
        ("operation", operation.to_owned()),
        ("outcome", "ok".to_owned()),
        ("erased_episodes", episodes.to_string()),
        ("erased_nodes", count("erased_nodes").to_string()),
        ("erased_edges", count("erased_edges").to_string()),
        ("recomputed_nodes", count("recomputed_nodes").to_string()),
        ("recomputed_edges", count("recomputed_edges").to_string()),
    ];
    for (name, value) in expected {
        assert_eq!(event[name], value, "{name} of {event:?}");
    }
    assert!(event.contains_key("duration"), "{event:?}");
}
