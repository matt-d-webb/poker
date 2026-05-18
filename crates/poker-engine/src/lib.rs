//! # poker-engine
//!
//! Pure, deterministic No-Limit Texas Hold'em engine.
//!
//! ## Invariants
//!
//! This crate has **no IO**, **no async**, and **no clock**. Every public function is a
//! pure transformation of inputs to outputs. Given the same inputs it must always produce
//! the same outputs — this is what makes hands replayable, the codebase testable, and
//! disputes auditable.
//!
//! `unsafe_code` is forbidden. RNG sources are injected by the caller (the server owns
//! entropy and commit-reveal; the engine just consumes a seeded RNG).
//!
//! ## Module map
//!
//! - [`card`]   — `Card`, `Rank`, `Suit`, `Deck`.
//! - [`hand`]   — 5- and 7-card hand evaluator and `HandRank`.
//! - [`state`]  — NLHE table state machine: `TableState`, `Action`, `HandEvent`.

#![forbid(unsafe_code)]

pub mod card;
pub mod hand;
pub mod state;

pub use crate::card::{Card, Deck, Rank, Suit};
pub use crate::hand::{evaluate_5, evaluate_7, HandCategory, HandRank};
