//! Summaries (ADR-0014, ADR-0015, `0003_reads_and_writes.sql`).
//!
//! The Pipeline writes a [`Summary`] of a Node with Citations to the Episodes
//! it was derived from. The Store holds the Pipeline's text and makes no model
//! call.
//!
//! A Summary belongs to one Scope and cites only Episodes of that Scope. It
//! may describe a Node of another Scope the writer sees, so a Node cited from
//! two Scopes has one Summary in each. Each row carries a Recorded time and
//! the valid-at instant it was written for, `as_of_valid`. Regenerating one
//! closes the old row and adds a new one, so a read at an earlier known-at
//! instant still finds the old row (ADR-0015). Erasure removes every row,
//! closed or open, that cites an erased Episode, and every Summary of an
//! erased Node and of the Nodes at both ends of an erased Edge (ADR-0003,
//! ADR-0054).

use jiff::Timestamp;

use crate::{EpisodeId, NodeId, Scope};

/// The ID of a Summary row, a UUID v7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "input: built from a UUID the caller holds"
)]
pub struct SummaryId(pub uuid::Uuid);

/// A Citation of a Summary: an Episode of its Scope it was
/// derived from, optionally naming a property and a place in the Episode.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_structs,
    reason = "input: a consumer builds it in a new Summary, and a Summary returns it"
)]
pub struct DerivedCitation {
    /// The Episode cited.
    pub episode: EpisodeId,
    /// The property named, if any.
    pub property: Option<String>,
    /// Where in the Episode, if named.
    pub place: Option<String>,
}

impl DerivedCitation {
    /// A Citation of `episode` that names no property and no place.
    pub fn of(episode: EpisodeId) -> DerivedCitation {
        DerivedCitation {
            episode,
            property: None,
            place: None,
        }
    }
}

/// A Summary to write: prose describing one Node, in one of the writer's
/// Scopes, citing at least one Episode of that Scope.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_structs,
    reason = "input: a consumer builds it to pass to a call"
)]
pub struct NewSummary {
    /// The Scope to write it in.
    pub scope: Scope,
    /// The Node it describes.
    pub node: NodeId,
    /// The prose.
    pub content: String,
    /// The valid-at instant the Pipeline wrote it for.
    pub as_of_valid: Timestamp,
    /// The Episodes of the Scope it was derived from, at least one.
    pub citations: Vec<DerivedCitation>,
}

/// A Summary as the Store holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Summary {
    /// The ID of this row.
    pub id: SummaryId,
    /// The Summary's Scope.
    pub scope: Scope,
    /// The Node it describes.
    pub node: NodeId,
    /// The prose.
    pub content: String,
    /// The valid-at instant it was written for.
    pub as_of_valid: Timestamp,
    /// When gnomon began to hold it.
    pub recorded_from: Timestamp,
    /// When a regeneration closed it, or `None` while it is current.
    pub recorded_to: Option<Timestamp>,
    /// In order of Episode ID, then property and place.
    pub citations: Vec<DerivedCitation>,
}
