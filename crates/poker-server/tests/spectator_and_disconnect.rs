//! Integration coverage for the two robustness features added in this phase:
//!
//! 1. **Spectator mode** — a non-seated connection can subscribe to all public
//!    events from the active table. It must *not* receive any `HoleCards`
//!    messages (those stay private to the seat that holds them).
//! 2. **Sit-out on disconnect** — if a seated player drops mid-hand, the
//!    server auto-folds their seat on every subsequent turn and the hand
//!    plays out cleanly. Surviving players see `PotAwarded` + `HandComplete`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::collapsible_match,
    clippy::collapsible_if,
    clippy::match_wild_err_arm,
    clippy::manual_let_else
)]

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use poker_engine::state::{Action, HandEvent, SeatId};
use poker_protocol::{read_msg, write_msg, ClientMsg, ServerMsg, PROTOCOL_VERSION};
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

const FRAME_TIMEOUT: Duration = Duration::from_secs(10);

// ====================================================================================
// Disconnect mid-hand
// ====================================================================================

#[tokio::test]
async fn dropped_player_is_auto_folded_for_rest_of_hand() {
    let server =
        poker_server::Server::start("127.0.0.1:0".parse().unwrap()).await.expect("server boots");
    let addr = server.addr;

    // Three logs: two survivors play a normal hand; one connects, gets seated,
    // then drops immediately. The server should auto-fold seat-2's actions.
    let (tx, mut rx) = mpsc::channel::<ClientLog>(3);

    // Survivor 101.
    {
        let tx = tx.clone();
        tokio::spawn(async move {
            let log = drive_survivor(addr, 101).await;
            let _ = tx.send(log).await;
        });
    }
    // Survivor 102.
    {
        let tx = tx.clone();
        tokio::spawn(async move {
            let log = drive_survivor(addr, 102).await;
            let _ = tx.send(log).await;
        });
    }
    // Dropper 103 — connects, Hello, JoinTable, waits for Seated, then drops.
    {
        let tx = tx.clone();
        tokio::spawn(async move {
            let log = drive_dropper(addr, 103).await;
            let _ = tx.send(log).await;
        });
    }
    drop(tx);

    let mut logs = Vec::new();
    for _ in 0..3 {
        let log = timeout(Duration::from_secs(30), rx.recv())
            .await
            .expect("client task ran in time")
            .expect("client task sent a log");
        logs.push(log);
    }

    // The two survivors must have seen Showdown + PotAwarded + HandComplete.
    // (The hand should reach showdown because their fold-auto for seat 2 acts
    // for that seat every turn, and survivors call/check.)
    for log in &logs {
        if log.player_id == 103 {
            continue;
        }
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::Event(HandEvent::PotAwarded { .. }))),
            "survivor {} missing PotAwarded — disconnect handling stalled the hand?",
            log.player_id
        );
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::Event(HandEvent::HandComplete { .. }))),
            "survivor {} missing HandComplete",
            log.player_id
        );
    }

    server.shutdown();
}

// ====================================================================================
// Spectator mode
// ====================================================================================

#[tokio::test]
async fn spectator_sees_events_but_no_hole_cards() {
    let server =
        poker_server::Server::start("127.0.0.1:0".parse().unwrap()).await.expect("server boots");
    let addr = server.addr;

    // Fill the table with 3 callers so a hand actually plays out. Each
    // survivor here plays *multi-hand* (drive_survivor_multi loops on Call
    // and never breaks on HandComplete) so the spectator has events to watch
    // even if it attaches a tick late.
    let (tx, mut rx) = mpsc::channel::<ClientLog>(4);
    for pid in [201u64, 202, 203] {
        let tx = tx.clone();
        tokio::spawn(async move {
            let log = drive_survivor_multi(addr, pid).await;
            let _ = tx.send(log).await;
        });
    }
    // Wait briefly for the table to be active before attaching the spectator —
    // the lobby only registers `latest_table` once 3 players have seated.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let (s_tx, s_rx) = mpsc::channel::<ClientLog>(1);
    tokio::spawn(async move {
        let log = drive_spectator(addr, 999).await;
        let _ = s_tx.send(log).await;
    });
    drop(tx);

    // Players + spectator. Collect all four.
    let mut logs = Vec::new();
    for _ in 0..3 {
        let log = timeout(Duration::from_secs(30), rx.recv())
            .await
            .expect("player ran in time")
            .expect("player log");
        logs.push(log);
    }
    let mut spectator_rx = s_rx;
    let spectator_log = timeout(Duration::from_secs(30), spectator_rx.recv())
        .await
        .expect("spectator ran in time")
        .expect("spectator log");

    // Players each got hole cards.
    for log in &logs {
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::HoleCards { .. })),
            "player {} should have gotten hole cards",
            log.player_id
        );
    }
    // Spectator never received any hole cards.
    assert!(
        !spectator_log.msgs.iter().any(|m| matches!(m, ServerMsg::HoleCards { .. })),
        "spectator must not see hole cards (got: {:?})",
        spectator_log
            .msgs
            .iter()
            .filter(|m| matches!(m, ServerMsg::HoleCards { .. }))
            .collect::<Vec<_>>()
    );
    // But the spectator did see the table's public events. (Could miss the
    // hand-start event since they attached late; verify they saw at least one
    // Event message.)
    assert!(
        spectator_log.msgs.iter().any(|m| matches!(m, ServerMsg::Event(_))),
        "spectator should have received at least one public Event, got: {:?}",
        spectator_log.msgs
    );

    server.shutdown();
}

// ====================================================================================
// Client helpers
// ====================================================================================

struct ClientLog {
    player_id: u64,
    msgs: Vec<ServerMsg>,
}

/// Generic helper: connect over wss, send Hello, then continue with the
/// caller-supplied behaviour.
async fn connect(
    addr: std::net::SocketAddr,
    player_id: u64,
) -> (
    futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>,
        tokio_tungstenite::tungstenite::Message,
    >,
    futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>,
    >,
) {
    let tcp = TcpStream::connect(addr).await.expect("tcp");
    let _ = tcp.set_nodelay(true);
    let server_name = ServerName::try_from(addr.ip().to_string()).expect("sn");
    let config = poker_client::tls::insecure_client_config();
    let connector = TlsConnector::from(Arc::new(config));
    let tls = connector.connect(server_name, tcp).await.expect("tls");
    let url = format!("wss://{addr}/poker");
    let (ws, _) = tokio_tungstenite::client_async(url, tls).await.expect("ws");
    let (mut writer, reader) = ws.split();
    write_msg(
        &mut writer,
        &ClientMsg::Hello { protocol_version: PROTOCOL_VERSION, token: player_id.to_string() },
    )
    .await
    .expect("hello");
    (writer, reader)
}

/// Survivor that plays for a bounded window across multiple hands. Used by
/// the spectator test so the table keeps producing events while we observe.
async fn drive_survivor_multi(addr: std::net::SocketAddr, player_id: u64) -> ClientLog {
    let (mut writer, mut reader) = connect(addr, player_id).await;
    write_msg(&mut writer, &ClientMsg::JoinTable).await.expect("join");
    let mut msgs = Vec::new();
    let mut my_seat: Option<SeatId> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while tokio::time::Instant::now() < deadline {
        let m = match timeout(Duration::from_millis(300), read_msg::<_, ServerMsg>(&mut reader))
            .await
        {
            Ok(Ok(m)) => m,
            Ok(Err(_)) => break,
            Err(_) => continue,
        };
        msgs.push(m.clone());
        match m {
            ServerMsg::Seated { seat_id } => my_seat = Some(seat_id),
            ServerMsg::ActionRequired { seat_id, .. } if Some(seat_id) == my_seat => {
                if write_msg(&mut writer, &ClientMsg::Act(Action::Call)).await.is_err() {
                    break;
                }
            }
            _ => {}
        }
    }
    ClientLog { player_id, msgs }
}

async fn drive_survivor(addr: std::net::SocketAddr, player_id: u64) -> ClientLog {
    let (mut writer, mut reader) = connect(addr, player_id).await;
    write_msg(&mut writer, &ClientMsg::JoinTable).await.expect("join");

    let mut msgs = Vec::new();
    let mut my_seat: Option<SeatId> = None;
    loop {
        let m = match timeout(FRAME_TIMEOUT, read_msg::<_, ServerMsg>(&mut reader)).await {
            Ok(Ok(m)) => m,
            Ok(Err(_)) => break,
            Err(_) => panic!("survivor {player_id} read timeout"),
        };
        msgs.push(m.clone());
        match m {
            ServerMsg::Seated { seat_id } => my_seat = Some(seat_id),
            ServerMsg::ActionRequired { seat_id, .. } if Some(seat_id) == my_seat => {
                if write_msg(&mut writer, &ClientMsg::Act(Action::Call)).await.is_err() {
                    break;
                }
            }
            ServerMsg::Event(HandEvent::HandComplete { .. }) => break,
            _ => {}
        }
    }
    ClientLog { player_id, msgs }
}

/// Connect, join, wait for Seated, then drop the connection.
async fn drive_dropper(addr: std::net::SocketAddr, player_id: u64) -> ClientLog {
    let (mut writer, mut reader) = connect(addr, player_id).await;
    write_msg(&mut writer, &ClientMsg::JoinTable).await.expect("join");
    let mut msgs = Vec::new();
    // Read until we've seen Seated, then drop both halves.
    loop {
        let m = match timeout(FRAME_TIMEOUT, read_msg::<_, ServerMsg>(&mut reader)).await {
            Ok(Ok(m)) => m,
            _ => break,
        };
        msgs.push(m.clone());
        if matches!(m, ServerMsg::Seated { .. }) {
            break;
        }
    }
    // Explicit drop ensures the connection closes promptly.
    drop(writer);
    drop(reader);
    ClientLog { player_id, msgs }
}

/// Connect, Hello, retry `Spectate` until a table is available, then collect
/// every message for `SPECTATE_DURATION` (covers at least one full hand on a
/// well-behaved server even with timing jitter).
async fn drive_spectator(addr: std::net::SocketAddr, player_id: u64) -> ClientLog {
    const SPECTATE_DURATION: Duration = Duration::from_secs(5);

    let (mut writer, mut reader) = connect(addr, player_id).await;
    let mut msgs = Vec::new();

    // Drain Welcome (response to Hello) before doing anything else.
    let welcome = timeout(FRAME_TIMEOUT, read_msg::<_, ServerMsg>(&mut reader))
        .await
        .expect("welcome timeout")
        .expect("welcome ok");
    msgs.push(welcome);

    // Retry Spectate. The lobby returns `Error` until it has spawned a table;
    // on success it sends nothing back, so we time out and assume attached.
    let mut attached = false;
    for _ in 0..30 {
        write_msg(&mut writer, &ClientMsg::Spectate).await.expect("spectate");
        match timeout(Duration::from_millis(150), read_msg::<_, ServerMsg>(&mut reader)).await {
            Ok(Ok(ServerMsg::Error(e))) => {
                msgs.push(ServerMsg::Error(e));
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok(Ok(m)) => {
                // Anything that's not an Error means we were attached and the
                // table has already started broadcasting.
                msgs.push(m);
                attached = true;
                break;
            }
            Ok(Err(_)) => return ClientLog { player_id, msgs },
            Err(_) => {
                // Timed out = silent attach. Move on.
                attached = true;
                break;
            }
        }
    }
    if !attached {
        return ClientLog { player_id, msgs };
    }

    // Collect events for a bounded window. We don't break on HandComplete
    // because the server starts a new hand right away in multi-hand mode.
    let deadline = tokio::time::Instant::now() + SPECTATE_DURATION;
    while tokio::time::Instant::now() < deadline {
        match timeout(Duration::from_millis(200), read_msg::<_, ServerMsg>(&mut reader)).await {
            Ok(Ok(m)) => msgs.push(m),
            Ok(Err(_)) => break,
            Err(_) => {} // tick timeout; keep polling
        }
    }
    ClientLog { player_id, msgs }
}
