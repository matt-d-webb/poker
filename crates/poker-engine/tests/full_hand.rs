//! Integration tests that drive [`TableState`] through complete hands.
//!
//! These tests verify the engine end-to-end: blinds posted, hole cards dealt,
//! every betting round handled, community cards revealed, pots awarded. They are
//! the strongest correctness signal in the crate — when the engine grows, these
//! tests are what guard against regressions.

#![allow(clippy::unwrap_used, clippy::expect_used)] // ergonomic in tests

use poker_engine::state::{
    Action, HandEvent, NewSeat, PlayerId, Seat, SeatId, SeatStatus, Stakes, Street, TableState,
};

const SEED_A: [u8; 32] = [0xAA; 32];
const SEED_B: [u8; 32] = [0xBB; 32];

fn seats3() -> Vec<NewSeat> {
    vec![
        NewSeat { id: SeatId(0), player_id: PlayerId(100), stack: 1_000 },
        NewSeat { id: SeatId(1), player_id: PlayerId(101), stack: 1_000 },
        NewSeat { id: SeatId(2), player_id: PlayerId(102), stack: 1_000 },
    ]
}

fn heads_up_seats() -> Vec<NewSeat> {
    vec![
        NewSeat { id: SeatId(0), player_id: PlayerId(200), stack: 1_000 },
        NewSeat { id: SeatId(1), player_id: PlayerId(201), stack: 1_000 },
    ]
}

fn stakes_10_20() -> Stakes {
    Stakes { small_blind: 10, big_blind: 20 }
}

/// Helper: find a seat by id in a slice of `Seat`.
fn seat(seats: &[Seat], id: SeatId) -> &Seat {
    seats.iter().find(|s| s.id == id).expect("seat present")
}

// ====================================================================================
// Hand-start invariants
// ====================================================================================

#[test]
fn start_hand_posts_blinds_and_deals_hole_cards() {
    let table = TableState::new(seats3(), stakes_10_20(), SeatId(0)).unwrap();
    let (table, events) = table.start_hand(SEED_A).unwrap();

    // Three seats, multi-way: SB = button+1 = seat 1; BB = seat 2; UTG = seat 0.
    assert_eq!(table.street, Street::Preflop);
    assert_eq!(table.current_bet, 20);
    assert_eq!(table.last_raise, 20);
    assert_eq!(table.to_act, Some(SeatId(0))); // UTG

    // Pots in: SB 10, BB 20, others 0.
    assert_eq!(seat(&table.seats, SeatId(1)).committed_this_hand, 10);
    assert_eq!(seat(&table.seats, SeatId(2)).committed_this_hand, 20);
    assert_eq!(seat(&table.seats, SeatId(0)).committed_this_hand, 0);

    // Everyone has hole cards.
    for s in &table.seats {
        assert!(s.hole_cards.is_some(), "seat {:?} missing hole cards", s.id);
    }

    // Events in expected order.
    assert!(matches!(events[0], HandEvent::HandStarted { .. }));
    assert!(matches!(events[1], HandEvent::SmallBlindPosted { seat: SeatId(1), amount: 10 }));
    assert!(matches!(events[2], HandEvent::BigBlindPosted { seat: SeatId(2), amount: 20 }));
    assert!(matches!(events[3], HandEvent::HoleCardsDealt));
}

#[test]
fn heads_up_button_is_small_blind_and_acts_first_preflop() {
    let table = TableState::new(heads_up_seats(), stakes_10_20(), SeatId(0)).unwrap();
    let (table, _events) = table.start_hand(SEED_A).unwrap();

    assert_eq!(seat(&table.seats, SeatId(0)).committed_this_hand, 10, "button posts SB");
    assert_eq!(seat(&table.seats, SeatId(1)).committed_this_hand, 20, "other seat posts BB");
    assert_eq!(table.to_act, Some(SeatId(0)), "button acts first preflop heads-up");
}

// ====================================================================================
// Fold-around win (no showdown)
// ====================================================================================

#[test]
fn everyone_folds_around_awards_pot_to_bb() {
    let table = TableState::new(seats3(), stakes_10_20(), SeatId(0)).unwrap();
    let (table, _) = table.start_hand(SEED_A).unwrap();

    // UTG (seat 0) folds, SB (seat 1) folds → BB (seat 2) wins.
    let (table, _) = table.apply(Action::Fold).unwrap();
    let (table, events) = table.apply(Action::Fold).unwrap();

    // Should have awarded pot + hand-complete events.
    assert!(matches!(table.street, Street::Complete));
    // BB started 1000, paid 20 BB, won pot of 30. Net: 1000 - 20 + 30 = 1010.
    assert_eq!(seat(&table.seats, SeatId(2)).stack, 1_010);
    // SB lost 10 (their blind). 1000 - 10 = 990.
    assert_eq!(seat(&table.seats, SeatId(1)).stack, 990);
    // UTG didn't pay anything.
    assert_eq!(seat(&table.seats, SeatId(0)).stack, 1_000);

    // PotAwarded + HandComplete events present.
    assert!(events.iter().any(|e| matches!(e, HandEvent::PotAwarded { .. })));
    assert!(events.iter().any(|e| matches!(e, HandEvent::HandComplete { .. })));

    // Chip conservation: total chips before == total chips after.
    let total: u64 = table.seats.iter().map(|s| s.stack).sum();
    assert_eq!(total, 3_000);
}

// ====================================================================================
// Limped pot to showdown
// ====================================================================================

#[test]
fn limp_around_to_showdown_in_three_handed() {
    let table = TableState::new(seats3(), stakes_10_20(), SeatId(0)).unwrap();
    let (table, _) = table.start_hand(SEED_A).unwrap();

    // UTG limps (call 20), SB completes (call 10 to total 20), BB checks.
    let (table, _) = table.apply(Action::Call).unwrap();
    assert_eq!(table.to_act, Some(SeatId(1))); // SB
    let (table, _) = table.apply(Action::Call).unwrap();
    assert_eq!(table.to_act, Some(SeatId(2))); // BB
    let (table, events) = table.apply(Action::Check).unwrap();

    // We should be on the flop now: 1 burn + 3 flop cards.
    assert_eq!(table.street, Street::Flop);
    assert_eq!(table.board.len(), 3);
    assert!(events.iter().any(|e| matches!(e, HandEvent::Burned { .. })));
    assert!(events.iter().any(|e| matches!(e, HandEvent::FlopDealt(_))));
    // Pot is 60 (20 from each).
    assert_eq!(table.pot_total(), 60);

    // Postflop first-to-act: nearest active seat left of button. Button=0 → SB(1).
    assert_eq!(table.to_act, Some(SeatId(1)));

    // Three checks through the flop → turn.
    let (table, _) = table.apply(Action::Check).unwrap();
    let (table, _) = table.apply(Action::Check).unwrap();
    let (table, _) = table.apply(Action::Check).unwrap();
    assert_eq!(table.street, Street::Turn);
    assert_eq!(table.board.len(), 4);

    // Three checks through the turn → river.
    let (table, _) = table.apply(Action::Check).unwrap();
    let (table, _) = table.apply(Action::Check).unwrap();
    let (table, _) = table.apply(Action::Check).unwrap();
    assert_eq!(table.street, Street::River);
    assert_eq!(table.board.len(), 5);

    // Three checks through the river → showdown.
    let (table, _) = table.apply(Action::Check).unwrap();
    let (table, _) = table.apply(Action::Check).unwrap();
    let (table, events) = table.apply(Action::Check).unwrap();

    assert_eq!(table.street, Street::Complete);
    assert!(events.iter().any(|e| matches!(e, HandEvent::Showdown { .. })));
    assert!(events.iter().any(|e| matches!(e, HandEvent::PotAwarded { .. })));

    // Chip conservation.
    let total: u64 = table.seats.iter().map(|s| s.stack).sum();
    assert_eq!(total, 3_000, "chips must be conserved across the hand");
}

// ====================================================================================
// Min-raise and bet-sizing rules
// ====================================================================================

#[test]
fn min_raise_must_be_at_least_double() {
    let table = TableState::new(seats3(), stakes_10_20(), SeatId(0)).unwrap();
    let (table, _) = table.start_hand(SEED_A).unwrap();

    // UTG opens to 40 (a valid min-raise: BB=20, raise size=20, to=40).
    let (table, _) = table.apply(Action::Raise(40)).unwrap();
    assert_eq!(table.current_bet, 40);
    assert_eq!(table.last_raise, 20);

    // SB tries to raise to 50 — only 10 more than current bet, but min-raise is 20. Reject.
    let err = table.clone().apply(Action::Raise(50)).unwrap_err();
    assert!(matches!(
        err,
        poker_engine::state::ActionError::RaiseTooSmall { requested: 50, min: 60 }
    ));

    // Raising to 60 is legal.
    let (table, _) = table.apply(Action::Raise(60)).unwrap();
    assert_eq!(table.current_bet, 60);
    assert_eq!(table.last_raise, 20);
}

#[test]
fn cannot_check_facing_a_bet() {
    let table = TableState::new(seats3(), stakes_10_20(), SeatId(0)).unwrap();
    let (table, _) = table.start_hand(SEED_A).unwrap();
    // UTG (seat 0) is facing the BB. Can't check.
    let err = table.apply(Action::Check).unwrap_err();
    assert!(matches!(
        err,
        poker_engine::state::ActionError::CannotCheckFacingBet { current_bet: 20 }
    ));
}

#[test]
fn cannot_bet_facing_a_bet() {
    let table = TableState::new(seats3(), stakes_10_20(), SeatId(0)).unwrap();
    let (table, _) = table.start_hand(SEED_A).unwrap();
    // UTG tries to "bet 100" but there's already the BB bet on the street.
    let err = table.apply(Action::Bet(100)).unwrap_err();
    assert!(matches!(
        err,
        poker_engine::state::ActionError::CannotBetFacingBet { current_bet: 20 }
    ));
}

// ====================================================================================
// All-in and side pots
// ====================================================================================

#[test]
fn short_all_in_creates_side_pot() {
    // Three players, two have full stacks, one has a short stack.
    let seats = vec![
        NewSeat { id: SeatId(0), player_id: PlayerId(1), stack: 1_000 },
        NewSeat { id: SeatId(1), player_id: PlayerId(2), stack: 1_000 },
        NewSeat { id: SeatId(2), player_id: PlayerId(3), stack: 150 }, // short
    ];
    let table = TableState::new(seats, stakes_10_20(), SeatId(0)).unwrap();
    let (table, _) = table.start_hand(SEED_A).unwrap();
    // SB=seat1 (10), BB=seat2 (20, has 130 remaining). Seat0 (UTG) acts first.

    // UTG raises big: to 500.
    let (table, _) = table.apply(Action::Raise(500)).unwrap();
    // SB calls 500.
    let (table, _) = table.apply(Action::Call).unwrap();
    // BB all-in for total 150 (their full stack).
    let (table, _) = table.apply(Action::AllIn).unwrap();

    assert_eq!(seat(&table.seats, SeatId(2)).status, SeatStatus::AllIn);
    assert_eq!(seat(&table.seats, SeatId(2)).stack, 0);
    // BB's all-in (150) is below the prior bet of 500 — a SHORT all-in. It does not
    // reopen action. UTG and SB have both matched 500 and acted, BB is now all-in;
    // the betting round closes and the engine deals the flop. `current_bet` resets
    // to 0 for the new street.
    assert_eq!(table.street, Street::Flop, "round closes after BB short all-in");
    assert_eq!(table.current_bet, 0, "current_bet resets each street");

    // Continue: both UTG and SB check the rest of the way.
    let (table, _) = table.apply(Action::Check).unwrap();
    let (table, _) = table.apply(Action::Check).unwrap();
    assert_eq!(table.street, Street::Turn);
    let (table, _) = table.apply(Action::Check).unwrap();
    let (table, _) = table.apply(Action::Check).unwrap();
    assert_eq!(table.street, Street::River);
    let (table, _) = table.apply(Action::Check).unwrap();
    let (table, events) = table.apply(Action::Check).unwrap();

    assert_eq!(table.street, Street::Complete);

    // Verify a side pot was awarded.
    let award = events
        .iter()
        .find_map(|e| match e {
            HandEvent::PotAwarded { distributions } => Some(distributions),
            _ => None,
        })
        .expect("expected PotAwarded");
    let labels: std::collections::HashSet<&str> =
        award.iter().map(|(_, _, l)| l.as_str()).collect();
    assert!(labels.contains("main"));
    assert!(labels.contains("side 1"));

    // Chip conservation: 1000 + 1000 + 150 = 2150.
    let total: u64 = table.seats.iter().map(|s| s.stack).sum();
    assert_eq!(total, 2_150);
}

// ====================================================================================
// Determinism / replay
// ====================================================================================

#[test]
fn identical_seeds_and_actions_produce_identical_outcomes() {
    let actions = [Action::Fold, Action::Fold]; // UTG folds, SB folds → BB wins
    let (table_a, ev_a) = drive(&seats3(), SeatId(0), SEED_A, &actions);
    let (table_b, ev_b) = drive(&seats3(), SeatId(0), SEED_A, &actions);
    // Whole-state equality (stacks, button, etc.).
    assert_eq!(table_a.stakes, table_b.stakes);
    assert_eq!(table_a.button, table_b.button);
    assert_eq!(
        table_a.seats.iter().map(|s| s.stack).collect::<Vec<_>>(),
        table_b.seats.iter().map(|s| s.stack).collect::<Vec<_>>()
    );
    // Events equal frame-for-frame.
    assert_eq!(ev_a, ev_b);
}

#[test]
fn different_seeds_produce_different_hole_cards() {
    let actions = [Action::Fold, Action::Fold];
    let (table_a, _) = drive(&seats3(), SeatId(0), SEED_A, &actions);
    let (table_b, _) = drive(&seats3(), SeatId(0), SEED_B, &actions);
    // Stacks identical (same actions).
    assert_eq!(
        table_a.seats.iter().map(|s| s.stack).collect::<Vec<_>>(),
        table_b.seats.iter().map(|s| s.stack).collect::<Vec<_>>(),
    );
    // Hole cards differ for at least one seat. (We folded so cards are still on the table
    // in seat.hole_cards.)
    let any_diff =
        table_a.seats.iter().zip(table_b.seats.iter()).any(|(a, b)| a.hole_cards != b.hole_cards);
    assert!(any_diff, "different seeds should yield different hole cards");
}

/// Drive a table through a sequence of actions. Helper for replay tests.
fn drive(
    seats: &[NewSeat],
    button: SeatId,
    seed: [u8; 32],
    actions: &[Action],
) -> (TableState, Vec<HandEvent>) {
    let table = TableState::new(seats.to_vec(), stakes_10_20(), button).unwrap();
    let (mut table, mut events) = table.start_hand(seed).unwrap();
    for action in actions {
        let (next, ev) = table.apply(*action).unwrap();
        table = next;
        events.extend(ev);
    }
    (table, events)
}

// ====================================================================================
// Construction validation
// ====================================================================================

#[test]
fn rejects_one_seat_table() {
    let seats = vec![NewSeat { id: SeatId(0), player_id: PlayerId(1), stack: 100 }];
    let err = TableState::new(seats, stakes_10_20(), SeatId(0)).unwrap_err();
    assert!(matches!(err, poker_engine::state::NewTableError::BadSeatCount(1)));
}

#[test]
fn rejects_duplicate_seat_ids() {
    let seats = vec![
        NewSeat { id: SeatId(0), player_id: PlayerId(1), stack: 100 },
        NewSeat { id: SeatId(0), player_id: PlayerId(2), stack: 100 },
    ];
    let err = TableState::new(seats, stakes_10_20(), SeatId(0)).unwrap_err();
    assert!(matches!(err, poker_engine::state::NewTableError::DuplicateSeatId(_)));
}

#[test]
fn rejects_button_not_at_table() {
    let seats = heads_up_seats();
    let err = TableState::new(seats, stakes_10_20(), SeatId(7)).unwrap_err();
    assert!(matches!(err, poker_engine::state::NewTableError::ButtonNotAtTable(_)));
}

#[test]
fn rejects_bad_blinds() {
    let stakes = Stakes { small_blind: 50, big_blind: 20 };
    let err = TableState::new(heads_up_seats(), stakes, SeatId(0)).unwrap_err();
    assert!(matches!(err, poker_engine::state::NewTableError::BadStakes { .. }));
}
