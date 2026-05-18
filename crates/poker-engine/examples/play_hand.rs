//! Drive a complete hand through [`TableState`] from the command line, printing
//! the event log so you can see exactly what the engine emits.
//!
//! Usage:
//!
//! ```text
//! # Default: 3 players (1000 each), 10/20 blinds, seed = 0xAA repeated, scripted hand
//! cargo run --example play_hand
//!
//! # Provide a custom action script (space-separated):
//! cargo run --example play_hand -- fold fold     # everyone folds to BB
//! cargo run --example play_hand -- call call check  # limped pot heads-up
//! cargo run --example play_hand -- raise:80 call call check check check check check check check check
//! ```
//!
//! Action vocabulary: `fold`, `check`, `call`, `bet:<n>`, `raise:<n>`, `allin`.
//! Number means total street commitment, matching the engine's API.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::expect_used, clippy::unwrap_used)]

use std::process::ExitCode;

use poker_engine::state::{
    Action, HandEvent, NewSeat, PlayerId, ResolvedAction, SeatId, Stakes, Street, TableState,
};

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let script = parse_actions(&argv);

    let seats = vec![
        NewSeat { id: SeatId(0), player_id: PlayerId(100), stack: 1_000 },
        NewSeat { id: SeatId(1), player_id: PlayerId(101), stack: 1_000 },
        NewSeat { id: SeatId(2), player_id: PlayerId(102), stack: 1_000 },
    ];
    let stakes = Stakes { small_blind: 10, big_blind: 20 };
    let seed = [0xAAu8; 32];

    let table = match TableState::new(seats, stakes, SeatId(0)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("table construction failed: {e}");
            return ExitCode::from(2);
        }
    };
    println!("== Table set up: 3 seats, 1000 chips each, blinds 10/20, button=seat 0 ==");

    let (mut table, start_events) = match table.start_hand(seed) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("start_hand failed: {e}");
            return ExitCode::from(2);
        }
    };
    println!("\n== Hand started ==");
    print_events(&start_events);
    print_table(&table);

    // If no actions provided, run a built-in script that gets us to a showdown.
    let script: Vec<Action> = if script.is_empty() { default_script() } else { script };

    for (i, action) in script.iter().enumerate() {
        if matches!(table.street, Street::Complete) {
            println!("\n(hand already complete; remaining actions ignored)");
            break;
        }
        println!("\n-- Step {}: seat {:?} → {:?} --", i + 1, table.to_act, action);
        let (next, events) = match table.apply(*action) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("action failed: {e}");
                return ExitCode::from(2);
            }
        };
        table = next;
        print_events(&events);
        print_table(&table);
    }

    if !matches!(table.street, Street::Complete) {
        println!(
            "\n(hand not complete — provide more actions or `cargo run --example play_hand` with no args for a built-in scripted hand)"
        );
    }
    ExitCode::from(0)
}

fn parse_actions(argv: &[String]) -> Vec<Action> {
    argv.iter()
        .filter_map(|s| {
            let lower = s.to_lowercase();
            if let Some(n) = lower.strip_prefix("bet:") {
                n.parse::<u64>().ok().map(Action::Bet)
            } else if let Some(n) = lower.strip_prefix("raise:") {
                n.parse::<u64>().ok().map(Action::Raise)
            } else {
                match lower.as_str() {
                    "fold" | "f" => Some(Action::Fold),
                    "check" | "k" => Some(Action::Check),
                    "call" | "c" => Some(Action::Call),
                    "allin" | "all-in" | "shove" => Some(Action::AllIn),
                    _ => {
                        eprintln!("ignoring unknown action token: {s:?}");
                        None
                    }
                }
            }
        })
        .collect()
}

/// A scripted hand: preflop UTG raises to 60, SB folds, BB calls. Flop checked
/// through. Turn checked through. River checked through → showdown.
fn default_script() -> Vec<Action> {
    vec![
        Action::Raise(60), // UTG raises
        Action::Fold,      // SB folds
        Action::Call,      // BB calls
        Action::Check,     // BB flop
        Action::Check,     // UTG flop
        Action::Check,     // BB turn
        Action::Check,     // UTG turn
        Action::Check,     // BB river
        Action::Check,     // UTG river
    ]
}

fn print_events(events: &[HandEvent]) {
    for e in events {
        match e {
            HandEvent::HandStarted { hand_id, button, seats, commit } => {
                let commit_hex: String = commit.iter().take(6).fold(String::new(), |mut s, b| {
                    use std::fmt::Write;
                    let _ = write!(s, "{b:02x}");
                    s
                });
                println!(
                    "  HandStarted #{hand_id} button=seat{:?} commit={commit_hex}.. seats={:?}",
                    button.as_u8(),
                    seats.iter().map(|(s, _, st)| (s.as_u8(), st)).collect::<Vec<_>>(),
                );
            }
            HandEvent::SmallBlindPosted { seat, amount } => {
                println!("  SB seat{} posts {}", seat.as_u8(), amount);
            }
            HandEvent::BigBlindPosted { seat, amount } => {
                println!("  BB seat{} posts {}", seat.as_u8(), amount);
            }
            HandEvent::HoleCardsDealt => println!("  Hole cards dealt"),
            HandEvent::PlayerActed { seat, action, remaining_stack } => {
                println!(
                    "  seat{} {} (stack now {})",
                    seat.as_u8(),
                    fmt_resolved(*action),
                    remaining_stack,
                );
            }
            HandEvent::Burned { card } => println!("  burn: {card}"),
            HandEvent::FlopDealt(cs) => {
                println!("  FLOP: {} {} {}", cs[0], cs[1], cs[2]);
            }
            HandEvent::TurnDealt(c) => println!("  TURN: {c}"),
            HandEvent::RiverDealt(c) => println!("  RIVER: {c}"),
            HandEvent::Showdown { seats } => {
                println!("  Showdown:");
                for (s, hole, rank) in seats {
                    println!(
                        "    seat{}: hole={} {}  →  {:?} {:?}",
                        s.as_u8(),
                        hole[0],
                        hole[1],
                        rank.category,
                        rank.tiebreak,
                    );
                }
            }
            HandEvent::PotAwarded { distributions } => {
                println!("  Pot awarded:");
                for (s, amt, label) in distributions {
                    println!("    seat{} wins {amt} from {label}", s.as_u8());
                }
            }
            HandEvent::HandComplete { seed } => {
                let hex: String = seed.iter().take(6).fold(String::new(), |mut s, b| {
                    use std::fmt::Write;
                    let _ = write!(s, "{b:02x}");
                    s
                });
                println!("  HandComplete (seed reveal {hex}..)");
            }
        }
    }
}

fn fmt_resolved(r: ResolvedAction) -> String {
    match r {
        ResolvedAction::Fold => "folds".to_owned(),
        ResolvedAction::Check => "checks".to_owned(),
        ResolvedAction::Call { amount } => format!("calls {amount}"),
        ResolvedAction::Bet { to } => format!("bets to {to}"),
        ResolvedAction::Raise { to, raise_size } => format!("raises to {to} (+{raise_size})"),
        ResolvedAction::AllIn { to } => format!("all-in to {to}"),
    }
}

fn print_table(t: &TableState) {
    print!(
        "    state: street={:?}  pot={}  bet={}  to_act=",
        t.street,
        t.pot_total(),
        t.current_bet
    );
    match t.to_act {
        Some(s) => println!("seat{}", s.as_u8()),
        None => println!("none"),
    }
    for s in &t.seats {
        println!(
            "    seat{}: stack={:<5} street={:<5} hand={:<5} {:?}",
            s.id.as_u8(),
            s.stack,
            s.committed_this_street,
            s.committed_this_hand,
            s.status,
        );
    }
    if !t.board.is_empty() {
        let board_str =
            t.board.iter().map(std::string::ToString::to_string).collect::<Vec<_>>().join(" ");
        println!("    board: {board_str}");
    }
}
