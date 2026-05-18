//! NLHE table state machine.
//!
//! Implemented in Phase 2. The shape will be:
//!
//! ```ignore
//! pub fn apply(state: TableState, action: Action) -> Result<(TableState, Vec<Event>), ActionError>;
//! ```
//!
//! Every transition is a pure function; the server hosts these state machines inside
//! per-table actor tasks.

#![allow(missing_docs)] // remove once state machine lands
