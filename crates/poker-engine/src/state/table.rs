//! `TableState` and the NLHE state-machine logic.
//!
//! This module is the heart of the engine. Every state transition is a method that
//! takes `self` by value and returns `(Self, Vec<HandEvent>)`. There is no interior
//! mutability and no shared state.
//!
//! Sections:
//! 1. Type definition + private helpers
//! 2. `TableState::new` — table construction with validation
//! 3. `start_hand` — post blinds, deal hole cards, set first-to-act
//! 4. `apply` — validate, resolve, and apply a player action
//! 5. Street progression — end-of-street detection, burns, board cards
//! 6. Showdown — pot resolution, winner determination
//!
//! ## Lint policy
//!
//! This module uses `.expect("…")` liberally for *engine-internal invariants* — e.g.
//! "the SeatId we just looked up exists" or "the deck has at least one card left after
//! a 52-card shuffle has 17 cards consumed". These are not user-input cases; if any of
//! them ever panic, the engine has a bug and crashing loudly with a documented
//! invariant string is the correct response. We allow `expect_used` / `unwrap_used`
//! here on that basis. The boundary methods (`new`, `start_hand`, `apply`) all return
//! `Result`s for user-input cases.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::HashSet;

use crate::card::Card;
use crate::hand::evaluate_7;
use crate::state::pot::Pot;
use crate::state::seat::{NewSeat, PlayerId, Seat, SeatId, SeatStatus};
use crate::state::shuffle::{commit_seed, shuffled_deck, Seed};
use crate::state::types::{
    ActionError, Chips, HandEvent, NewTableError, ResolvedAction, Stakes, StartHandError, Street,
};
use crate::state::Action;

// ====================================================================================
// 1. Type definition
// ====================================================================================

/// Authoritative state of a single NLHE table.
///
/// Construct with [`TableState::new`], start hands with [`Self::start_hand`], advance
/// hands with [`Self::apply`]. Fields are public so callers (tests, replay tools, the
/// server's view rendering) can read freely, but only the methods on this type are
/// allowed to *mutate* a table — and they always do so by returning a new `Self`.
#[derive(Debug, Clone)]
pub struct TableState {
    /// Stakes (blinds) for this table.
    pub stakes: Stakes,
    /// Monotonically increasing hand counter, used as `hand_id` in events.
    pub hand_id: u64,
    /// Dealer button position. Rotates to the next chipped seat after each completed hand.
    pub button: SeatId,
    /// All seats at the table.
    pub seats: Vec<Seat>,
    /// Current street.
    pub street: Street,
    /// Community cards dealt so far (0, 3, 4, or 5).
    pub board: Vec<Card>,
    /// Highest commitment on the current street (the bet to match). 0 = no bet.
    pub current_bet: Chips,
    /// Size of the last bet/raise increment. Used to enforce min-raise.
    pub last_raise: Chips,
    /// Seat whose turn it is, or `None` between betting rounds / after the hand ends.
    pub to_act: Option<SeatId>,

    // --- Private fields used by the state machine itself ---
    /// Cards remaining in the deck after dealing hole cards & community cards.
    pub(crate) deck: Vec<Card>,
    /// Cards burned this hand (audit only).
    pub(crate) burned: Vec<Card>,
    /// Set once the BB has had a chance to act on preflop; used to know when the round
    /// can close to-the-bb on a call-around.
    pub(crate) bb_has_acted_preflop: bool,
    /// Seat that last opened or raised. None if no aggression on the current street.
    pub(crate) last_aggressor: Option<SeatId>,
    /// `commit = blake3(seed)` for the in-progress hand. `[0; 32]` when no hand running.
    pub(crate) hand_commit: [u8; 32],
    /// Seed for the in-progress hand (kept private until showdown reveal).
    pub(crate) hand_seed: Option<Seed>,
    /// Seats that have already had a chance to act on the current street. Resets each
    /// street. Used to detect end-of-round.
    pub(crate) acted_this_street: HashSet<SeatId>,
}

// ====================================================================================
// 2. Construction
// ====================================================================================

impl TableState {
    /// Construct a new table.
    ///
    /// Validates seat IDs, player IDs, stack sizes, blinds, and button placement.
    /// The table starts at `Street::PreDeal` — call [`Self::start_hand`] to deal a hand.
    pub fn new(seats: Vec<NewSeat>, stakes: Stakes, button: SeatId) -> Result<Self, NewTableError> {
        if !(2..=9).contains(&seats.len()) {
            return Err(NewTableError::BadSeatCount(seats.len()));
        }
        if stakes.big_blind < stakes.small_blind {
            return Err(NewTableError::BadStakes { sb: stakes.small_blind, bb: stakes.big_blind });
        }
        let mut seen_seats: HashSet<SeatId> = HashSet::new();
        let mut seen_players: HashSet<PlayerId> = HashSet::new();
        for s in &seats {
            if !seen_seats.insert(s.id) {
                return Err(NewTableError::DuplicateSeatId(s.id));
            }
            if !seen_players.insert(s.player_id) {
                return Err(NewTableError::DuplicatePlayerId(s.player_id));
            }
            if s.stack == 0 {
                return Err(NewTableError::ZeroStack(s.id));
            }
        }
        if !seen_seats.contains(&button) {
            return Err(NewTableError::ButtonNotAtTable(button));
        }
        let internal_seats = seats
            .into_iter()
            .map(|s| Seat {
                id: s.id,
                player_id: s.player_id,
                stack: s.stack,
                hole_cards: None,
                status: SeatStatus::Active,
                committed_this_street: 0,
                committed_this_hand: 0,
            })
            .collect();
        Ok(Self {
            stakes,
            hand_id: 0,
            button,
            seats: internal_seats,
            street: Street::PreDeal,
            board: Vec::new(),
            current_bet: 0,
            last_raise: 0,
            to_act: None,
            deck: Vec::new(),
            burned: Vec::new(),
            bb_has_acted_preflop: false,
            last_aggressor: None,
            hand_commit: [0u8; 32],
            hand_seed: None,
            acted_this_street: HashSet::new(),
        })
    }

    /// `true` if a hand is in progress.
    #[must_use]
    pub fn hand_in_progress(&self) -> bool {
        !matches!(self.street, Street::PreDeal | Street::Complete)
    }

    /// Total chips in the pot, summed across every seat's `committed_this_hand`.
    #[must_use]
    pub fn pot_total(&self) -> Chips {
        self.seats.iter().map(|s| s.committed_this_hand).sum()
    }

    /// Look up a seat by id.
    #[must_use]
    pub fn seat(&self, id: SeatId) -> Option<&Seat> {
        self.seats.iter().find(|s| s.id == id)
    }
}

// ====================================================================================
// 3. start_hand
// ====================================================================================

impl TableState {
    /// Start a new hand using the given RNG seed.
    ///
    /// Posts blinds, deals two hole cards to each seat with chips, and sets `to_act`
    /// to the first-to-act preflop position. Emits the `HandStarted`,
    /// `SmallBlindPosted`, `BigBlindPosted`, and `HoleCardsDealt` events.
    pub fn start_hand(mut self, seed: Seed) -> Result<(Self, Vec<HandEvent>), StartHandError> {
        if self.hand_in_progress() {
            return Err(StartHandError::HandAlreadyInProgress);
        }
        let chipped: Vec<SeatId> =
            self.seats.iter().filter(|s| s.stack > 0).map(|s| s.id).collect();
        if chipped.len() < 2 {
            return Err(StartHandError::NotEnoughChippedSeats(chipped.len()));
        }

        // Reset per-hand state.
        self.hand_id += 1;
        self.street = Street::Preflop;
        self.board.clear();
        self.burned.clear();
        self.current_bet = 0;
        self.last_raise = 0;
        self.to_act = None;
        self.bb_has_acted_preflop = false;
        self.last_aggressor = None;
        self.acted_this_street.clear();
        for seat in &mut self.seats {
            seat.hole_cards = None;
            seat.status = if seat.stack > 0 { SeatStatus::Active } else { SeatStatus::Folded };
            seat.committed_this_street = 0;
            seat.committed_this_hand = 0;
        }

        // Move button to next chipped seat if the current button has no chips.
        if !chipped.contains(&self.button) {
            self.button = next_chipped_seat(&self.seats, self.button)
                .expect("≥2 chipped seats means this advance always finds one");
        }

        // Set up shuffle.
        self.hand_commit = commit_seed(&seed);
        self.hand_seed = Some(seed);
        self.deck = shuffled_deck(&seed);

        let mut events = Vec::new();
        events.push(HandEvent::HandStarted {
            hand_id: self.hand_id,
            button: self.button,
            seats: self
                .seats
                .iter()
                .filter(|s| s.in_hand())
                .map(|s| (s.id, s.player_id, s.stack))
                .collect(),
            commit: self.hand_commit,
        });

        // Post blinds.
        let (sb_seat, bb_seat) = blind_positions(&self.seats, self.button);
        let sb_amount = self.post_blind(sb_seat, self.stakes.small_blind);
        events.push(HandEvent::SmallBlindPosted { seat: sb_seat, amount: sb_amount });
        let bb_amount = self.post_blind(bb_seat, self.stakes.big_blind);
        events.push(HandEvent::BigBlindPosted { seat: bb_seat, amount: bb_amount });

        // The "bet to match" preflop is the big blind. Min-raise = BB.
        self.current_bet = self.stakes.big_blind;
        self.last_raise = self.stakes.big_blind;
        self.last_aggressor = Some(bb_seat);

        // Deal hole cards (2 per active seat, in standard one-at-a-time-around order
        // starting with SB. The order is observable only at audit time so we just need
        // it to be deterministic — popping from the back of the shuffled deck is fine.)
        let active: Vec<SeatId> =
            self.seats.iter().filter(|s| s.status == SeatStatus::Active).map(|s| s.id).collect();
        // Round 1
        for sid in &active {
            let c = self.deck.pop().expect("52-card deck has plenty for hole cards");
            let seat = self.seat_mut(*sid);
            seat.hole_cards = Some([c, c]); // temporary, overwrite [1] next
        }
        // Round 2
        for sid in &active {
            let c = self.deck.pop().expect("52-card deck has plenty for hole cards");
            let seat = self.seat_mut(*sid);
            let cards = seat.hole_cards.as_mut().expect("set in round 1");
            cards[1] = c;
        }
        events.push(HandEvent::HoleCardsDealt);

        // Preflop first-to-act: UTG (left of BB) — or SB in heads-up.
        let first_to_act = if active.len() == 2 {
            // Heads-up preflop: button (= SB) acts first.
            sb_seat
        } else {
            next_seat_where(&self.seats, bb_seat, Seat::can_act)
                .expect("BB has at least one active seat after it")
        };
        self.to_act = Some(first_to_act);

        Ok((self, events))
    }

    /// Post a blind. Caps at stack size (going all-in if short). Returns the actual amount posted.
    fn post_blind(&mut self, seat_id: SeatId, requested: Chips) -> Chips {
        let seat = self.seat_mut(seat_id);
        let amount = requested.min(seat.stack);
        seat.stack -= amount;
        seat.committed_this_street += amount;
        seat.committed_this_hand += amount;
        if seat.stack == 0 {
            seat.status = SeatStatus::AllIn;
        }
        amount
    }

    fn seat_mut(&mut self, id: SeatId) -> &mut Seat {
        self.seats.iter_mut().find(|s| s.id == id).expect("seat exists by SeatId invariant")
    }
}

// ====================================================================================
// 4. apply
// ====================================================================================

impl TableState {
    /// Apply a player action.
    ///
    /// Validates that there's a hand in progress, that we're on a betting street,
    /// that the action came from the seat whose turn it is, and that the action is
    /// legal in the current state (sufficient stack, min-raise satisfied, etc.).
    /// On success returns the updated state and the events emitted.
    pub fn apply(mut self, action: Action) -> Result<(Self, Vec<HandEvent>), ActionError> {
        // ------ Validate hand-in-progress and betting street ------
        if !self.hand_in_progress() {
            return Err(ActionError::NoHandInProgress);
        }
        if !matches!(self.street, Street::Preflop | Street::Flop | Street::Turn | Street::River) {
            return Err(ActionError::NotBettingStreet(self.street));
        }
        let acting = self.to_act.ok_or(ActionError::NoHandInProgress)?;
        // We must be acting on the right seat.
        let seat = self.seat(acting).ok_or(ActionError::NoHandInProgress)?;
        if !seat.can_act() {
            return Err(ActionError::SeatCannotAct);
        }

        let resolved = self.resolve_action(acting, action)?;
        self.apply_resolved(acting, resolved);

        let mut events = vec![HandEvent::PlayerActed {
            seat: acting,
            action: resolved,
            remaining_stack: self.seat(acting).expect("just acted").stack,
        }];
        self.acted_this_street.insert(acting);

        // Mark BB-acted-preflop if applicable (lets check-around close the round to BB).
        if self.street == Street::Preflop {
            let (_, bb_seat) = blind_positions(&self.seats, self.button);
            if acting == bb_seat {
                self.bb_has_acted_preflop = true;
            }
        }

        // ------ Advance turn or end street ------
        if self.only_one_remaining_in_hand() {
            // Everyone else folded — fold-win, no further betting.
            let award_events = self.award_fold_win();
            events.extend(award_events);
        } else if self.betting_round_complete() {
            let progression_events = self.advance_after_street();
            events.extend(progression_events);
        } else {
            self.to_act = self.next_to_act(acting);
        }

        Ok((self, events))
    }

    /// Resolve a raw `Action` against current state, producing the concrete `ResolvedAction`.
    /// This is where bet/raise sizing rules are enforced.
    fn resolve_action(
        &self,
        seat_id: SeatId,
        action: Action,
    ) -> Result<ResolvedAction, ActionError> {
        let seat = self.seat(seat_id).expect("validated above");
        let bet_to_match = self.current_bet.saturating_sub(seat.committed_this_street);
        match action {
            Action::Fold => Ok(ResolvedAction::Fold),
            Action::Check => {
                if bet_to_match > 0 {
                    Err(ActionError::CannotCheckFacingBet { current_bet: self.current_bet })
                } else {
                    Ok(ResolvedAction::Check)
                }
            }
            Action::Call => {
                let pay = bet_to_match.min(seat.stack);
                // If they cover, it's a normal call. If they're short, it's effectively all-in.
                Ok(ResolvedAction::Call { amount: pay })
            }
            Action::Bet(to) => {
                if self.current_bet > 0 {
                    return Err(ActionError::CannotBetFacingBet { current_bet: self.current_bet });
                }
                if to < self.stakes.min_open_raise() {
                    return Err(ActionError::BetTooSmall {
                        requested: to,
                        min: self.stakes.min_open_raise(),
                    });
                }
                if to > seat.stack + seat.committed_this_street {
                    return Err(ActionError::InsufficientStack {
                        requested: to,
                        available: seat.stack + seat.committed_this_street,
                    });
                }
                Ok(ResolvedAction::Bet { to })
            }
            Action::Raise(to) => {
                if self.current_bet == 0 {
                    return Err(ActionError::CannotRaiseWithNoBet);
                }
                let min_raise_to = self.current_bet + self.last_raise;
                if to < min_raise_to {
                    return Err(ActionError::RaiseTooSmall { requested: to, min: min_raise_to });
                }
                if to > seat.stack + seat.committed_this_street {
                    return Err(ActionError::InsufficientStack {
                        requested: to,
                        available: seat.stack + seat.committed_this_street,
                    });
                }
                let raise_size = to - self.current_bet;
                Ok(ResolvedAction::Raise { to, raise_size })
            }
            Action::AllIn => {
                let to = seat.stack + seat.committed_this_street;
                Ok(ResolvedAction::AllIn { to })
            }
        }
    }

    /// Mutate state to reflect a resolved action.
    fn apply_resolved(&mut self, seat_id: SeatId, resolved: ResolvedAction) {
        match resolved {
            ResolvedAction::Fold => {
                self.seat_mut(seat_id).status = SeatStatus::Folded;
            }
            ResolvedAction::Check => { /* no chips, no status change */ }
            ResolvedAction::Call { amount } => {
                self.move_chips_in(seat_id, amount);
            }
            ResolvedAction::Bet { to } => {
                let seat = self.seat(seat_id).expect("validated");
                let diff = to - seat.committed_this_street;
                self.move_chips_in(seat_id, diff);
                self.current_bet = to;
                self.last_raise = to;
                self.last_aggressor = Some(seat_id);
                // A new bet opens; everyone else must act again this street.
                self.acted_this_street.clear();
            }
            ResolvedAction::Raise { to, raise_size } => {
                let seat = self.seat(seat_id).expect("validated");
                let diff = to - seat.committed_this_street;
                self.move_chips_in(seat_id, diff);
                self.current_bet = to;
                self.last_raise = raise_size;
                self.last_aggressor = Some(seat_id);
                self.acted_this_street.clear();
            }
            ResolvedAction::AllIn { to } => {
                let seat = self.seat(seat_id).expect("validated");
                let diff = to - seat.committed_this_street;
                self.move_chips_in(seat_id, diff);
                if to > self.current_bet {
                    // All-in is also a raise (or open).
                    let raise_size = to - self.current_bet;
                    // Note: a "short all-in" (below min-raise) does NOT reset the min-raise
                    // for subsequent action. So we only update last_raise if it qualifies.
                    if raise_size >= self.last_raise {
                        self.last_raise = raise_size;
                        self.acted_this_street.clear();
                    }
                    self.current_bet = to;
                    self.last_aggressor = Some(seat_id);
                }
                // After all-in, seat status flips to AllIn (move_chips_in handles when stack hits 0).
            }
        }
    }

    /// Move `amount` chips from the seat's stack into the pot (just decrement stack +
    /// increment committed counters). Marks AllIn if the stack hits zero.
    fn move_chips_in(&mut self, seat_id: SeatId, amount: Chips) {
        let seat = self.seat_mut(seat_id);
        seat.stack -= amount;
        seat.committed_this_street += amount;
        seat.committed_this_hand += amount;
        if seat.stack == 0 {
            seat.status = SeatStatus::AllIn;
        }
    }

    /// Find the next seat clockwise from `from` who can still act this street.
    fn next_to_act(&self, from: SeatId) -> Option<SeatId> {
        let n = self.seats.len();
        for offset in 1..=n {
            let idx = (self.seat_index(from) + offset) % n;
            let seat = &self.seats[idx];
            if seat.can_act() {
                return Some(seat.id);
            }
        }
        None
    }

    fn seat_index(&self, id: SeatId) -> usize {
        self.seats.iter().position(|s| s.id == id).expect("validated seat id")
    }
}

// ====================================================================================
// 5. Street progression
// ====================================================================================

impl TableState {
    /// `true` if only one seat is still in the hand (everyone else folded).
    fn only_one_remaining_in_hand(&self) -> bool {
        self.seats.iter().filter(|s| s.in_hand()).count() == 1
    }

    /// `true` if the current betting round is complete.
    ///
    /// A round is complete when, among seats that can still act (Active, not AllIn /
    /// Folded), each has:
    /// - committed `current_bet` chips this street, AND
    /// - had an opportunity to act since the last bet/raise.
    ///
    /// Preflop has a quirk: a limped pot (no raises) closes only after the BB acts.
    /// We track this via `bb_has_acted_preflop`.
    fn betting_round_complete(&self) -> bool {
        let actors: Vec<&Seat> = self.seats.iter().filter(|s| s.can_act()).collect();
        if actors.is_empty() {
            return true; // everyone in hand is all-in; no more betting possible
        }
        // Every actor must have matched current_bet and have acted this street since
        // the last aggression.
        let all_matched = actors.iter().all(|s| s.committed_this_street == self.current_bet);
        let all_acted = actors.iter().all(|s| self.acted_this_street.contains(&s.id));
        if !all_matched || !all_acted {
            return false;
        }
        // Preflop limp-around: even if everyone matched the BB and "acted", the BB
        // hasn't necessarily had a chance to raise their own blind. They must act
        // before the round closes.
        if self.street == Street::Preflop && !self.bb_has_acted_preflop {
            let (_, bb_seat) = blind_positions(&self.seats, self.button);
            // If the BB folded or is all-in already (shouldn't really happen on the
            // limp-around path) the round can close.
            if let Some(bb) = self.seat(bb_seat) {
                if bb.can_act() {
                    return false;
                }
            }
        }
        true
    }

    /// Called when the betting round is complete (but the hand isn't over by fold).
    /// Resets per-street state, burns + deals community cards, advances street.
    /// Emits the corresponding events.
    fn advance_after_street(&mut self) -> Vec<HandEvent> {
        let mut events = Vec::new();

        // Reset per-street state.
        for seat in &mut self.seats {
            seat.committed_this_street = 0;
        }
        self.current_bet = 0;
        self.last_raise = self.stakes.big_blind;
        self.last_aggressor = None;
        self.acted_this_street.clear();

        // Burn + deal for the new street.
        match self.street {
            Street::Preflop => {
                let burn = self.pop_deck();
                self.burned.push(burn);
                events.push(HandEvent::Burned { card: burn });
                let f1 = self.pop_deck();
                let f2 = self.pop_deck();
                let f3 = self.pop_deck();
                self.board.extend([f1, f2, f3]);
                events.push(HandEvent::FlopDealt([f1, f2, f3]));
                self.street = Street::Flop;
            }
            Street::Flop => {
                let burn = self.pop_deck();
                self.burned.push(burn);
                events.push(HandEvent::Burned { card: burn });
                let t = self.pop_deck();
                self.board.push(t);
                events.push(HandEvent::TurnDealt(t));
                self.street = Street::Turn;
            }
            Street::Turn => {
                let burn = self.pop_deck();
                self.burned.push(burn);
                events.push(HandEvent::Burned { card: burn });
                let r = self.pop_deck();
                self.board.push(r);
                events.push(HandEvent::RiverDealt(r));
                self.street = Street::River;
            }
            Street::River => {
                self.street = Street::Showdown;
            }
            _ => {}
        }

        // If at least 2 seats can still act, set to_act to the first-to-act for the new street.
        // Otherwise (e.g. everyone went all-in mid-round) we keep dealing community cards
        // until we reach showdown — but we still go round-by-round so the events feed
        // observers the cards street-by-street.
        if self.street == Street::Showdown {
            self.to_act = None;
            events.extend(self.run_showdown());
        } else {
            let can_still_act = self.seats.iter().filter(|s| s.can_act()).count();
            if can_still_act < 2 {
                // All-in run-out: no more betting, just keep dealing.
                self.to_act = None;
                let more = self.advance_after_street();
                events.extend(more);
            } else {
                // Postflop first-to-act: nearest *Active* seat left of button (folded
                // and all-in seats are skipped).
                self.to_act = next_seat_where(&self.seats, self.button, Seat::can_act);
            }
        }

        events
    }

    fn pop_deck(&mut self) -> Card {
        self.deck.pop().expect("52-card deck always has enough for 1 burn + community cards")
    }

    /// Award the entire pot to the last seat remaining (everyone else folded).
    fn award_fold_win(&mut self) -> Vec<HandEvent> {
        let winner = self
            .seats
            .iter()
            .find(|s| s.in_hand())
            .map(|s| s.id)
            .expect("only_one_remaining_in_hand checked above");
        let pot_total = self.pot_total();
        self.seat_mut(winner).stack += pot_total;
        self.reset_pot_and_betting_state();
        self.street = Street::Complete;
        self.to_act = None;
        let mut events = vec![HandEvent::PotAwarded {
            distributions: vec![(winner, pot_total, "main".to_owned())],
        }];
        events.push(HandEvent::HandComplete {
            seed: self.hand_seed.take().expect("seed set in start_hand"),
        });
        self.advance_button_after_hand();
        events
    }
}

// ====================================================================================
// 6. Showdown
// ====================================================================================

impl TableState {
    /// Run showdown: evaluate every remaining seat's best 5-of-7, build the pot
    /// layers via [`Pot::from_contributions`], award each layer to its top hand
    /// (splitting on ties), and emit the corresponding events.
    fn run_showdown(&mut self) -> Vec<HandEvent> {
        let mut events = Vec::new();

        // Evaluate each seat still in the hand.
        let mut evaluated: Vec<(SeatId, [Card; 2], crate::hand::HandRank)> = Vec::new();
        for seat in &self.seats {
            if !seat.in_hand() {
                continue;
            }
            let hole = seat.hole_cards.expect("hole cards dealt in start_hand");
            let seven: [Card; 7] = [
                hole[0],
                hole[1],
                self.board[0],
                self.board[1],
                self.board[2],
                self.board[3],
                self.board[4],
            ];
            let rank = evaluate_7(seven);
            evaluated.push((seat.id, hole, rank));
        }
        events.push(HandEvent::Showdown { seats: evaluated.clone() });

        // Build pot layers from contributions.
        let contributions: Vec<(SeatId, Chips, bool)> =
            self.seats.iter().map(|s| (s.id, s.committed_this_hand, s.in_hand())).collect();
        let pot = Pot::from_contributions(&contributions);

        // Award each layer.
        let mut distributions: Vec<(SeatId, Chips, String)> = Vec::new();
        for layer in &pot.layers {
            // Among `layer.eligible`, find the seats with the best hand rank.
            let best_rank = evaluated
                .iter()
                .filter(|(sid, _, _)| layer.eligible.contains(sid))
                .map(|(_, _, r)| *r)
                .max()
                .expect("layer.eligible non-empty");
            let winners: Vec<SeatId> = evaluated
                .iter()
                .filter(|(sid, _, r)| layer.eligible.contains(sid) && *r == best_rank)
                .map(|(s, _, _)| *s)
                .collect();
            // Split as evenly as possible. Remainder chips ("odd chips") go to the
            // winner closest to the left of the button (standard poker rule).
            let n = winners.len() as Chips;
            let share = layer.amount / n;
            let remainder = layer.amount % n;
            // Sort winners by clockwise order from the button.
            let mut ordered = winners.clone();
            ordered.sort_by_key(|s| clockwise_distance_from(&self.seats, self.button, *s));
            for (i, w) in ordered.iter().enumerate() {
                let extra = Chips::from((i as Chips) < remainder);
                let amount = share + extra;
                distributions.push((*w, amount, layer.label.clone()));
                self.seat_mut(*w).stack += amount;
            }
        }
        events.push(HandEvent::PotAwarded { distributions });

        self.reset_pot_and_betting_state();
        self.street = Street::Complete;
        self.to_act = None;
        events.push(HandEvent::HandComplete {
            seed: self.hand_seed.take().expect("seed set in start_hand"),
        });
        self.advance_button_after_hand();

        events
    }

    /// Rotate the button to the next chipped seat for the next hand.
    fn advance_button_after_hand(&mut self) {
        if let Some(next) = next_chipped_seat(&self.seats, self.button) {
            self.button = next;
        }
    }

    /// Clear all per-hand pot/betting state. Called once the hand is awarded so a
    /// fresh `start_hand` doesn't see stale `current_bet` / `committed_*` values.
    fn reset_pot_and_betting_state(&mut self) {
        for s in &mut self.seats {
            s.committed_this_hand = 0;
            s.committed_this_street = 0;
        }
        self.current_bet = 0;
        self.last_raise = 0;
        self.last_aggressor = None;
        self.acted_this_street.clear();
    }
}

// ====================================================================================
// Helpers
// ====================================================================================

/// Find the next seat clockwise from `from` matching `pred`. Returns `None` if no
/// other seat at the table matches.
///
/// Different callers need different definitions of "next seat":
///
/// - *button advancement & blind posting*: any seat with chips (`s.stack > 0`).
/// - *first-to-act postflop*: any seat that can still act (`s.can_act()`).
/// - *heads-up blind detection*: any seat in the hand (`s.in_hand()`).
///
/// Earlier versions conflated these via a single helper with a permissive predicate
/// (`stack > 0 || in_hand`), which incorrectly returned folded-but-chipped seats as
/// the postflop first-to-act. Passing the predicate explicitly per call site
/// prevents that whole class of bug.
fn next_seat_where(seats: &[Seat], from: SeatId, pred: impl Fn(&Seat) -> bool) -> Option<SeatId> {
    let n = seats.len();
    let from_idx = seats.iter().position(|s| s.id == from)?;
    for offset in 1..=n {
        let idx = (from_idx + offset) % n;
        let s = &seats[idx];
        if pred(s) {
            return Some(s.id);
        }
    }
    None
}

/// Next seat with chips, clockwise from `from`. Used for button advancement.
fn next_chipped_seat(seats: &[Seat], from: SeatId) -> Option<SeatId> {
    next_seat_where(seats, from, |s| s.stack > 0)
}

/// `(sb_seat, bb_seat)` for a given button. Handles heads-up correctly: SB = button.
fn blind_positions(seats: &[Seat], button: SeatId) -> (SeatId, SeatId) {
    let in_hand: Vec<SeatId> = seats.iter().filter(|s| s.in_hand()).map(|s| s.id).collect();
    if in_hand.len() == 2 {
        // Heads-up: SB = button, BB = the other one.
        let other = *in_hand.iter().find(|s| **s != button).expect("≥2 in hand");
        return (button, other);
    }
    let sb = next_seat_where(seats, button, Seat::in_hand).expect("≥2 in hand");
    let bb = next_seat_where(seats, sb, Seat::in_hand).expect("≥3 in hand for multiway");
    (sb, bb)
}

/// Clockwise distance from `button` to `seat` (button itself = 0, next-left = 1, …).
fn clockwise_distance_from(seats: &[Seat], button: SeatId, seat: SeatId) -> usize {
    let n = seats.len();
    let bi = seats.iter().position(|s| s.id == button).expect("validated");
    let si = seats.iter().position(|s| s.id == seat).expect("validated");
    (si + n - bi) % n
}
