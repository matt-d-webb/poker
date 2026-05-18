//! Client-side view of the table.
//!
//! The server is authoritative; this struct is just what *this* client has been
//! told. Mutated only by the UI thread (in response to `NetToGui` messages), read
//! by the egui frame.
//!
//! Note that we never see other players' hole cards (the server respects privacy)
//! until showdown, where they arrive inside a `HandEvent::Showdown`.

use std::collections::HashMap;

use poker_engine::{
    card::Card,
    hand::HandRank,
    state::{HandEvent, PlayerId, SeatId},
};

/// Connection status, surfaced to the UI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ConnState {
    /// Not yet trying.
    #[default]
    Idle,
    /// Connecting to the server.
    Connecting,
    /// Welcomed; waiting for a seat.
    Lobby,
    /// Seated; waiting for a hand to start or play in progress.
    Seated,
    /// Disconnected.
    Disconnected(String),
}

/// What we know about a seat at the table.
#[derive(Debug, Clone)]
pub struct SeatView {
    /// Seat at the table.
    pub seat_id: SeatId,
    /// Player at the seat.
    pub player_id: PlayerId,
    /// Visible stack. Server pushes this implicitly via `PlayerActed`'s
    /// `remaining_stack`; before any action we infer it from `HandStarted`.
    pub stack: u64,
    /// Optional hole cards (only set for our own seat, or for everyone at showdown).
    pub hole_cards: Option<[Card; 2]>,
    /// Showdown hand rank, set after `Showdown` event.
    pub showdown_rank: Option<HandRank>,
    /// Last action this seat took (display only).
    pub last_action_label: Option<String>,
    /// Has this seat folded?
    pub folded: bool,
}

/// The poker-app state. UI-only.
#[derive(Debug, Default)]
pub struct AppState {
    /// Connection state for the status bar.
    pub conn: ConnState,
    /// The player id we identified as.
    pub my_player_id: Option<PlayerId>,
    /// Our own seat, once seated.
    pub my_seat: Option<SeatId>,
    /// Current hand identifier; useful for the title bar.
    pub hand_id: Option<u64>,
    /// All seats at the table.
    pub seats: HashMap<SeatId, SeatView>,
    /// Community cards in order (0, 3, 4, or 5).
    pub board: Vec<Card>,
    /// Visible pot total (sum of pot awards from showdown, or running estimate
    /// of contributions during the hand).
    pub pot: u64,
    /// Whose turn it is — `Some(seat)` triggers our button bar to enable.
    pub to_act: Option<SeatId>,
    /// Server config: small blind for the table. Inferred from the first `SmallBlindPosted`.
    pub small_blind: u64,
    /// Server config: big blind for the table. Inferred from the first `BigBlindPosted`.
    pub big_blind: u64,
    /// Last server error (transient).
    pub error: Option<String>,
    /// Append-only event log shown on the right of the UI.
    pub event_log: Vec<String>,
}

impl AppState {
    /// Append a one-line human-readable summary of an event to the log.
    pub fn log(&mut self, line: impl Into<String>) {
        self.event_log.push(line.into());
        // Cap to avoid unbounded growth across hands.
        if self.event_log.len() > 200 {
            let n = self.event_log.len() - 200;
            self.event_log.drain(0..n);
        }
    }

    /// Apply a public engine event. Mutates our local view.
    pub fn apply_event(&mut self, event: &HandEvent) {
        match event {
            HandEvent::HandStarted { hand_id, button: _, seats, commit: _ } => {
                self.hand_id = Some(*hand_id);
                self.board.clear();
                self.pot = 0;
                self.to_act = None;
                // Reset per-hand seat data; preserve stacks from the event.
                for (seat_id, player_id, stack) in seats {
                    self.seats.insert(
                        *seat_id,
                        SeatView {
                            seat_id: *seat_id,
                            player_id: *player_id,
                            stack: *stack,
                            hole_cards: None,
                            showdown_rank: None,
                            last_action_label: None,
                            folded: false,
                        },
                    );
                }
                self.log(format!("hand {hand_id} started, {} seats", seats.len()));
            }
            HandEvent::SmallBlindPosted { seat, amount } => {
                self.pot += amount;
                if let Some(s) = self.seats.get_mut(seat) {
                    s.stack = s.stack.saturating_sub(*amount);
                    s.last_action_label = Some(format!("SB {amount}"));
                }
                if self.small_blind == 0 {
                    self.small_blind = *amount;
                }
            }
            HandEvent::BigBlindPosted { seat, amount } => {
                self.pot += amount;
                if let Some(s) = self.seats.get_mut(seat) {
                    s.stack = s.stack.saturating_sub(*amount);
                    s.last_action_label = Some(format!("BB {amount}"));
                }
                if self.big_blind == 0 {
                    self.big_blind = *amount;
                }
            }
            HandEvent::HoleCardsDealt => {
                self.log("hole cards dealt");
            }
            HandEvent::PlayerActed { seat, action, remaining_stack } => {
                let label = action_label(*action);
                let contribution = previous_stack_minus(*remaining_stack, self.seats.get(seat));
                self.pot += contribution;
                if let Some(s) = self.seats.get_mut(seat) {
                    s.stack = *remaining_stack;
                    s.last_action_label = Some(label.clone());
                    if matches!(action, poker_engine::state::ResolvedAction::Fold) {
                        s.folded = true;
                    }
                }
                self.log(format!("seat {} {label}", seat.as_u8()));
            }
            HandEvent::Burned { .. } => { /* don't display burns */ }
            HandEvent::FlopDealt(cs) => {
                self.board.extend_from_slice(cs);
                self.log(format!("flop: {} {} {}", cs[0], cs[1], cs[2]));
            }
            HandEvent::TurnDealt(c) => {
                self.board.push(*c);
                self.log(format!("turn: {c}"));
            }
            HandEvent::RiverDealt(c) => {
                self.board.push(*c);
                self.log(format!("river: {c}"));
            }
            HandEvent::Showdown { seats } => {
                for (seat, hole, rank) in seats {
                    if let Some(s) = self.seats.get_mut(seat) {
                        s.hole_cards = Some(*hole);
                        s.showdown_rank = Some(*rank);
                    }
                }
                self.log("showdown");
            }
            HandEvent::PotAwarded { distributions } => {
                for (seat, amount, label) in distributions {
                    if let Some(s) = self.seats.get_mut(seat) {
                        s.stack = s.stack.saturating_add(*amount);
                    }
                    self.log(format!("seat {} wins {amount} from {label}", seat.as_u8()));
                }
                self.pot = 0;
            }
            HandEvent::HandComplete { .. } => {
                self.log("hand complete");
                self.to_act = None;
            }
        }
    }
}

fn action_label(a: poker_engine::state::ResolvedAction) -> String {
    use poker_engine::state::ResolvedAction;
    match a {
        ResolvedAction::Fold => "folds".to_owned(),
        ResolvedAction::Check => "checks".to_owned(),
        ResolvedAction::Call { amount } => format!("calls {amount}"),
        ResolvedAction::Bet { to } => format!("bets to {to}"),
        ResolvedAction::Raise { to, .. } => format!("raises to {to}"),
        ResolvedAction::AllIn { to } => format!("all-in {to}"),
    }
}

fn previous_stack_minus(remaining_stack: u64, seat: Option<&SeatView>) -> u64 {
    match seat {
        Some(s) => s.stack.saturating_sub(remaining_stack),
        None => 0,
    }
}
