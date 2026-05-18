//! Connect to a running `poker-server` over WebSocket+TLS, sit at the open
//! table, and play whatever hand the server deals — picking actions by a tiny
//! built-in policy.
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
//! Arguments: `<player_id> <policy>`. Policies: `fold`, `call`. Env var
//! `SERVER` overrides the default `127.0.0.1:9999`.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::expect_used, clippy::unwrap_used)]

use std::env;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use futures_util::StreamExt;
use poker_engine::state::{Action, HandEvent, SeatId};
use poker_protocol::{read_msg, write_msg, ClientMsg, ServerMsg, PROTOCOL_VERSION};
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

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
    println!("connecting (wss) to {addr} as player {player_id}");

    let tcp = match TcpStream::connect(addr).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("tcp connect failed: {e}");
            return ExitCode::from(1);
        }
    };
    let _ = tcp.set_nodelay(true);

    let server_name = ServerName::try_from(addr.ip().to_string()).expect("server name");
    let config = poker_client::tls::insecure_client_config();
    let connector = TlsConnector::from(Arc::new(config));
    let tls = match connector.connect(server_name, tcp).await {
        Ok(t) => t,
        Err(e) => {
            eprintln!("tls failed: {e}");
            return ExitCode::from(1);
        }
    };
    let url = format!("wss://{addr}/poker");
    let (ws, _) = match tokio_tungstenite::client_async(url, tls).await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ws handshake failed: {e}");
            return ExitCode::from(1);
        }
    };
    let (writer, reader) = ws.split();
    let mut writer = writer;
    let mut reader = reader;

    write_msg(
        &mut writer,
        &ClientMsg::Hello { protocol_version: PROTOCOL_VERSION, token: player_id.to_string() },
    )
    .await
    .expect("send hello");
    write_msg(&mut writer, &ClientMsg::JoinTable).await.expect("send join");

    let mut my_seat: Option<SeatId> = None;
    loop {
        let msg: ServerMsg = match read_msg(&mut reader).await {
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
                let act = match policy.as_str() {
                    "fold" => Action::Fold,
                    _ => Action::Call,
                };
                if let Err(e) = write_msg(&mut writer, &ClientMsg::Act(act)).await {
                    eprintln!("write failed: {e}");
                    return ExitCode::from(1);
                }
            }
            ServerMsg::Event(HandEvent::HandComplete { .. }) => {
                println!("== hand complete, waiting for next hand ==");
                // Stay connected — the server auto-starts the next hand. The
                // bot only exits when the connection drops.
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
