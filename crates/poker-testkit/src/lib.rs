//! # poker-testkit
//!
//! Test-only helpers shared by every crate's integration suite. Lives in its own crate
//! so production code never accidentally depends on test fakes.
//!
//! Implemented progressively as the other crates land.

#![forbid(unsafe_code)]
