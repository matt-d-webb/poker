//! Built-in bot strategies + the [`Strategy`] trait.
//!
//! Strategies are *sync*: they take a [`TableSnapshot`] reference, return an
//! [`Action`]. The async runner handles IO. This keeps strategies trivially
//! testable — drop a snapshot in, assert on the action out.
//!
//! Add a new strategy by implementing [`Strategy`] and (optionally) wiring it
//! into [`parse_strategy_name`] so the spawn binary can construct it from a
//! command-line flag.

use poker_engine::state::Action;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};

use crate::snapshot::TableSnapshot;

/// A bot's decision policy. Reads the snapshot, returns an action.
///
/// Strategies own any required RNG state — the runner does not inject one.
/// `&mut self` means strategies can be stateful (e.g. track number of hands
/// to vary aggression over time).
pub trait Strategy: Send {
    /// Short name used by the spawn binary's `--strategy` flag and in logs.
    fn name(&self) -> &'static str;

    /// Pick an action given the current view of the table.
    ///
    /// Called only when the server says it's our turn. The runner translates
    /// any error in the returned action (e.g. min-raise violations) into a
    /// safe fallback — but well-behaved strategies should not need that.
    fn decide(&mut self, snap: &TableSnapshot) -> Action;
}

// ====================================================================================
// AlwaysFold
// ====================================================================================

/// Fold every decision. Loses the blinds each hand but never invests.
/// Useful as a baseline opponent for tests.
#[derive(Debug, Default, Clone, Copy)]
pub struct AlwaysFold;

impl Strategy for AlwaysFold {
    fn name(&self) -> &'static str {
        "fold"
    }
    fn decide(&mut self, _snap: &TableSnapshot) -> Action {
        Action::Fold
    }
}

// ====================================================================================
// AlwaysCall
// ====================================================================================

/// Call (or check) every decision. Goes to showdown a lot, never raises.
/// `Action::Call` resolves to `Check` when no bet is on the street.
#[derive(Debug, Default, Clone, Copy)]
pub struct AlwaysCall;

impl Strategy for AlwaysCall {
    fn name(&self) -> &'static str {
        "call"
    }
    fn decide(&mut self, _snap: &TableSnapshot) -> Action {
        Action::Call
    }
}

// ====================================================================================
// AllInMonkey
// ====================================================================================

/// Shove every decision. Maximum variance. Excellent for stress-testing
/// side-pot logic.
#[derive(Debug, Default, Clone, Copy)]
pub struct AllInMonkey;

impl Strategy for AllInMonkey {
    fn name(&self) -> &'static str {
        "allin"
    }
    fn decide(&mut self, _snap: &TableSnapshot) -> Action {
        Action::AllIn
    }
}

// ====================================================================================
// Aggressive
// ====================================================================================

/// Always raise (or open-bet) by min-raise sizing. Falls back to all-in if
/// the stack can't cover the min-raise.
#[derive(Debug, Default, Clone, Copy)]
pub struct Aggressive;

impl Strategy for Aggressive {
    fn name(&self) -> &'static str {
        "aggressive"
    }
    fn decide(&mut self, snap: &TableSnapshot) -> Action {
        let my_stack = snap.me().map_or(0, |s| s.stack);
        let my_committed = snap.me().map_or(0, |s| s.committed_this_street);
        let max_reachable = my_stack.saturating_add(my_committed);

        // No prior bet → open by 3×BB (or BB if stack short).
        if snap.current_bet == 0 {
            let open = (snap.big_blind * 3).max(snap.big_blind.max(1));
            if open > max_reachable {
                return Action::AllIn;
            }
            return Action::Bet(open);
        }
        // There's a bet → raise to min-raise (or all-in if we can't).
        let target = snap.min_raise_to();
        if target > max_reachable {
            return Action::AllIn;
        }
        Action::Raise(target)
    }
}

// ====================================================================================
// Random
// ====================================================================================

/// Pick randomly from a sensible set of legal actions: fold, call/check,
/// min-raise, all-in. Carries its own RNG so tests can seed for determinism.
#[derive(Debug)]
pub struct Random {
    rng: StdRng,
}

impl Default for Random {
    fn default() -> Self {
        Self { rng: StdRng::from_entropy() }
    }
}

impl Random {
    /// Construct with a fixed seed for determinism in tests.
    #[must_use]
    pub fn from_seed(seed: u64) -> Self {
        Self { rng: StdRng::seed_from_u64(seed) }
    }
}

impl Strategy for Random {
    fn name(&self) -> &'static str {
        "random"
    }
    fn decide(&mut self, snap: &TableSnapshot) -> Action {
        let my_stack = snap.me().map_or(0, |s| s.stack);
        let my_committed = snap.me().map_or(0, |s| s.committed_this_street);
        let max_reachable = my_stack.saturating_add(my_committed);

        // Build the set of legal-looking choices then pick one.
        let mut choices: Vec<Action> = vec![Action::Fold, Action::Call];
        if my_stack > 0 {
            choices.push(Action::AllIn);
        }
        if snap.current_bet == 0 {
            let open = (snap.big_blind * 3).max(snap.big_blind.max(1));
            if open <= max_reachable {
                choices.push(Action::Bet(open));
            }
        } else {
            let target = snap.min_raise_to();
            if target <= max_reachable {
                choices.push(Action::Raise(target));
            }
        }
        // SliceRandom::choose: safe on non-empty (we always push at least Fold).
        *choices.choose(&mut self.rng).unwrap_or(&Action::Fold)
    }
}

// ====================================================================================
// Parser
// ====================================================================================

/// Construct a built-in strategy from its name. Used by the spawn binary's
/// `--strategy` flag.
///
/// Returns `None` if the name isn't recognised.
#[must_use]
pub fn parse_strategy_name(name: &str) -> Option<Box<dyn Strategy>> {
    match name.trim().to_lowercase().as_str() {
        "fold" => Some(Box::new(AlwaysFold)),
        "call" | "check" => Some(Box::new(AlwaysCall)),
        "allin" | "all-in" | "shove" => Some(Box::new(AllInMonkey)),
        "aggressive" | "aggro" | "raise" => Some(Box::new(Aggressive)),
        "random" | "rand" => Some(Box::new(Random::default())),
        _ => None,
    }
}

// Avoid an unused-warning when `Rng` is only used inside Random::default via
// rand internals — explicitly silence it.
#[allow(dead_code)]
fn _ensure_rng_in_scope() -> u8 {
    let mut r = StdRng::seed_from_u64(0);
    r.gen()
}

// ====================================================================================
// Tests
// ====================================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::single_match, clippy::panic)]
mod tests {
    use poker_engine::state::{HandEvent, PlayerId, SeatId};

    use super::*;

    fn snap_preflop_facing_bb(my_seat_id: u8) -> TableSnapshot {
        let mut s = TableSnapshot::new();
        s.apply_event(&HandEvent::HandStarted {
            hand_id: 1,
            button: SeatId(0),
            seats: vec![
                (SeatId(0), PlayerId(100), 1000),
                (SeatId(1), PlayerId(101), 1000),
                (SeatId(2), PlayerId(102), 1000),
            ],
            commit: [0u8; 32],
        });
        s.apply_event(&HandEvent::SmallBlindPosted { seat: SeatId(1), amount: 10 });
        s.apply_event(&HandEvent::BigBlindPosted { seat: SeatId(2), amount: 20 });
        s.set_my_seat(SeatId(my_seat_id));
        s
    }

    #[test]
    fn always_fold_folds() {
        let mut s = AlwaysFold;
        let snap = snap_preflop_facing_bb(0);
        assert!(matches!(s.decide(&snap), Action::Fold));
    }

    #[test]
    fn always_call_calls() {
        let mut s = AlwaysCall;
        let snap = snap_preflop_facing_bb(0);
        assert!(matches!(s.decide(&snap), Action::Call));
    }

    #[test]
    fn allin_monkey_shoves() {
        let mut s = AllInMonkey;
        let snap = snap_preflop_facing_bb(0);
        assert!(matches!(s.decide(&snap), Action::AllIn));
    }

    #[test]
    fn aggressive_min_raises_preflop_facing_bb() {
        let mut s = Aggressive;
        let snap = snap_preflop_facing_bb(0);
        // Bet to match = 20, last raise = 20 → min raise to = 40.
        assert!(matches!(s.decide(&snap), Action::Raise(40)));
    }

    #[test]
    fn aggressive_opens_three_x_bb_when_no_bet() {
        // Postflop with no bet: aggressive opens 3×BB.
        let mut s = Aggressive;
        let mut snap = snap_preflop_facing_bb(0);
        // Simulate flop: zeros current_bet.
        let c = poker_engine::card::Card::new(
            poker_engine::card::Rank::Ace,
            poker_engine::card::Suit::Spades,
        );
        snap.apply_event(&HandEvent::FlopDealt([c, c, c]));
        assert!(matches!(s.decide(&snap), Action::Bet(60))); // 3 * 20
    }

    #[test]
    fn aggressive_shoves_when_stack_too_small() {
        let mut s = Aggressive;
        let mut snap = snap_preflop_facing_bb(0);
        // Reduce our stack so we can't cover the min raise.
        if let Some(seat) = snap.seats.get_mut(&SeatId(0)) {
            seat.stack = 30;
        }
        // min_raise_to = 40, we only have 30 reachable → shove.
        assert!(matches!(s.decide(&snap), Action::AllIn));
    }

    #[test]
    fn random_is_deterministic_with_a_seed() {
        let snap = snap_preflop_facing_bb(0);
        let mut a = Random::from_seed(42);
        let mut b = Random::from_seed(42);
        for _ in 0..50 {
            assert_eq!(format!("{:?}", a.decide(&snap)), format!("{:?}", b.decide(&snap)));
        }
    }

    #[test]
    fn random_only_picks_legal_shapes() {
        // Random shouldn't return a Bet when there's already a bet on the street.
        let snap = snap_preflop_facing_bb(0); // BB = 20 → current_bet > 0
        let mut s = Random::from_seed(7);
        for _ in 0..200 {
            match s.decide(&snap) {
                Action::Bet(_) => panic!("Random produced Bet while facing a bet"),
                _ => {}
            }
        }
    }

    #[test]
    fn parse_strategy_name_resolves_built_ins() {
        for name in ["fold", "call", "allin", "aggressive", "random", "CHECK", "Aggro"] {
            assert!(parse_strategy_name(name).is_some(), "unknown: {name}");
        }
        assert!(parse_strategy_name("definitely-not-a-strategy").is_none());
    }
}
