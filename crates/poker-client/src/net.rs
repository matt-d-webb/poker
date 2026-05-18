//! Network worker for the poker client. Speaks WebSocket-over-TLS to the server.
//!
//! Runs in its own dedicated `std::thread` hosting a single-threaded tokio runtime.
//! Communicates with the UI via two `mpsc` channels:
//!
//! - `GuiToNet`: actions the UI wants to send to the server.
//! - `NetToGui`: messages from the server (and connection-status updates) for the UI.
//!
//! The UI thread is non-blocking — every frame it drains `NetToGui` and pushes any
//! pending `GuiToNet`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::thread;

use futures_util::StreamExt;
use poker_engine::state::{Action, PlayerId};
use poker_protocol::{read_msg, write_msg, ClientMsg, ServerMsg, PROTOCOL_VERSION};
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio::runtime::Builder;
use tokio::sync::mpsc;
use tokio_rustls::TlsConnector;

use crate::tls::insecure_client_config;

/// What the UI sends to the network worker.
#[derive(Debug, Clone)]
pub enum GuiToNet {
    /// Try to connect to a server and identify.
    Connect {
        /// Server address.
        addr: SocketAddr,
        /// Player to identify as.
        player_id: PlayerId,
    },
    /// Sit at the open table.
    JoinTable,
    /// Take an action in the current hand.
    Act(Action),
    /// Hard quit.
    Disconnect,
}

/// What the network worker sends to the UI.
#[derive(Debug, Clone)]
pub enum NetToGui {
    /// Connection state change.
    Status(String),
    /// A successful read from the server.
    Server(ServerMsg),
    /// IO/protocol error; connection has dropped.
    Disconnected(String),
}

/// Pair of channel endpoints the UI keeps.
pub struct NetHandle {
    /// UI → worker.
    pub tx: mpsc::UnboundedSender<GuiToNet>,
    /// Worker → UI.
    pub rx: mpsc::UnboundedReceiver<NetToGui>,
}

/// Spawn the network thread.
#[must_use]
pub fn spawn_network_thread() -> NetHandle {
    let (gui_tx, gui_rx) = mpsc::unbounded_channel::<GuiToNet>();
    let (net_tx, net_rx) = mpsc::unbounded_channel::<NetToGui>();

    if let Err(e) = thread::Builder::new().name("poker-client-net".into()).spawn(move || {
        let rt = match Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => {
                let _ = net_tx.send(NetToGui::Disconnected(format!("runtime build: {e}")));
                return;
            }
        };
        rt.block_on(net_main(gui_rx, net_tx));
    }) {
        tracing::error!(error = %e, "failed to spawn net thread");
    }
    NetHandle { tx: gui_tx, rx: net_rx }
}

async fn net_main(
    mut gui_rx: mpsc::UnboundedReceiver<GuiToNet>,
    net_tx: mpsc::UnboundedSender<NetToGui>,
) {
    // Wait for a Connect command.
    let (addr, player_id) = loop {
        let Some(cmd) = gui_rx.recv().await else {
            return;
        };
        if let GuiToNet::Connect { addr, player_id } = cmd {
            break (addr, player_id);
        }
    };

    let _ = net_tx.send(NetToGui::Status(format!("connecting to {addr}…")));
    let tcp = match TcpStream::connect(addr).await {
        Ok(s) => s,
        Err(e) => {
            let _ = net_tx.send(NetToGui::Disconnected(format!("tcp connect failed: {e}")));
            return;
        }
    };
    let _ = tcp.set_nodelay(true);

    // TLS handshake. We always SNI as the IP literal we connected to so the
    // server's self-signed cert (which has `localhost` and `127.0.0.1` as SANs)
    // matches at least one — but our verifier doesn't care anyway.
    let server_name =
        ServerName::try_from(addr.ip().to_string()).or_else(|_| ServerName::try_from("localhost"));
    let Ok(server_name) = server_name else {
        let _ = net_tx.send(NetToGui::Disconnected("bad server name".to_owned()));
        return;
    };
    let tls_config = Arc::new(insecure_client_config());
    let connector = TlsConnector::from(tls_config);
    let tls = match connector.connect(server_name, tcp).await {
        Ok(t) => t,
        Err(e) => {
            let _ = net_tx.send(NetToGui::Disconnected(format!("tls handshake: {e}")));
            return;
        }
    };

    // WebSocket handshake.
    let url = format!("wss://{addr}/poker");
    let (ws, _resp) = match tokio_tungstenite::client_async(url, tls).await {
        Ok(r) => r,
        Err(e) => {
            let _ = net_tx.send(NetToGui::Disconnected(format!("ws handshake: {e}")));
            return;
        }
    };
    let (mut writer, mut reader) = ws.split();

    // Send Hello immediately. In dev mode the server accepts the literal
    // player_id as the token. Set `PP_AUTH_TOKEN` in the env to send a real
    // JWT instead — the client doesn't care which it is.
    let token = std::env::var("PP_AUTH_TOKEN").unwrap_or_else(|_| player_id.0.to_string());
    if let Err(e) =
        write_msg(&mut writer, &ClientMsg::Hello { protocol_version: PROTOCOL_VERSION, token })
            .await
    {
        let _ = net_tx.send(NetToGui::Disconnected(format!("write hello: {e}")));
        return;
    }
    let _ = net_tx.send(NetToGui::Status("connected".to_owned()));

    // Reader task.
    let net_tx_reader = net_tx.clone();
    let reader_task = tokio::spawn(async move {
        loop {
            match read_msg::<_, ServerMsg>(&mut reader).await {
                Ok(msg) => {
                    if net_tx_reader.send(NetToGui::Server(msg)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = net_tx_reader.send(NetToGui::Disconnected(format!("read: {e}")));
                    break;
                }
            }
        }
    });

    // Writer task.
    let writer_task = tokio::spawn(async move {
        while let Some(cmd) = gui_rx.recv().await {
            let to_send: Option<ClientMsg> = match cmd {
                GuiToNet::Connect { .. } => None,
                GuiToNet::JoinTable => Some(ClientMsg::JoinTable),
                GuiToNet::Act(a) => Some(ClientMsg::Act(a)),
                GuiToNet::Disconnect => return,
            };
            if let Some(msg) = to_send {
                if let Err(e) = write_msg(&mut writer, &msg).await {
                    let _ = net_tx.send(NetToGui::Disconnected(format!("write: {e}")));
                    return;
                }
            }
        }
    });

    tokio::select! {
        _ = reader_task => {},
        _ = writer_task => {},
    }
}
