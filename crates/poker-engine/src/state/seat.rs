//! Seats and players at a table.
//!
//! A *seat* is a position at the table during a hand. A *player* is the persistent
//! identity behind a seat (account on the server). One player occupies one seat per
//! hand; the engine doesn't care about player-level concerns (handles, accounts) —
//! it just uses [`PlayerId`] as an opaque identifier so the server can correlate
//! events back to the right account.

use serde::{Deserialize, Serialize};

use crate::card::Card;
use crate::state::types::Chips;

/// Opaque player identifier. Allocated by the server; the engine never inspects it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PlayerId(pub u64);

/// Seat position at the table, `0..=8` for 2-9 max tables.
///
/// Seat numbers correspond to physical positions and **do not rotate** between hands.
/// The dealer button rotates; seat IDs stay put.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SeatId(pub u8);

impl SeatId {
    /// Inner `u8` value, for printing or indexing.
    #[inline]
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self.0
    }
}

/// Status of a seat during a hand.
///
/// Transitions are one-way within a hand: `Active → Folded` or `Active → AllIn`.
/// Status resets to `Active` at the start of the next hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SeatStatus {
    /// In the hand and able to act when it's their turn.
    Active,
    /// Folded — out of the hand, cannot win any pot.
    Folded,
    /// All in — committed their entire stack. Cannot act further but is still in
    /// the hand and eligible for the main pot (and any side pots up to their level).
    AllIn,
}

/// What the caller passes to [`crate::state::TableState::new`] for each seat.
///
/// The engine validates these (unique seat IDs, non-zero stacks, etc.) and turns
/// them into internal [`Seat`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewSeat {
    /// Position at the table.
    pub id: SeatId,
    /// Player occupying the seat.
    pub player_id: PlayerId,
    /// Starting stack in chips.
    pub stack: Chips,
}

/// Internal seat state during a hand.
///
/// Public fields by design — the engine is pure and the state is the API. Callers
/// (server, tests, replay tools) read seats freely; only the engine's `apply` methods
/// mutate them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seat {
    /// Position at the table.
    pub id: SeatId,
    /// Player occupying the seat.
    pub player_id: PlayerId,
    /// Remaining stack — money in front of the player, not yet in the pot.
    pub stack: Chips,
    /// Hole cards once dealt. `None` before the deal, `Some([c1, c2])` afterwards.
    pub hole_cards: Option<[Card; 2]>,
    /// Status this hand.
    pub status: SeatStatus,
    /// Chips this seat has put forward on the *current* street. Resets to 0 between streets.
    pub committed_this_street: Chips,
    /// Chips this seat has put forward this *whole hand*. Used for side-pot calculation.
    pub committed_this_hand: Chips,
}

impl Seat {
    /// `true` if the seat can still take voluntary actions (i.e. is `Active`).
    /// All-in and folded seats cannot act.
    #[inline]
    #[must_use]
    pub const fn can_act(&self) -> bool {
        matches!(self.status, SeatStatus::Active)
    }

    /// `true` if the seat is still in the hand (could win something). Active and
    /// all-in seats are "in", folded are not.
    #[inline]
    #[must_use]
    pub const fn in_hand(&self) -> bool {
        matches!(self.status, SeatStatus::Active | SeatStatus::AllIn)
    }
}
