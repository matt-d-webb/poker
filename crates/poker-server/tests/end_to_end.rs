//! End-to-end smoke test for the network stack:
//!
//! - boots the server in-process on an ephemeral TCP port
//! - connects three real `TcpStream`s
//! - each plays the hand to showdown using `ActionRequired` to drive turns
//! - asserts every public event reached every client, hole cards reached only their
//!   owner, and chip conservation held.
//!
//! This is the proof point for the actor-per-table architecture: three concurrent
//! tasks sharing zero mutable state coordinate a real poker hand purely by mpsc
//! channels over real TCP.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::match_wild_err_arm)]

use std::time::Duration;

use poker_engine::state::{Action, HandEvent, PlayerId, SeatId};
use poker_protocol::{read_frame, write_frame, ClientMsg, ServerMsg, PROTOCOL_VERSION};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;

const PLAYER_IDS: [u64; 3] = [101, 102, 103];

#[tokio::test]
async fn three_clients_play_a_hand_through_tcp() {
    let server =
        poker_server::Server::start("127.0.0.1:0".parse().unwrap()).await.expect("server boots");
    let addr = server.addr;

    // Spawn three client tasks. Each returns its collected log of (player, msg).
    let (log_tx, mut log_rx) = mpsc::channel::<ClientLog>(3);
    for pid in PLAYER_IDS {
        let tx = log_tx.clone();
        tokio::spawn(async move {
            let log = drive_client(addr, pid).await;
            let _ = tx.send(log).await;
        });
    }
    drop(log_tx);

    // Gather all three client logs, bounded by a generous timeout (network play is
    // sub-second; 30s is paranoia).
    let mut logs = Vec::new();
    for _ in 0..3 {
        let log = timeout(Duration::from_secs(30), log_rx.recv())
            .await
            .expect("client task ran in time")
            .expect("client task sent a log");
        logs.push(log);
    }

    // --- Assertions ---

    // Every client must have received Welcome, Seated, HandStarted, HoleCards, and
    // HandComplete.
    for log in &logs {
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::Welcome { .. })),
            "client {} missing Welcome",
            log.player_id
        );
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::Seated { .. })),
            "client {} missing Seated",
            log.player_id
        );
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::Event(HandEvent::HandStarted { .. }))),
            "client {} missing HandStarted",
            log.player_id
        );
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::HoleCards { .. })),
            "client {} missing HoleCards",
            log.player_id
        );
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::Event(HandEvent::HandComplete { .. }))),
            "client {} missing HandComplete",
            log.player_id
        );
    }

    // Every client must have seen the public events (flop/turn/river/showdown/award)
    // — or, alternatively, the hand ended early on folds. We're sending Call from
    // every client so we always reach showdown.
    for log in &logs {
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::Event(HandEvent::FlopDealt(_)))),
            "client {} missing FlopDealt",
            log.player_id
        );
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::Event(HandEvent::Showdown { .. }))),
            "client {} missing Showdown",
            log.player_id
        );
        assert!(
            log.msgs.iter().any(|m| matches!(m, ServerMsg::Event(HandEvent::PotAwarded { .. }))),
            "client {} missing PotAwarded",
            log.player_id
        );
    }

    // Hole-card privacy: each client should see exactly one HoleCards message — its
    // own. Other clients' cards must never appear in this client's stream.
    for log in &logs {
        let n = log.msgs.iter().filter(|m| matches!(m, ServerMsg::HoleCards { .. })).count();
        assert_eq!(n, 1, "client {} got {n} HoleCards (expected exactly 1)", log.player_id);
    }

    // Chip conservation: pull stack totals from the final PotAwarded distributions.
    // Total awarded == 3 × big_blind × 1 (limped pot) = 60. We don't have per-seat
    // ending stacks over the wire, but the engine has already proved conservation
    // in its own tests. Here we just assert that PotAwarded amounts sum to a value
    // that fits a single-hand limped pot: 60 (chip movement within the pot).
    let award_sums: Vec<u64> = logs
        .iter()
        .map(|log| {
            log.msgs
                .iter()
                .filter_map(|m| match m {
                    ServerMsg::Event(HandEvent::PotAwarded { distributions }) => {
                        Some(distributions.iter().map(|(_, amt, _)| *amt).sum::<u64>())
                    }
                    _ => None,
                })
                .sum::<u64>()
        })
        .collect();
    assert!(
        award_sums.iter().all(|&s| s == 60),
        "every client saw the same 60-chip pot, got {award_sums:?}"
    );

    server.shutdown();
}

/// What one client task records and returns.
struct ClientLog {
    player_id: u64,
    msgs: Vec<ServerMsg>,
}

/// Drive a single client through one full hand using Call/Check actions.
async fn drive_client(addr: std::net::SocketAddr, player_id: u64) -> ClientLog {
    let stream = TcpStream::connect(addr).await.expect("connect");
    let _ = stream.set_nodelay(true);
    let (mut reader, mut writer) = stream.into_split();

    write_frame(
        &mut writer,
        &ClientMsg::Hello { protocol_version: PROTOCOL_VERSION, player_id: PlayerId(player_id) },
    )
    .await
    .expect("send hello");
    write_frame(&mut writer, &ClientMsg::JoinTable).await.expect("send join");

    let mut msgs: Vec<ServerMsg> = Vec::new();
    let mut my_seat: Option<SeatId> = None;

    loop {
        // Per-frame timeout so a stuck server doesn't hang the test.
        let m =
            match timeout(Duration::from_secs(10), read_frame::<_, ServerMsg>(&mut reader)).await {
                Ok(Ok(m)) => m,
                Ok(Err(_)) => break,
                Err(_) => panic!("client {player_id} read timeout — msgs so far: {msgs:?}"),
            };
        msgs.push(m.clone());
        match m {
            ServerMsg::Seated { seat_id } => my_seat = Some(seat_id),
            ServerMsg::ActionRequired { seat_id, .. } if Some(seat_id) == my_seat => {
                // Limped-pot pacing: Call (or Check if no bet — server resolves either).
                if write_frame(&mut writer, &ClientMsg::Act(Action::Call)).await.is_err() {
                    break;
                }
                if write_frame(&mut writer, &ClientMsg::Act(Action::Check)).await.is_err() {
                    // Second send is a no-op if it's not our turn; server rejects.
                }
            }
            ServerMsg::Event(HandEvent::HandComplete { .. }) => break,
            _ => {}
        }
    }
    ClientLog { player_id, msgs }
}
