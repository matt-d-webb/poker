//! # poker-bot
//!
//! Simulated NLHE players. Connect to a `poker-server` like any other client,
//! observe events, pick actions via a pluggable [`Strategy`].
//!
//! ## Design
//!
//! - [`TableSnapshot`] is a strategy-oriented mirror of the visible table state
//!   that the runner maintains from incoming [`poker_protocol::ServerMsg`]s.
//!   It exposes only what a *legal* player could see (no opponents' hole cards
//!   until showdown).
//! - [`Strategy`] is a sync trait: take a snapshot reference, return an
//!   [`poker_engine::state::Action`]. Strategies are deterministic given a
//!   snapshot + their own RNG state; this makes them easy to reason about and
//!   unit-test.
//! - [`run_bot`] is the async runner: TLS+WS handshake, Hello, JoinTable,
//!   then a read loop that updates the snapshot and dispatches to the strategy
//!   on `ActionRequired`.
//!
//! ## Strategies
//!
//! See [`strategy`] for built-in ones (`AlwaysFold`, `AlwaysCall`, `Random`,
//! `Aggressive`, `AllInMonkey`) and [`Strategy`] for writing your own. The
//! `spawn` example binary fires up an arbitrary mix on the command line.

#![forbid(unsafe_code)]

pub mod runner;
pub mod snapshot;
pub mod strategy;
pub mod tls;

pub use runner::{run_bot, BotError};
pub use snapshot::TableSnapshot;
pub use strategy::{
    parse_strategy_name, Aggressive, AllInMonkey, AlwaysCall, AlwaysFold, Random, Strategy,
};
