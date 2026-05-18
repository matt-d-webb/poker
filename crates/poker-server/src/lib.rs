//! # poker-server
//!
//! Authoritative NLHE game server.
//!
//! ## Topology
//!
//! - **Connection layer:** stateless TLS WebSocket acceptors. Any node accepts any
//!   connection; it then forwards messages to the table actor that owns the player.
//! - **Table actors:** each [`Table`] is a single `tokio::task` with an `mpsc` inbox.
//!   The table owns its `poker_engine::state::TableState`; no other task touches it.
//!   This is what makes scaling out trivially correct — there is no shared mutable
//!   state to coordinate.
//! - **Sharding:** consistent-hash `table_id → node`. To scale to 10M MAU we add nodes;
//!   tables remain independent.
//! - **Persistence:** PostgreSQL (sqlx) for accounts/ledger/hand-histories, Redis Streams
//!   for the live event bus (spectators, HUD).
//!
//! Implemented in Phase 4+.

#![forbid(unsafe_code)]
