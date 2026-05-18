//! Action, event, and error types for the state machine.
//!
//! These are the "wire" types that flow into and out of [`crate::state::TableState`]'s
//! `apply` method. The server uses the same types to serialize over the network.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::card::Card;
use crate::hand::HandRank;
use crate::state::seat::{PlayerId, SeatId};

/// Chip count. `u64` gives us range up to 18 quintillion — far beyond any play-money
/// stake we'd ever see, with headroom for tournament chip stacks that inflate over time.
pub type Chips = u64;

/// Blinds (and ante, if/when we add one) for this table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stakes {
    /// Small blind size.
    pub small_blind: Chips,
    /// Big blind size. Must be ≥ small blind.
    pub big_blind: Chips,
}

impl Stakes {
    /// Minimum legal opening raise size, equal to one big blind.
    #[inline]
    #[must_use]
    pub const fn min_open_raise(&self) -> Chips {
        self.big_blind
    }
}

/// Which betting round the table is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Street {
    /// Before any cards are dealt. Set by `TableState::new`; leaves once `start_hand` runs.
    PreDeal,
    /// Hole cards dealt; first betting round.
    Preflop,
    /// 3 community cards out; second betting round.
    Flop,
    /// 4 community cards out; third betting round.
    Turn,
    /// 5 community cards out; fourth and final betting round.
    River,
    /// All betting done; pot is being awarded (or already awarded).
    Showdown,
    /// Hand is over. The next call to `start_hand` begins a new hand.
    Complete,
}

/// What a player can do when it's their turn.
///
/// `Raise(to)` and `Bet(amount)` are denominated **in total chips put forward on this
/// street**, not as "additional chips above the current bet". That convention matches
/// what real poker tables say ("raise to 200") and avoids ambiguity around min-raise
/// sizing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// Give up the hand. The player commits no further chips this hand.
    Fold,
    /// Match the current bet of 0 — only legal when no one has bet this street.
    Check,
    /// Match the current bet. Capped at the player's remaining stack (becomes an all-in
    /// if the stack is short).
    Call,
    /// Open a betting round with the given **total** street commitment. Only legal when
    /// no one has bet this street.
    Bet(Chips),
    /// Raise the current bet to the given **total** street commitment.
    Raise(Chips),
    /// Put the entire remaining stack in. Always legal when the seat can act.
    AllIn,
}

/// Action after the engine has resolved it against the current state (clamped to stack
/// size, etc.). This is what appears in [`HandEvent::PlayerActed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolvedAction {
    /// Folded.
    Fold,
    /// Checked.
    Check,
    /// Called for the given amount of chips moved from stack to pot this street.
    Call {
        /// Chips moved from stack to pot.
        amount: Chips,
    },
    /// Opened a betting round at the given total street commitment.
    Bet {
        /// New total street commitment for this seat.
        to: Chips,
    },
    /// Raised to the given total street commitment.
    Raise {
        /// New total street commitment for this seat (the bet to match).
        to: Chips,
        /// `to - previous current_bet`. Used to enforce subsequent min-raises.
        raise_size: Chips,
    },
    /// Went all-in for the given total street commitment.
    AllIn {
        /// New total street commitment for this seat (= prior + remaining stack).
        to: Chips,
    },
}

/// Events emitted while applying actions. The event log is the authoritative history
/// of the hand — replaying events reproduces every state transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HandEvent {
    /// Hand setup: who's at the table, button position, and the RNG commit.
    HandStarted {
        /// Monotonic hand identifier within this table.
        hand_id: u64,
        /// Seat with the dealer button.
        button: SeatId,
        /// Players in the hand, by seat.
        seats: Vec<(SeatId, PlayerId, Chips)>,
        /// `blake3(seed)`. Published *before* the deal so the seed cannot be retrofitted.
        commit: [u8; 32],
    },
    /// Small blind posted.
    SmallBlindPosted {
        /// Seat that posted.
        seat: SeatId,
        /// Chips moved into the pot. Smaller than `Stakes::small_blind` only if the
        /// seat couldn't cover the full blind (auto all-in for the short amount).
        amount: Chips,
    },
    /// Big blind posted.
    BigBlindPosted {
        /// Seat that posted.
        seat: SeatId,
        /// Chips moved into the pot. Smaller than `Stakes::big_blind` only on a short
        /// stack.
        amount: Chips,
    },
    /// Hole cards dealt. Cards are *not* in this event (they're private per seat); the
    /// server delivers them to each player out-of-band. This event marks the deal
    /// completing so observers know hole cards are now set.
    HoleCardsDealt,
    /// A player acted.
    PlayerActed {
        /// Seat that acted.
        seat: SeatId,
        /// The action, after engine resolution.
        action: ResolvedAction,
        /// Their stack remaining after the action.
        remaining_stack: Chips,
    },
    /// A card was burned (audit-trail only).
    Burned {
        /// The burned card.
        card: Card,
    },
    /// Flop dealt.
    FlopDealt([Card; 3]),
    /// Turn dealt.
    TurnDealt(Card),
    /// River dealt.
    RiverDealt(Card),
    /// Showdown: hands are revealed.
    Showdown {
        /// Seats that reached showdown, with their hole cards and best 5-card rank.
        seats: Vec<(SeatId, [Card; 2], HandRank)>,
    },
    /// Pot(s) awarded. Each entry is `(seat, amount, pot_label)` where `pot_label` is
    /// `"main"`, `"side 1"`, … for human-readable audit.
    PotAwarded {
        /// Distribution from this hand's pots to winners.
        distributions: Vec<(SeatId, Chips, String)>,
    },
    /// Hand complete; RNG seed revealed so observers can verify the deal.
    HandComplete {
        /// The seed used to shuffle the deck. `blake3(seed)` must equal the commit.
        seed: [u8; 32],
    },
}

// ====================================================================================
// Errors
// ====================================================================================

/// Errors when constructing a [`crate::state::TableState`] via `TableState::new`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NewTableError {
    /// Need at least 2 seats, no more than 9.
    #[error("table needs 2..=9 seats, got {0}")]
    BadSeatCount(usize),
    /// Two seats reused the same `SeatId`.
    #[error("duplicate seat id {0:?}")]
    DuplicateSeatId(SeatId),
    /// Two seats reused the same `PlayerId`.
    #[error("duplicate player id {0:?}")]
    DuplicatePlayerId(PlayerId),
    /// `big_blind` < `small_blind`, which makes no sense.
    #[error("big blind ({bb}) must be ≥ small blind ({sb})")]
    BadStakes {
        /// Reported small blind.
        sb: Chips,
        /// Reported big blind.
        bb: Chips,
    },
    /// A seat had zero chips at construction.
    #[error("seat {0:?} starts with zero chips")]
    ZeroStack(SeatId),
    /// `button` is not one of the configured seats.
    #[error("button seat {0:?} is not at the table")]
    ButtonNotAtTable(SeatId),
}

/// Errors when starting a hand via `TableState::start_hand`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StartHandError {
    /// Tried to start a hand while one is already in progress.
    #[error("a hand is already in progress on this table")]
    HandAlreadyInProgress,
    /// Fewer than 2 seats have chips. Can't deal a hand.
    #[error("need at least 2 seats with chips, got {0}")]
    NotEnoughChippedSeats(usize),
}

/// Errors when applying an action via `TableState::apply`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ActionError {
    /// Called `apply` when no hand was in progress.
    #[error("no hand in progress")]
    NoHandInProgress,
    /// Called `apply` during a non-betting street (showdown / dealing).
    #[error("not a betting street: {0:?}")]
    NotBettingStreet(Street),
    /// Tried to act on the wrong seat's turn.
    #[error("not seat's turn (expected {expected:?})")]
    NotYourTurn {
        /// The seat the engine expected to act.
        expected: SeatId,
    },
    /// The acting seat folded, went all-in, or otherwise can't act.
    #[error("seat cannot act (status not Active)")]
    SeatCannotAct,
    /// `Check` was attempted while facing a bet.
    #[error("cannot check facing a bet of {current_bet}")]
    CannotCheckFacingBet {
        /// The bet that's been made on this street.
        current_bet: Chips,
    },
    /// `Bet` was attempted when there's already a bet on this street; should be `Raise`.
    #[error("cannot bet facing a bet of {current_bet}; use Raise")]
    CannotBetFacingBet {
        /// The bet that's been made on this street.
        current_bet: Chips,
    },
    /// `Raise` was attempted with no prior bet on this street; should be `Bet`.
    #[error("cannot raise with no prior bet; use Bet")]
    CannotRaiseWithNoBet,
    /// Opening bet was below the big blind minimum.
    #[error("bet {requested} below minimum {min}")]
    BetTooSmall {
        /// Requested street commitment.
        requested: Chips,
        /// Minimum legal commitment (typically the big blind).
        min: Chips,
    },
    /// Raise was below the min-raise threshold and the seat had enough chips to make
    /// it legally — so it's a hard error, not an auto-all-in.
    #[error("raise to {requested} below minimum raise to {min}")]
    RaiseTooSmall {
        /// Requested total street commitment.
        requested: Chips,
        /// Minimum legal total.
        min: Chips,
    },
    /// Tried to bet or raise more than the stack covers.
    #[error("not enough chips: {requested} requested, {available} available")]
    InsufficientStack {
        /// Amount the seat tried to put in.
        requested: Chips,
        /// What they actually had.
        available: Chips,
    },
}
