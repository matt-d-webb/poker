//! Spawn N bots against a running `poker-server` with chosen strategies.
//!
//! ```text
//! # 3 callers
//! cargo run -p poker-bot --example spawn -- --count 3 --strategy call
//!
//! # Mix: one aggressive, one all-in, one fold
//! cargo run -p poker-bot --example spawn -- --strategies aggressive,allin,fold
//!
//! # Custom server + starting player id
//! cargo run -p poker-bot --example spawn -- \
//!     --addr 127.0.0.1:9999 --first-id 1000 --count 3 --strategy random
//! ```
//!
//! Flags:
//! - `--addr host:port`       server to connect to (default 127.0.0.1:9999)
//! - `--count N`              spawn N bots all sharing one strategy
//! - `--strategy NAME`        strategy name (fold|call|allin|aggressive|random)
//! - `--strategies a,b,c`     comma-separated mix; overrides --count/--strategy
//! - `--first-id N`           first bot's player_id (default 1000); ids increment
//! - `--duration SECS`        exit after this many seconds (default: run forever)

#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::assigning_clones,
    clippy::semicolon_if_nothing_returned
)]

use std::net::SocketAddr;
use std::time::Duration;

use poker_bot::{parse_strategy_name, run_bot, Strategy};
use poker_engine::state::PlayerId;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let args = parse_args();

    println!(
        "[spawn] launching {} bot(s) against {} (strategies: {:?})",
        args.strategies.len(),
        args.addr,
        args.strategies.iter().map(|s| s.name()).collect::<Vec<_>>()
    );

    let mut handles = Vec::with_capacity(args.strategies.len());
    for (i, strategy) in args.strategies.into_iter().enumerate() {
        let pid = PlayerId(args.first_id + i as u64);
        let token = pid.0.to_string();
        let addr = args.addr;
        let handle = tokio::spawn(async move {
            if let Err(e) = run_bot(addr, pid, token, strategy).await {
                eprintln!("[bot {pid:?}] error: {e}");
            }
        });
        handles.push(handle);
        // Tiny stagger so the lobby sees them in a deterministic order. Not
        // strictly necessary; the lobby handles concurrent joins fine.
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let done = futures_util::future::join_all(handles);
    if let Some(secs) = args.duration {
        match tokio::time::timeout(Duration::from_secs(secs), done).await {
            Ok(_) => println!("[spawn] all bots completed"),
            Err(_) => println!("[spawn] {secs}s elapsed, exiting"),
        }
    } else {
        done.await;
        println!("[spawn] all bots disconnected");
    }
}

struct Args {
    addr: SocketAddr,
    strategies: Vec<Box<dyn Strategy>>,
    first_id: u64,
    duration: Option<u64>,
}

fn parse_args() -> Args {
    let mut addr_str = std::env::var("SERVER").unwrap_or_else(|_| "127.0.0.1:9999".to_owned());
    let mut count: usize = 3;
    let mut strategy_name: String = "call".to_owned();
    let mut strategies_csv: Option<String> = None;
    let mut first_id: u64 = 1000;
    let mut duration: Option<u64> = None;

    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut iter = argv.iter();
    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--addr" => addr_str = iter.next().expect("--addr requires a value").clone(),
            "--count" => {
                count = iter.next().expect("--count requires a value").parse().expect("count uint")
            }
            "--strategy" => {
                strategy_name = iter.next().expect("--strategy requires a value").clone();
            }
            "--strategies" => {
                strategies_csv =
                    Some(iter.next().expect("--strategies requires CSV value").clone());
            }
            "--first-id" => {
                first_id =
                    iter.next().expect("--first-id needs uint").parse().expect("first-id uint");
            }
            "--duration" => {
                duration = Some(iter.next().expect("--duration needs uint").parse().expect("uint"));
            }
            "-h" | "--help" => {
                println!("usage: spawn [--addr host:port] [--count N] [--strategy NAME]");
                println!("             [--strategies a,b,c] [--first-id N] [--duration SECS]");
                println!("strategies: fold, call, allin, aggressive, random");
                std::process::exit(0);
            }
            other => {
                eprintln!("unknown flag: {other}");
                std::process::exit(2);
            }
        }
    }

    let addr: SocketAddr = addr_str.parse().expect("--addr must be host:port");
    let strategies: Vec<Box<dyn Strategy>> = if let Some(csv) = strategies_csv {
        csv.split(',')
            .map(|n| {
                parse_strategy_name(n).unwrap_or_else(|| {
                    eprintln!("unknown strategy: {n:?}");
                    std::process::exit(2);
                })
            })
            .collect()
    } else {
        (0..count)
            .map(|_| {
                parse_strategy_name(&strategy_name).unwrap_or_else(|| {
                    eprintln!("unknown strategy: {strategy_name:?}");
                    std::process::exit(2);
                })
            })
            .collect()
    };

    Args { addr, strategies, first_id, duration }
}
