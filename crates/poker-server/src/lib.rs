//! # poker-server
//!
//! Authoritative NLHE game server.
//!
//! ## Topology
//!
//! - **Connection layer** ([`connection`]): one tokio task per WebSocket
//!   connection (over TLS). Reads framed [`poker_protocol::ClientMsg`]s,
//!   forwards them to the lobby or [`actors::TableActor`] over `mpsc`. Has its
//!   own writer task that drains a per-conn `mpsc<ServerMsg>` to the socket.
//! - **Lobby actor** ([`actors::LobbyActor`]): single `tokio::task`, single inbox.
//!   Holds pending connections until enough are present to seat a table, then
//!   spawns a [`actors::TableActor`] and hands the connections over.
//! - **Table actor** ([`actors::TableActor`]): single `tokio::task` owning a
//!   `poker_engine::state::TableState`. Processes seat / action / disconnect
//!   commands, broadcasts public events to every seat at the table, and delivers
//!   private hole-card messages to the owning seat.
//!
//! There is **no shared mutable state**. Inter-task communication is `mpsc` +
//! `oneshot` only. Sharding by `table_id` across machines is the same pattern
//! with the inbox routed over the network instead of locally.
//!
//! ## Transport
//!
//! WebSocket over TLS, mandatory. Server generates a self-signed cert on startup
//! and logs the SHA-256 fingerprint. See [`tls`] for the cert story and the path
//! to production CA-issued certificates.
//!
//! ## Boundary
//!
//! - [`Server::start`]: bind a TCP listener, set up TLS, spawn the accept loop.
//! - Tests can also grab the server's [`LobbyHandle`] directly via `server.lobby`.

#![forbid(unsafe_code)]

pub mod actors;
pub mod connection;
pub mod tls;

use std::net::SocketAddr;
use std::sync::Arc;

use thiserror::Error;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tracing::{error, info};

pub use crate::actors::{lobby_target_size, LobbyHandle, LobbyMsg};

/// Server-side error.
#[derive(Debug, Error)]
pub enum ServerError {
    /// Bind failed.
    #[error("bind {addr}: {source}")]
    Bind {
        /// Address we tried to bind to.
        addr: SocketAddr,
        /// Underlying IO error.
        source: std::io::Error,
    },
    /// TLS setup failed.
    #[error("tls: {0}")]
    Tls(#[from] tls::TlsSetupError),
}

/// Top-level server handle. Holds onto the accept-loop task so callers can `await`
/// or drop it to shut everything down.
pub struct Server {
    /// Address the listener bound to.
    pub addr: SocketAddr,
    /// Handle to the lobby — useful for tests that want to talk to it directly.
    pub lobby: LobbyHandle,
    /// SHA-256 fingerprint of the server's TLS certificate (lowercase hex). Pin
    /// this on the client (or set `PP_TRUST_FINGERPRINT` to it).
    pub cert_fingerprint: String,
    accept_task: tokio::task::JoinHandle<()>,
}

impl Server {
    /// Spawn a lobby with default play-money stakes (10/20, 1000 starting chips,
    /// 3-handed table). Returns a handle the connection layer can forward to.
    #[must_use]
    pub fn spawn_lobby() -> LobbyHandle {
        actors::LobbyActor::spawn()
    }

    /// Bind a TCP listener, build TLS material, and spawn the accept loop.
    /// Returns once the listener is up and accepting; the rest happens on
    /// background tasks. The server stays alive for as long as the returned
    /// handle is held.
    pub async fn start(addr: SocketAddr) -> Result<Self, ServerError> {
        let listener =
            TcpListener::bind(addr).await.map_err(|source| ServerError::Bind { addr, source })?;
        let actual = listener.local_addr().unwrap_or(addr);
        let (tls_config, fingerprint) = tls::generate_self_signed_server_config()?;
        info!(
            %actual,
            fingerprint = %fingerprint,
            "poker-server listening (wss); pin this fingerprint on the client"
        );
        let acceptor = TlsAcceptor::from(tls_config);
        let lobby = Self::spawn_lobby();
        let lobby_for_loop = lobby.clone();
        let acceptor_for_loop = Arc::new(acceptor);
        let accept_task = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, peer)) => {
                        let lobby = lobby_for_loop.clone();
                        let acceptor = Arc::clone(&acceptor_for_loop);
                        tokio::spawn(async move {
                            connection::handle_connection(stream, peer, lobby, acceptor).await;
                        });
                    }
                    Err(e) => {
                        error!(error = %e, "accept error");
                    }
                }
            }
        });
        Ok(Self { addr: actual, lobby, cert_fingerprint: fingerprint, accept_task })
    }

    /// Cancel the accept loop. Existing connections continue.
    pub fn shutdown(self) {
        self.accept_task.abort();
    }
}
