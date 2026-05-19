//! `TableSnapshot`: the strategy-oriented view of what the bot has been told.
//!
//! Maintained by the runner from incoming `ServerMsg`/`HandEvent`s. Strategies
//! read this; they never see raw protocol messages.
//!
//! Compared to the engine's `TableState` this snapshot is intentionally
//! limited to information a *legal* player would see — no opponents' hole
//! cards until showdown, no internal RNG state, no upcoming-card preview.

// `apply_event` is one big linear switch on event type — splitting helpers
// would obscure the per-event semantics. Same rationale for the
// `match_same_arms` exceptions (some events legitimately share handling
// but we keep them enumerated for protocol-coverage clarity).
#![allow(clippy::too_many_lines, clippy::match_same_arms)]

use std::collections::HashMap;

use poker_engine::card::Card;
use poker_engine::state::{HandEvent, PlayerId, ResolvedAction, SeatId};

/// What this bot is allowed to know about each seat at the table.
#[derive(Debug, Clone, Default)]
pub struct SeatInfo {
    /// Player identity at this seat.
    pub player_id: Option<PlayerId>,
    /// Current visible stack.
    pub stack: u64,
    /// `true` after this seat folded the current hand.
    pub folded: bool,
    /// `true` once this seat has gone all-in.
    pub all_in: bool,
    /// Chips this seat has committed on the current street so far.
    pub committed_this_street: u64,
}

/// Strategy-facing view of the table. Cheap to clone since it's small.
#[derive(Debug, Clone, Default)]
pub struct TableSnapshot {
    /// Our own seat at this table, set on the first `Seated` message.
    pub my_seat: Option<SeatId>,
    /// Our player id, set on `Welcome`.
    pub my_player_id: Option<PlayerId>,
    /// Current hand identifier, if a hand is in progress.
    pub hand_id: Option<u64>,
    /// Our hole cards for the current hand (`None` between hands or before deal).
    pub my_hole_cards: Option<[Card; 2]>,
    /// Community cards dealt so far in the current hand.
    pub board: Vec<Card>,
    /// Running estimate of the pot (sum of all `committed_this_hand`). Updated
    /// from blind posts and `PlayerActed` events; reset at hand start.
    pub pot: u64,
    /// Highest commitment seen on the current street (the bet to match).
    pub current_bet: u64,
    /// Size of the last bet or raise increment. Used for min-raise sizing.
    pub last_raise: u64,
    /// Big blind for this table. Inferred from the first `BigBlindPosted`.
    pub big_blind: u64,
    /// Per-seat visible state.
    pub seats: HashMap<SeatId, SeatInfo>,
}

impl TableSnapshot {
    /// Construct an empty snapshot. The runner fills it from server messages.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set our own player id (called on `Welcome`).
    pub fn set_player_id(&mut self, p: PlayerId) {
        self.my_player_id = Some(p);
    }

    /// Set our own seat (called on `Seated`).
    pub fn set_my_seat(&mut self, s: SeatId) {
        self.my_seat = Some(s);
    }

    /// Set our hole cards (called on the private `HoleCards` message).
    pub fn set_hole_cards(&mut self, cards: [Card; 2]) {
        self.my_hole_cards = Some(cards);
    }

    /// Our own seat info, if we've been seated.
    #[must_use]
    pub fn me(&self) -> Option<&SeatInfo> {
        self.my_seat.and_then(|s| self.seats.get(&s))
    }

    /// How much do we still owe to call?
    #[must_use]
    pub fn to_call(&self) -> u64 {
        let mine = self.me().map_or(0, |s| s.committed_this_street);
        self.current_bet.saturating_sub(mine)
    }

    /// Minimum legal raise *to* value (engine rule: `current_bet + last_raise`).
    #[must_use]
    pub fn min_raise_to(&self) -> u64 {
        self.current_bet + self.last_raise.max(self.big_blind)
    }

    /// Update from a public `HandEvent`. Returns `true` if a hand started.
    pub fn apply_event(&mut self, ev: &HandEvent) {
        match ev {
            HandEvent::HandStarted { hand_id, seats, button: _, commit: _ } => {
                self.hand_id = Some(*hand_id);
                self.board.clear();
                self.pot = 0;
                self.current_bet = 0;
                self.last_raise = 0;
                self.my_hole_cards = None;
                // Rebuild seats from the started-hand payload (which carries
                // the authoritative stacks at hand start).
                self.seats.clear();
                for (seat_id, player_id, stack) in seats {
                    self.seats.insert(
                        *seat_id,
                        SeatInfo {
                            player_id: Some(*player_id),
                            stack: *stack,
                            folded: false,
                            all_in: false,
                            committed_this_street: 0,
                        },
                    );
                }
            }
            HandEvent::SmallBlindPosted { seat, amount } => {
                if let Some(s) = self.seats.get_mut(seat) {
                    s.stack = s.stack.saturating_sub(*amount);
                    s.committed_this_street = s.committed_this_street.saturating_add(*amount);
                }
                self.pot = self.pot.saturating_add(*amount);
            }
            HandEvent::BigBlindPosted { seat, amount } => {
                if let Some(s) = self.seats.get_mut(seat) {
                    s.stack = s.stack.saturating_sub(*amount);
                    s.committed_this_street = s.committed_this_street.saturating_add(*amount);
                }
                self.pot = self.pot.saturating_add(*amount);
                if self.big_blind == 0 {
                    self.big_blind = *amount;
                }
                // Preflop bet to match is the BB; min-raise increment is the BB.
                self.current_bet = self.current_bet.max(*amount);
                self.last_raise = self.last_raise.max(*amount);
            }
            HandEvent::HoleCardsDealt => { /* private cards arrive separately */ }
            HandEvent::PlayerActed { seat, action, remaining_stack } => {
                let prev_committed = self.seats.get(seat).map_or(0, |s| s.committed_this_street);
                let new_committed = match action {
                    ResolvedAction::Fold | ResolvedAction::Check => prev_committed,
                    ResolvedAction::Call { amount } => prev_committed + amount,
                    ResolvedAction::Bet { to }
                    | ResolvedAction::Raise { to, .. }
                    | ResolvedAction::AllIn { to } => *to,
                };
                let delta = new_committed - prev_committed;
                self.pot = self.pot.saturating_add(delta);
                if let Some(s) = self.seats.get_mut(seat) {
                    s.stack = *remaining_stack;
                    s.committed_this_street = new_committed;
                    if matches!(action, ResolvedAction::Fold) {
                        s.folded = true;
                    }
                    if *remaining_stack == 0 && !s.folded {
                        s.all_in = true;
                    }
                }
                // Update current_bet / last_raise when a bet/raise/all-in
                // bumps the price to call.
                match action {
                    ResolvedAction::Bet { to } => {
                        self.last_raise = *to;
                        self.current_bet = *to;
                    }
                    ResolvedAction::Raise { to, raise_size } => {
                        self.last_raise = *raise_size;
                        self.current_bet = *to;
                    }
                    ResolvedAction::AllIn { to } if *to > self.current_bet => {
                        let raise_size = *to - self.current_bet;
                        if raise_size >= self.last_raise {
                            self.last_raise = raise_size;
                        }
                        self.current_bet = *to;
                    }
                    _ => {}
                }
            }
            HandEvent::Burned { .. } => {}
            HandEvent::FlopDealt(cs) => {
                self.board.extend_from_slice(cs);
                self.reset_street();
            }
            HandEvent::TurnDealt(c) => {
                self.board.push(*c);
                self.reset_street();
            }
            HandEvent::RiverDealt(c) => {
                self.board.push(*c);
                self.reset_street();
            }
            HandEvent::Showdown { .. } => { /* nothing to update for play */ }
            HandEvent::PotAwarded { distributions } => {
                for (seat, amount, _label) in distributions {
                    if let Some(s) = self.seats.get_mut(seat) {
                        s.stack = s.stack.saturating_add(*amount);
                    }
                }
                self.pot = 0;
            }
            HandEvent::HandComplete { .. } => {
                self.hand_id = None;
                self.my_hole_cards = None;
            }
        }
    }

    fn reset_street(&mut self) {
        self.current_bet = 0;
        self.last_raise = self.big_blind;
        for s in self.seats.values_mut() {
            s.committed_this_street = 0;
        }
    }
}

// ====================================================================================
// Tests
// ====================================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use poker_engine::state::ResolvedAction;

    use super::*;

    fn pid(n: u64) -> PlayerId {
        PlayerId(n)
    }
    fn sid(n: u8) -> SeatId {
        SeatId(n)
    }

    #[test]
    fn hand_started_initialises_seats_and_resets_pot() {
        let mut s = TableSnapshot::new();
        s.pot = 999; // stale leftover
        s.apply_event(&HandEvent::HandStarted {
            hand_id: 5,
            button: sid(0),
            seats: vec![(sid(0), pid(100), 1000), (sid(1), pid(101), 800)],
            commit: [0u8; 32],
        });
        assert_eq!(s.hand_id, Some(5));
        assert_eq!(s.pot, 0);
        assert_eq!(s.seats.len(), 2);
        assert_eq!(s.seats[&sid(0)].stack, 1000);
        assert_eq!(s.seats[&sid(1)].stack, 800);
    }

    #[test]
    fn blinds_track_pot_and_current_bet() {
        let mut s = TableSnapshot::new();
        s.apply_event(&HandEvent::HandStarted {
            hand_id: 1,
            button: sid(0),
            seats: vec![
                (sid(0), pid(100), 1000),
                (sid(1), pid(101), 1000),
                (sid(2), pid(102), 1000),
            ],
            commit: [0u8; 32],
        });
        s.apply_event(&HandEvent::SmallBlindPosted { seat: sid(1), amount: 10 });
        s.apply_event(&HandEvent::BigBlindPosted { seat: sid(2), amount: 20 });
        assert_eq!(s.pot, 30);
        assert_eq!(s.current_bet, 20);
        assert_eq!(s.big_blind, 20);
        // SB seat should reflect the blind.
        assert_eq!(s.seats[&sid(1)].stack, 990);
        assert_eq!(s.seats[&sid(1)].committed_this_street, 10);
    }

    #[test]
    fn player_acted_updates_committed_and_current_bet() {
        let mut s = TableSnapshot::new();
        s.apply_event(&HandEvent::HandStarted {
            hand_id: 1,
            button: sid(0),
            seats: vec![
                (sid(0), pid(100), 1000),
                (sid(1), pid(101), 1000),
                (sid(2), pid(102), 1000),
            ],
            commit: [0u8; 32],
        });
        s.apply_event(&HandEvent::SmallBlindPosted { seat: sid(1), amount: 10 });
        s.apply_event(&HandEvent::BigBlindPosted { seat: sid(2), amount: 20 });
        s.apply_event(&HandEvent::PlayerActed {
            seat: sid(0),
            action: ResolvedAction::Raise { to: 60, raise_size: 40 },
            remaining_stack: 940,
        });
        assert_eq!(s.current_bet, 60);
        assert_eq!(s.last_raise, 40);
        assert_eq!(s.pot, 90); // 10 + 20 + 60
        assert_eq!(s.seats[&sid(0)].committed_this_street, 60);
        assert_eq!(s.seats[&sid(0)].stack, 940);
    }

    #[test]
    fn flop_resets_per_street_state() {
        let mut s = TableSnapshot::new();
        s.apply_event(&HandEvent::HandStarted {
            hand_id: 1,
            button: sid(0),
            seats: vec![(sid(0), pid(100), 1000), (sid(1), pid(101), 1000)],
            commit: [0u8; 32],
        });
        s.apply_event(&HandEvent::BigBlindPosted { seat: sid(1), amount: 20 });
        let card = poker_engine::card::Card::new(
            poker_engine::card::Rank::Ace,
            poker_engine::card::Suit::Hearts,
        );
        s.apply_event(&HandEvent::FlopDealt([card, card, card]));
        assert_eq!(s.current_bet, 0);
        assert!(s.seats.values().all(|x| x.committed_this_street == 0));
    }

    #[test]
    fn to_call_reflects_my_commitment() {
        let mut s = TableSnapshot::new();
        s.apply_event(&HandEvent::HandStarted {
            hand_id: 1,
            button: sid(0),
            seats: vec![(sid(0), pid(100), 1000), (sid(1), pid(101), 1000)],
            commit: [0u8; 32],
        });
        s.apply_event(&HandEvent::SmallBlindPosted { seat: sid(0), amount: 10 });
        s.apply_event(&HandEvent::BigBlindPosted { seat: sid(1), amount: 20 });
        s.set_my_seat(sid(0));
        // We're the SB with 10 committed; bet to match is 20. Need 10 more.
        assert_eq!(s.to_call(), 10);
    }
}
