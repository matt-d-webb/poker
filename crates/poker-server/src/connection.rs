//! Per-connection handler. WebSocket-over-TLS.
//!
//! Each accepted socket:
//! 1. Gets wrapped in a `TlsStream` via `tokio-rustls`.
//! 2. Performs a WebSocket handshake via `tokio-tungstenite`.
//! 3. Splits into reader / writer halves; each runs as its own task.
//! 4. Routes incoming `ClientMsg`s to the lobby; drains an outbound
//!    `mpsc<ServerMsg>` to the wire.

// `handle_connection` is a single linear flow (handshake → dispatch loop) that
// reads more naturally as one function than as a chain of helpers. Skip the
// length lint here.
#![allow(clippy::too_many_lines)]

use std::net::SocketAddr;
use std::sync::Arc;

use futures_util::StreamExt;
use poker_engine::state::PlayerId;
use poker_protocol::{read_msg, write_msg, ClientMsg, FrameError, ServerMsg, PROTOCOL_VERSION};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};

use crate::actors::LobbyHandle;
use crate::auth::TokenConfig;

/// Bytes of outbound queue per connection.
const OUT_QUEUE: usize = 32;

/// Top-level connection driver. Returns when the connection closes.
///
/// `token_config` is `Some(…)` in prod (JWTs validated against the configured
/// signing key) and `None` in dev mode (the token is parsed as a literal
/// decimal `player_id`).
pub async fn handle_connection(
    stream: TcpStream,
    peer: SocketAddr,
    lobby: LobbyHandle,
    acceptor: Arc<TlsAcceptor>,
    token_config: Option<Arc<TokenConfig>>,
) {
    debug!(%peer, "accepted (tcp)");
    if let Err(e) = stream.set_nodelay(true) {
        warn!(%peer, ?e, "set_nodelay failed");
    }
    // TLS handshake.
    let tls = match acceptor.accept(stream).await {
        Ok(s) => s,
        Err(e) => {
            warn!(%peer, error = %e, "tls handshake failed");
            return;
        }
    };
    // WebSocket handshake.
    let ws = match tokio_tungstenite::accept_async(tls).await {
        Ok(w) => w,
        Err(e) => {
            warn!(%peer, error = %e, "ws handshake failed");
            return;
        }
    };
    let (writer, reader) = ws.split();
    let mut reader = reader;
    let mut writer = writer;

    let (out_tx, mut out_rx) = mpsc::channel::<ServerMsg>(OUT_QUEUE);

    // Writer task.
    let peer_writer = peer;
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if let Err(e) = write_msg(&mut writer, &msg).await {
                warn!(peer = %peer_writer, error = %e, "write failed");
                break;
            }
        }
        debug!(peer = %peer_writer, "writer done");
    });

    // Reader: parse + dispatch.
    let mut player_id: Option<PlayerId> = None;
    loop {
        let msg: ClientMsg = match read_msg(&mut reader).await {
            Ok(m) => m,
            Err(FrameError::Closed) => {
                debug!(%peer, "peer closed");
                break;
            }
            Err(e) => {
                warn!(%peer, error = %e, "read error");
                let _ = out_tx.send(ServerMsg::Error(format!("read error: {e}"))).await;
                break;
            }
        };

        match msg {
            ClientMsg::Hello { protocol_version, token } => {
                if protocol_version != PROTOCOL_VERSION {
                    let _ = out_tx
                        .send(ServerMsg::Error(format!(
                            "protocol mismatch: peer={protocol_version}, server={PROTOCOL_VERSION}"
                        )))
                        .await;
                    break;
                }
                // Resolve token → PlayerId. Prod: verify JWT. Dev: parse as decimal.
                let resolved = match &token_config {
                    Some(cfg) => crate::auth::verify_token(cfg, &token).map_err(|e| e.to_string()),
                    None => token
                        .parse::<u64>()
                        .map(PlayerId)
                        .map_err(|_| "dev-mode token must be a decimal player id".to_owned()),
                };
                let claimed = match resolved {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = out_tx.send(ServerMsg::Error(format!("auth: {e}"))).await;
                        break;
                    }
                };
                player_id = Some(claimed);
                let _ = out_tx
                    .send(ServerMsg::Welcome {
                        server_protocol_version: PROTOCOL_VERSION,
                        player_id: claimed,
                    })
                    .await;
                info!(%peer, ?claimed, "hello");
            }
            ClientMsg::JoinTable => {
                let Some(pid) = player_id else {
                    let _ = out_tx
                        .send(ServerMsg::Error("must Hello before JoinTable".to_owned()))
                        .await;
                    continue;
                };
                match lobby.seat(pid, out_tx.clone()).await {
                    Ok(seat_id) => {
                        info!(%peer, ?seat_id, "seated");
                    }
                    Err(e) => {
                        let _ = out_tx.send(ServerMsg::Error(e)).await;
                    }
                }
            }
            ClientMsg::Spectate => {
                if player_id.is_none() {
                    let _ = out_tx
                        .send(ServerMsg::Error("must Hello before Spectate".to_owned()))
                        .await;
                    continue;
                }
                if let Err(e) = lobby.spectate(out_tx.clone()).await {
                    let _ = out_tx.send(ServerMsg::Error(e)).await;
                } else {
                    info!(%peer, "spectator attached");
                }
            }
            ClientMsg::Act(action) => {
                let Some(pid) = player_id else {
                    let _ = out_tx.send(ServerMsg::Error("must Hello before Act".to_owned())).await;
                    continue;
                };
                if let Err(e) = lobby.forward_act(pid, action).await {
                    let _ = out_tx.send(ServerMsg::Error(e)).await;
                }
            }
            ClientMsg::Ping => {
                let _ = out_tx.send(ServerMsg::Pong).await;
            }
        }
    }

    // Tell the lobby immediately that the player has gone, so the table can
    // auto-fold their seat on the next turn rather than waiting for an mpsc
    // send to fail (which can be delayed by TCP buffering).
    if let Some(pid) = player_id {
        lobby.disconnect(pid).await;
    }

    drop(out_tx);
    let _ = writer_task.await;
    debug!(%peer, "connection closed");
}
