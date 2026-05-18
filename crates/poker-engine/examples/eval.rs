//! Manual hand evaluator. Pass 5 or 7 cards as ASCII (e.g. `Ah Kh Qh Jh Th`)
//! to see how the engine classifies them.
//!
//! ```text
//! cargo run --example eval -- Ah Kh Qh Jh Th
//! cargo run --example eval -- 9d 8c 7h 6s 5d Kc 2h
//! cargo run --example eval -- demo
//! ```

// This is a CLI example: panicking on programmer-error invariants is fine,
// and the lints we relax here are noisy in throwaway-style scripts.
#![allow(clippy::print_stdout, clippy::print_stderr, clippy::expect_used, clippy::unwrap_used)]

use std::{process::ExitCode, str::FromStr};

use poker_engine::{evaluate_5, evaluate_7, Card, HandRank};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help") {
        print_usage();
        return ExitCode::from(0);
    }
    if args[0] == "demo" {
        run_demo();
        return ExitCode::from(0);
    }
    match parse_and_evaluate(&args) {
        Ok((cards, rank)) => {
            print_result(&cards, rank);
            ExitCode::from(0)
        }
        Err(msg) => {
            eprintln!("error: {msg}");
            eprintln!();
            print_usage();
            ExitCode::from(2)
        }
    }
}

fn parse_and_evaluate(args: &[String]) -> Result<(Vec<Card>, HandRank), String> {
    if !matches!(args.len(), 5 | 7) {
        return Err(format!("expected 5 or 7 card arguments, got {}", args.len()));
    }
    let mut cards = Vec::with_capacity(args.len());
    for arg in args {
        let c = Card::from_str(arg).map_err(|e| format!("bad card {arg:?}: {e}"))?;
        cards.push(c);
    }
    // Reject duplicates — the engine assumes distinct cards.
    let mut seen = std::collections::HashSet::new();
    for c in &cards {
        if !seen.insert(*c) {
            return Err(format!("duplicate card: {c}"));
        }
    }
    let rank = if cards.len() == 5 {
        let arr: [Card; 5] = cards.clone().try_into().expect("len checked above");
        evaluate_5(arr)
    } else {
        let arr: [Card; 7] = cards.clone().try_into().expect("len checked above");
        evaluate_7(arr)
    };
    Ok((cards, rank))
}

fn print_result(cards: &[Card], rank: HandRank) {
    let card_str = cards.iter().map(std::string::ToString::to_string).collect::<Vec<_>>().join(" ");
    let tb = rank.tiebreak.iter().map(|r| r.as_char().to_string()).collect::<Vec<_>>().join(",");
    println!("cards   : {card_str}");
    println!("category: {:?}", rank.category);
    println!("tiebreak: [{tb}]");
}

fn run_demo() {
    let examples: &[(&str, &str)] = &[
        ("royal flush", "As Ks Qs Js Ts"),
        ("straight flush (9-high)", "9h 8h 7h 6h 5h"),
        ("wheel straight flush", "5c 4c 3c 2c Ac"),
        ("quads", "8c 8d 8h 8s Kc"),
        ("full house, kings full of fours", "Ks Kd Kh 4s 4d"),
        ("flush, ace high", "As Js 9s 6s 3s"),
        ("broadway straight", "Ah Kc Qd Js Th"),
        ("wheel straight", "5h 4d 3c 2s Ad"),
        ("trip sevens", "7c 7d 7h Kc 2s"),
        ("two pair, aces and kings", "Ah Ad Kh Kd 5s"),
        ("pair of queens", "Qc Qd Jc 8d 3h"),
        ("ace-high", "Ac Qd 9h 6s 3c"),
    ];
    println!("{:<40} {:<20} tiebreak", "hand", "category");
    println!("{:-<40} {:-<20} {:-<20}", "", "", "");
    for (label, s) in examples {
        let cards: Vec<Card> = s
            .split_whitespace()
            .map(|t| Card::from_str(t).expect("demo strings are well-formed"))
            .collect();
        let arr: [Card; 5] = cards.try_into().expect("demo hands are all 5 cards");
        let rank = evaluate_5(arr);
        let tb =
            rank.tiebreak.iter().map(|r| r.as_char().to_string()).collect::<Vec<_>>().join(",");
        println!("{:<40} {:<20?} [{}]", label, rank.category, tb);
    }
}

fn print_usage() {
    println!("usage:");
    println!("  cargo run --example eval -- <card>...     # 5 or 7 cards");
    println!("  cargo run --example eval -- demo          # show canonical hands");
    println!();
    println!("cards are ASCII two-char tokens like  Ah Td 2c");
    println!("ranks:  2 3 4 5 6 7 8 9 T J Q K A");
    println!("suits:  c d h s");
}
