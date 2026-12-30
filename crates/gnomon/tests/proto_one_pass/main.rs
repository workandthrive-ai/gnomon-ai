//! PROTOTYPE. Times the one-pass merge in Rust against the SQL merge, on a
//! scratch Postgres the test harness starts. Run it with `--release` and
//! `--ignored --nocapture`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../support/mod.rs"]
mod support;

mod client;
mod merge;
mod scenarios;
