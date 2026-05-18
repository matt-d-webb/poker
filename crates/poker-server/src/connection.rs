//! Per-connection TCP handler.
//!
//! Each accepted socket gets a single `tokio::task` (`handle_connection`). It owns:
//! - A reader half: parses `ClientMsg`s and forwards them to the right actor.
//! - A writer half: drains an `mpsc<ServerMsg>` to the wire.
//!
//! The connection task is "dumb" — it doesn't hold game state. It just routes:
//! - `Hello`  → handshake reply, remember player id.
//! - `JoinTable` → ask the lobby for a seat; on success store the [`TableHandle`].
//! - `Act`    → forward to the stored table handle (if any).
//! - `Ping`   → reply with `Pong`.

use std::net::SocketAddr;

use poker_engine::state::PlayerId;
use poker_protocol::{read_frame, write_frame, ClientMsg, FrameError, ServerMsg, PROTOCOL_VERSION};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::actors::LobbyHandle;

/// Bytes of outbound queue per connection. Small but enough to absorb burst writes
/// (a hand has a few dozen events tops).
const OUT_QUEUE: usize = 32;

/// Top-level connection driver. Returns when the connection closes.
pub async fn handle_connection(stream: TcpStream, peer: SocketAddr, lobby: LobbyHandle) {
    debug!(%peer, "accepted");
    if let Err(e) = stream.set_nodelay(true) {
        warn!(%peer, ?e, "set_nodelay failed");
    }
    let (mut reader, mut writer) = stream.into_split();

    let (out_tx, mut out_rx) = mpsc::channel::<ServerMsg>(OUT_QUEUE);

    // Writer task: drain out_rx → wire.
    let peer_writer = peer;
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if let Err(e) = write_frame(&mut writer, &msg).await {
                warn!(peer = %peer_writer, error = %e, "write failed");
                break;
            }
        }
        debug!(peer = %peer_writer, "writer done");
    });

    // Reader: parse + dispatch.
    let mut player_id: Option<PlayerId> = None;
    loop {
        let msg: ClientMsg = match read_frame(&mut reader).await {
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
            ClientMsg::Hello { protocol_version, player_id: claimed } => {
                if protocol_version != PROTOCOL_VERSION {
                    let _ = out_tx
                        .send(ServerMsg::Error(format!(
                            "protocol mismatch: peer={protocol_version}, server={PROTOCOL_VERSION}"
                        )))
                        .await;
                    break;
                }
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
                        // Note: ServerMsg::Seated has already been sent by the lobby.
                    }
                    Err(e) => {
                        let _ = out_tx.send(ServerMsg::Error(e)).await;
                    }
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

    drop(out_tx);
    let _ = writer_task.await;
    debug!(%peer, "connection closed");
}
