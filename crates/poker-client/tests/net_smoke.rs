//! Smoke test for the client's network layer.
//!
//! Spawns the server in-process, brings up `spawn_network_thread`, sends a
//! `Connect` + `JoinTable`, and verifies the worker delivers `Welcome` + `Seated`
//! back to the UI channel. Proves the client/server can shake hands end-to-end
//! without needing the GUI.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::match_same_arms)]

use std::time::Duration;

use poker_client::{spawn_network_thread, GuiToNet, NetToGui};
use poker_engine::state::PlayerId;
use poker_protocol::ServerMsg;

#[tokio::test(flavor = "current_thread")]
async fn client_net_thread_handshakes_with_server() {
    let server =
        poker_server::Server::start("127.0.0.1:0".parse().unwrap()).await.expect("server boots");
    let addr = server.addr;

    let mut handle = spawn_network_thread();
    handle.tx.send(GuiToNet::Connect { addr, player_id: PlayerId(201) }).expect("send connect");
    handle.tx.send(GuiToNet::JoinTable).expect("send join");

    let mut saw_welcome = false;
    let mut saw_seated = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), handle.rx.recv()).await {
            Ok(Some(NetToGui::Server(ServerMsg::Welcome { .. }))) => saw_welcome = true,
            Ok(Some(NetToGui::Server(ServerMsg::Seated { .. }))) => saw_seated = true,
            Ok(Some(_)) => { /* status / other server msgs */ }
            Ok(None) => break,
            Err(_) => {}
        }
        if saw_welcome && saw_seated {
            break;
        }
    }
    assert!(saw_welcome, "did not receive Welcome");
    assert!(saw_seated, "did not receive Seated");
    server.shutdown();
}
