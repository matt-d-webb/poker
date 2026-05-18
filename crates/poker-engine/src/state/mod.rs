//! NLHE table state machine.
//!
//! The engine drives a single hand of No-Limit Texas Hold'em from the post-of-blinds
//! through to the awarding of pots, deterministically: given a starting [`TableState`],
//! a `[u8; 32]` seed, and an ordered list of player [`Action`]s, every replay produces
//! identical state and identical [`HandEvent`]s.
//!
//! ## API shape
//!
//! ```ignore
//! let table = TableState::new(seats, stakes, button)?;
//! let (table, events) = table.start_hand(seed)?;
//! let (table, events) = table.apply(Action::Call)?;
//! // ... continue until table.is_complete() ...
//! ```
//!
//! Every state transition takes `self` by value and returns a new `TableState`. There is
//! no interior mutability and no shared state — this is what makes hands replayable and
//! the server's actor-per-table model safe by construction.
//!
//! ## Submodules
//!
//! - [`types`]   — `Action`, `Stakes`, `Street`, `HandEvent`, error enums.
//! - [`seat`]    — `Seat`, `SeatId`, `SeatStatus`, `NewSeat`, `PlayerId`.
//! - [`shuffle`] — seeded shuffle: `(deck, seed) → permutation`.
//! - [`pot`]     — side-pot computation at showdown.
//! - [`table`]   — `TableState` and the state-machine logic.

pub mod pot;
pub mod seat;
pub mod shuffle;
pub mod table;
pub mod types;

pub use self::{
    pot::Pot,
    seat::{NewSeat, PlayerId, Seat, SeatId, SeatStatus},
    shuffle::{commit_seed, shuffled_deck, Seed},
    table::TableState,
    types::{
        Action, ActionError, Chips, HandEvent, NewTableError, ResolvedAction, Stakes,
        StartHandError, Street,
    },
};
