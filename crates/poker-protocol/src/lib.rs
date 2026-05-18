//! # poker-protocol
//!
//! Wire types shared between `poker-client` and `poker-server`.
//!
//! ## Wire format
//!
//! Every frame is `u16 version || postcard(message)`. Postcard is a compact, schema-stable
//! binary format that round-trips with `serde`. The leading version `u16` lets us evolve
//! the protocol without breaking older clients — receivers reject versions they don't
//! support before parsing the body.
//!
//! Implemented in Phase 3.

#![forbid(unsafe_code)]

/// Current protocol version. Bumped on every breaking change to message shapes.
pub const PROTOCOL_VERSION: u16 = 1;
