//! Binary entry point for `poker-server`.
//!
//! Boots a tokio runtime, brings up tracing, parses `BIND_ADDR` from the env (default
//! `127.0.0.1:9999`), and starts the TCP accept loop. The server stays alive until the
//! process gets `SIGINT` or `SIGTERM`.

#![forbid(unsafe_code)]
// Binary entry: panicking on bad config / fatal startup errors is the right
// behaviour. The lints below are noise in a `main`.
#![allow(clippy::print_stderr, clippy::expect_used, clippy::unwrap_used)]

use std::net::SocketAddr;

use tokio::signal;
use tracing::info;
use tracing_subscriber::{fmt, EnvFilter};

#[tokio::main]
async fn main() {
    fmt::Subscriber::builder()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let addr: SocketAddr = std::env::var("BIND_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:9999".to_owned())
        .parse()
        .expect("BIND_ADDR must be a host:port literal");

    let server = match poker_server::Server::start(addr).await {
        Ok(s) => s,
        Err(e) => {
            eprintln!("startup failed: {e}");
            std::process::exit(1);
        }
    };
    info!(addr = %server.addr, "ready");

    // Wait for Ctrl-C / SIGTERM.
    #[cfg(unix)]
    {
        use signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = signal::ctrl_c() => info!("ctrl-c received"),
            _ = term.recv() => info!("SIGTERM received"),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = signal::ctrl_c().await;
        info!("ctrl-c received");
    }

    server.shutdown();
    info!("bye");
}
