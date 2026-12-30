//! Seam 2: the SQL boundary, adversarially.
//!
//! These tests bypass the Rust core. They connect as the login role, switch
//! to a caller role with claims set, as any SQL client could, and try to
//! cross a Tenant or Scope. Each attempt must fail: RLS, grants and invoker
//! functions are the barrier, not the Rust core (ADR-0005, ADR-0009).

#![allow(clippy::unwrap_used)]

#[path = "../support/mod.rs"]
mod support;

mod catalog;
mod commit_cleanups;
mod corrections;
mod due_pairs;
mod edges;
mod embeddings;
mod episode_access;
mod erase_episode;
mod graph_erasure;
mod helpers;
mod kind_registration;
mod merge_rules;
mod node_history;
mod reserved_edge_kinds;
mod resolution;
mod retract_episode;
mod search;
mod search_index;
mod sentences_and_gaps;
mod stage_records;
mod stated_bounds;
mod summaries;
mod tenancy_modes;
mod tenant_reads;
