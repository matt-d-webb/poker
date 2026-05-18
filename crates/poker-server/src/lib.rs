//! # poker-server
//!
//! Authoritative NLHE game server.
//!
//! ## Topology
//!
//! - **Connection layer** ([`connection`]): one tokio task per TCP connection. Reads
//!   framed [`poker_protocol::ClientMsg`]s, forwards them to the [`lobby`] or
//!   [`actors::TableActor`] over `mpsc`. Has its own writer task that drains a per-conn
//!   `mpsc<ServerMsg>` to the socket.
//! - **Lobby actor** ([`actors::LobbyActor`]): single `tokio::task`, single inbox.
//!   Holds pending connections until enough are present to seat a table, then spawns
//!   a [`actors::TableActor`] and hands the connections over.
//! - **Table actor** ([`actors::TableActor`]): single `tokio::task` owning a
//!   `poker_engine::state::TableState`. Processes seat / action / disconnect commands,
//!   broadcasts public events to every seat at the table, and delivers private
//!   hole-card messages to the owning seat.
//!
//! There is **no shared mutable state**. The only communication between tasks is via
//! `mpsc` and `oneshot` channels. Add nodes by sharding `table_id` across machines —
//! the per-table model never needs to coordinate.
//!
//! ## Boundary
//!
//! Boundary methods that the binary's `main` and integration tests rely on:
//!
//! - [`Server::start`]: bind a TCP listener and spawn the accept loop.
//! - [`Server::spawn_lobby`]: spawn the lobby with default test stakes, return its handle.
//!
//! Everything else is internal implementation detail.

#![forbid(unsafe_code)]

pub mod actors;
pub mod connection;

use std::net::SocketAddr;

use thiserror::Error;
use tokio::net::TcpListener;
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
}

/// Top-level server handle. Holds onto the accept-loop task so callers can `await` it
/// or drop it to shut everything down.
pub struct Server {
    /// Address the listener bound to.
    pub addr: SocketAddr,
    /// Handle to the lobby — useful for tests that want to talk to it directly.
    pub lobby: LobbyHandle,
    accept_task: tokio::task::JoinHandle<()>,
}

impl Server {
    /// Spawn a lobby with default play-money stakes (10/20, 1000 starting chips,
    /// 3-handed table). Returns a handle the connection layer can forward to.
    pub fn spawn_lobby() -> LobbyHandle {
        actors::LobbyActor::spawn()
    }

    /// Bind a TCP listener and spawn the accept loop. Returns once the listener is up
    /// and accepting; ongoing work continues on background tasks.
    ///
    /// The server stays alive for as long as the returned handle is held.
    pub async fn start(addr: SocketAddr) -> Result<Self, ServerError> {
        let listener =
            TcpListener::bind(addr).await.map_err(|source| ServerError::Bind { addr, source })?;
        let actual = listener.local_addr().unwrap_or(addr);
        info!(%actual, "poker-server listening");
        let lobby = Self::spawn_lobby();
        let lobby_for_loop = lobby.clone();
        let accept_task = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, peer)) => {
                        let lobby = lobby_for_loop.clone();
                        tokio::spawn(connection::handle_connection(stream, peer, lobby));
                    }
                    Err(e) => {
                        error!(error = %e, "accept error");
                    }
                }
            }
        });
        Ok(Self { addr: actual, lobby, accept_task })
    }

    /// Cancel the accept loop. Existing connections continue.
    pub fn shutdown(self) {
        self.accept_task.abort();
    }
}
