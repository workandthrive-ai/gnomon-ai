//! The event of an Erasure (ADR-0051), by which an operator shows that one
//! ran. The database keeps no receipt (ADR-0003).
//!
//! Each of the four Erasures emits one event once COMMIT of its transaction
//! is answered, whether that is the transaction of a single call or one the
//! caller holds. An Erasure that fails, one whose transaction is rolled back
//! or dropped, and one whose COMMIT fails or is not answered emit none. An
//! unanswered COMMIT, of a lost connection or a dropped call, may have
//! committed all the same. The span of an Operation call holds the error code
//! of one that failed. A Store call outside an Operation has only its Store
//! span.
//!
//! The event has the target `gnomon::erasure`, the level `info`, the message
//! `an Erasure committed`, and these fields:
//!
//! - `operation`, `erase_episode`, `erase_node`, `erase_edge` or
//!   `erase_scope`;
//! - `tenant`, the Tenant ID;
//! - `erased_episodes`, `erased_nodes`, `erased_edges`, `recomputed_nodes`
//!   and `recomputed_edges`, how many the call's result names, which leaves
//!   out what the caller cannot read. Erase Episode erases its one Episode,
//!   and the other three recompute nothing;
//! - `outcome`, `ok`;
//! - `duration`, in seconds, from the start of the Erasure's call until
//!   COMMIT was answered.
//!
//! It names no actor.

use std::time::Instant;

use crate::{EpisodeErasure, GraphErasure, TenantId};

/// What an Erasure removed, held until its transaction commits.
pub(super) struct Erased {
    operation: &'static str,
    /// When the Erasure's call started.
    started: Instant,
    erased_episodes: usize,
    erased_nodes: usize,
    erased_edges: usize,
    recomputed_nodes: usize,
    recomputed_edges: usize,
}

impl Erased {
    /// What Erase Episode removed: the Episode, and what was left of it.
    pub(super) fn episode(operation: &'static str, started: Instant, of: &EpisodeErasure) -> Self {
        Erased {
            operation,
            started,
            erased_episodes: 1,
            erased_nodes: of.erased_nodes.len(),
            erased_edges: of.erased_edges.len(),
            recomputed_nodes: of.recomputed_nodes.len(),
            recomputed_edges: of.recomputed_edges.len(),
        }
    }

    /// What the Erasure of a Node, an Edge or a Scope removed.
    pub(super) fn graph(operation: &'static str, started: Instant, of: &GraphErasure) -> Self {
        Erased {
            operation,
            started,
            erased_episodes: of.erased_episodes.len(),
            erased_nodes: of.erased_nodes.len(),
            erased_edges: of.erased_edges.len(),
            recomputed_nodes: 0,
            recomputed_edges: 0,
        }
    }

    /// Emits the event of this Erasure, in `tenant`, once it has committed.
    pub(super) fn committed(&self, tenant: TenantId) {
        tracing::info!(
            target: "gnomon::erasure",
            operation = self.operation,
            tenant = %tenant,
            erased_episodes = self.erased_episodes,
            erased_nodes = self.erased_nodes,
            erased_edges = self.erased_edges,
            recomputed_nodes = self.recomputed_nodes,
            recomputed_edges = self.recomputed_edges,
            outcome = "ok",
            duration = self.started.elapsed().as_secs_f64(),
            "an Erasure committed"
        );
    }
}
