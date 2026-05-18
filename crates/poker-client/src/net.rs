//! Network worker for the poker client.
//!
//! Runs in its own dedicated `std::thread` hosting a single-threaded tokio runtime.
//! Owns the TCP connection to the server. Communicates with the UI via two `mpsc`
//! channels:
//!
//! - `GuiToNet`: actions the UI wants to send to the server.
//! - `NetToGui`: messages from the server (and connection-status updates) for the UI.
//!
//! The UI thread is non-blocking — every frame it drains `NetToGui` and pushes any
//! pending `GuiToNet`.

use std::net::SocketAddr;
use std::thread;

use poker_engine::state::{Action, PlayerId};
use poker_protocol::{read_frame, write_frame, ClientMsg, ServerMsg, PROTOCOL_VERSION};
use tokio::net::TcpStream;
use tokio::runtime::Builder;
use tokio::sync::mpsc;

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

/// Pair of channel endpoints the UI keeps. Sending on `tx` reaches the worker;
/// receiving on `rx` returns updates.
pub struct NetHandle {
    /// UI → worker.
    pub tx: mpsc::UnboundedSender<GuiToNet>,
    /// Worker → UI.
    pub rx: mpsc::UnboundedReceiver<NetToGui>,
}

/// Spawn the network thread. The thread owns its own tokio runtime; the UI never
/// touches tokio directly. Returns immediately with the channel handle.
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
        // Couldn't even spawn the thread — surface to UI by dropping the receiver.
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
    let stream = match TcpStream::connect(addr).await {
        Ok(s) => s,
        Err(e) => {
            let _ = net_tx.send(NetToGui::Disconnected(format!("connect failed: {e}")));
            return;
        }
    };
    let _ = stream.set_nodelay(true);
    let (mut reader, mut writer) = stream.into_split();

    // Send Hello.
    if let Err(e) = write_frame(
        &mut writer,
        &ClientMsg::Hello { protocol_version: PROTOCOL_VERSION, player_id },
    )
    .await
    {
        let _ = net_tx.send(NetToGui::Disconnected(format!("write hello: {e}")));
        return;
    }
    let _ = net_tx.send(NetToGui::Status("connected".to_owned()));

    // Split into reader / writer tasks so they run concurrently.
    let net_tx_reader = net_tx.clone();
    let reader_task = tokio::spawn(async move {
        loop {
            match read_frame::<_, ServerMsg>(&mut reader).await {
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

    // Writer task: forward GuiToNet → wire.
    let writer_task = tokio::spawn(async move {
        while let Some(cmd) = gui_rx.recv().await {
            let to_send: Option<ClientMsg> = match cmd {
                GuiToNet::Connect { .. } => None, // already connected
                GuiToNet::JoinTable => Some(ClientMsg::JoinTable),
                GuiToNet::Act(a) => Some(ClientMsg::Act(a)),
                GuiToNet::Disconnect => return,
            };
            if let Some(msg) = to_send {
                if let Err(e) = write_frame(&mut writer, &msg).await {
                    let _ = net_tx.send(NetToGui::Disconnected(format!("write: {e}")));
                    return;
                }
            }
        }
    });

    // Wait for either side to finish.
    tokio::select! {
        _ = reader_task => {},
        _ = writer_task => {},
    }
}
