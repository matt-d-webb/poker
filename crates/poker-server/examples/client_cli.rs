//! Connect to a running `poker-server` over TCP, sit at the open table, and play
//! whatever hand the server deals — picking actions by a tiny built-in policy.
//!
//! ```text
//! # Terminal 1
//! cargo run -p poker-server
//!
//! # Terminals 2, 3, 4
//! cargo run -p poker-server --example client_cli -- 101 fold
//! cargo run -p poker-server --example client_cli -- 102 call
//! cargo run -p poker-server --example client_cli -- 103 call
//! ```
//!
//! Arguments: `<player_id> <policy>`. Policies:
//! - `fold`  — fold whenever it's your turn (you'll lose your blinds, that's it).
//! - `call`  — call/check anything; you'll usually see a showdown.
//!
//! Tweak the env var `SERVER` to point elsewhere (default `127.0.0.1:9999`).

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::expect_used, clippy::unwrap_used)]

use std::env;
use std::net::SocketAddr;
use std::process::ExitCode;

use poker_engine::state::{Action, HandEvent, PlayerId, SeatId};
use poker_protocol::{read_frame, write_frame, ClientMsg, ServerMsg, PROTOCOL_VERSION};
use tokio::net::TcpStream;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: client_cli <player_id> <policy:fold|call>");
        return ExitCode::from(2);
    }
    let Ok(player_id) = args[0].parse::<u64>() else {
        eprintln!("player_id must be u64");
        return ExitCode::from(2);
    };
    let policy = args[1].clone();

    let addr: SocketAddr = env::var("SERVER")
        .unwrap_or_else(|_| "127.0.0.1:9999".to_owned())
        .parse()
        .expect("SERVER must be host:port");
    println!("connecting to {addr} as player {player_id}");
    let stream = match TcpStream::connect(addr).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("connect failed: {e}");
            return ExitCode::from(1);
        }
    };
    let _ = stream.set_nodelay(true);
    let (mut reader, mut writer) = stream.into_split();

    // Hello + JoinTable.
    write_frame(
        &mut writer,
        &ClientMsg::Hello { protocol_version: PROTOCOL_VERSION, player_id: PlayerId(player_id) },
    )
    .await
    .expect("send hello");
    write_frame(&mut writer, &ClientMsg::JoinTable).await.expect("send join");

    // Read messages forever; act when the server says it's our turn.
    let mut my_seat: Option<SeatId> = None;
    loop {
        let msg: ServerMsg = match read_frame(&mut reader).await {
            Ok(m) => m,
            Err(e) => {
                println!("(server closed: {e})");
                return ExitCode::from(0);
            }
        };
        print_message(&msg);
        match &msg {
            ServerMsg::Seated { seat_id } => my_seat = Some(*seat_id),
            ServerMsg::ActionRequired { seat_id, .. } if Some(*seat_id) == my_seat => {
                // It's our turn — pick from policy.
                let act = match policy.as_str() {
                    "fold" => Action::Fold,
                    _ => Action::Call,
                };
                if let Err(e) = write_frame(&mut writer, &ClientMsg::Act(act)).await {
                    eprintln!("write failed: {e}");
                    return ExitCode::from(1);
                }
            }
            ServerMsg::Event(HandEvent::HandComplete { .. }) => {
                println!("== hand complete ==");
                return ExitCode::from(0);
            }
            _ => {}
        }
    }
}

fn print_message(msg: &ServerMsg) {
    match msg {
        ServerMsg::Welcome { server_protocol_version, player_id } => {
            println!("welcome — server v{server_protocol_version}, you are player {player_id:?}");
        }
        ServerMsg::Seated { seat_id } => println!("seated at {seat_id:?}"),
        ServerMsg::HoleCards { hand_id, cards } => {
            println!("hole cards (hand {hand_id}): {} {}", cards[0], cards[1]);
        }
        ServerMsg::ActionRequired { hand_id, seat_id } => {
            println!("your-turn-info: hand {hand_id}, seat {seat_id:?}");
        }
        ServerMsg::Pong => println!("pong"),
        ServerMsg::Error(e) => println!("server error: {e}"),
        ServerMsg::Event(event) => println!("event: {event:?}"),
    }
}
