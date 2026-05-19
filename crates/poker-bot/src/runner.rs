//! Bot runner: connects, maintains a [`TableSnapshot`], dispatches to a
//! [`Strategy`] when the server says it's our turn.
//!
//! [`run_bot`] is the only public entry point. It returns when the connection
//! drops (the server shut down, we kicked the bot, etc.).

// The main match in `run_bot` explicitly enumerates every `ServerMsg` variant
// and gives some of them empty bodies (e.g. `Welcome`, `Pong`). Keeping each
// arm broken out documents the protocol coverage at the cost of a clippy
// `match_same_arms` warning we deliberately accept here.
#![allow(clippy::match_same_arms)]

use std::net::SocketAddr;
use std::sync::Arc;

use futures_util::StreamExt;
use poker_engine::state::PlayerId;
use poker_protocol::{read_msg, write_msg, ClientMsg, ServerMsg, PROTOCOL_VERSION};
use rustls::pki_types::ServerName;
use thiserror::Error;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tracing::{debug, info, warn};

use crate::snapshot::TableSnapshot;
use crate::strategy::Strategy;
use crate::tls::insecure_client_config;

/// Things that can go wrong before the bot connects. Once connected we
/// just log and exit on errors — the bot's job is to play, not retry.
#[derive(Debug, Error)]
pub enum BotError {
    /// TCP connect failed.
    #[error("tcp connect to {addr}: {source}")]
    TcpConnect {
        /// Address.
        addr: SocketAddr,
        /// Underlying IO error.
        source: std::io::Error,
    },
    /// TLS handshake failed.
    #[error("tls handshake: {0}")]
    Tls(String),
    /// WebSocket handshake failed.
    #[error("ws handshake: {0}")]
    Ws(String),
    /// Frame send/recv error before we entered the play loop.
    #[error("transport: {0}")]
    Transport(String),
    /// Bad server name (shouldn't happen with literal IPs).
    #[error("bad server name: {0}")]
    BadServerName(String),
}

/// Run a bot until the connection drops.
///
/// `token` is sent verbatim in `ClientMsg::Hello`. For dev-mode servers
/// (no `PP_JWT_SECRET`) this is just the decimal player id as a string.
pub async fn run_bot(
    addr: SocketAddr,
    player_id: PlayerId,
    token: String,
    mut strategy: Box<dyn Strategy>,
) -> Result<(), BotError> {
    let bot_name = strategy.name();
    info!(?player_id, strategy = bot_name, %addr, "bot connecting");

    // TCP → TLS → WebSocket → Hello → JoinTable.
    let tcp =
        TcpStream::connect(addr).await.map_err(|source| BotError::TcpConnect { addr, source })?;
    let _ = tcp.set_nodelay(true);

    let server_name = ServerName::try_from(addr.ip().to_string())
        .or_else(|_| ServerName::try_from("localhost"))
        .map_err(|e| BotError::BadServerName(e.to_string()))?;
    let connector = TlsConnector::from(Arc::new(insecure_client_config()));
    let tls =
        connector.connect(server_name, tcp).await.map_err(|e| BotError::Tls(e.to_string()))?;

    let url = format!("wss://{addr}/poker");
    let (ws, _resp) =
        tokio_tungstenite::client_async(url, tls).await.map_err(|e| BotError::Ws(e.to_string()))?;
    let (mut writer, mut reader) = ws.split();

    write_msg(&mut writer, &ClientMsg::Hello { protocol_version: PROTOCOL_VERSION, token })
        .await
        .map_err(|e| BotError::Transport(e.to_string()))?;
    write_msg(&mut writer, &ClientMsg::JoinTable)
        .await
        .map_err(|e| BotError::Transport(e.to_string()))?;

    // Play loop: read, update snapshot, decide on ActionRequired.
    let mut snap = TableSnapshot::new();
    snap.set_player_id(player_id);

    loop {
        let msg: ServerMsg = match read_msg(&mut reader).await {
            Ok(m) => m,
            Err(e) => {
                debug!(?player_id, strategy = bot_name, "read ended: {e}");
                return Ok(());
            }
        };
        match msg {
            ServerMsg::Welcome { .. } => {}
            ServerMsg::Seated { seat_id } => {
                snap.set_my_seat(seat_id);
                info!(?player_id, strategy = bot_name, ?seat_id, "seated");
            }
            ServerMsg::HoleCards { cards, .. } => {
                snap.set_hole_cards(cards);
            }
            ServerMsg::Event(event) => {
                snap.apply_event(&event);
            }
            ServerMsg::ActionRequired { seat_id, .. } => {
                if snap.my_seat != Some(seat_id) {
                    continue;
                }
                let action = strategy.decide(&snap);
                debug!(?player_id, strategy = bot_name, ?action, "decided");
                if let Err(e) = write_msg(&mut writer, &ClientMsg::Act(action)).await {
                    warn!(?player_id, "write failed: {e}");
                    return Ok(());
                }
            }
            ServerMsg::Pong => {}
            ServerMsg::Error(e) => {
                warn!(?player_id, strategy = bot_name, "server error: {e}");
            }
        }
    }
}
