//! Native macOS NLHE poker client.
//!
//! Built on `winit` + `wgpu` (Metal) + `egui` via `eframe`. Pure-Rust top to bottom:
//! no Swift shell, no web layer. wgpu's Metal backend talks to AppKit/MetalKit; the
//! event loop runs on the AppKit main runloop.
//!
//! Run with `cargo run -p poker-client` after a `poker-server` is up
//! (default expected at 127.0.0.1:9999 — change via the UI's `server` field
//! or `SERVER=host:port`).

#![forbid(unsafe_code)]
#![allow(clippy::print_stderr, clippy::expect_used, clippy::unwrap_used)]

use eframe::NativeOptions;
use tracing_subscriber::{fmt, EnvFilter};

fn main() -> eframe::Result<()> {
    fmt::Subscriber::builder()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let options = NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("pp — poker client")
            .with_inner_size([960.0, 720.0])
            .with_min_inner_size([640.0, 480.0]),
        // Use the wgpu backend explicitly. eframe picks the right wgpu backend per
        // platform; on macOS that's Metal.
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native("pp", options, Box::new(|_cc| Ok(Box::new(poker_client::PokerApp::new()))))
}
