//! # poker-client
//!
//! Native macOS NLHE poker client.
//!
//! ## Stack
//!
//! - **Windowing & event loop**: `winit` via `eframe`.
//! - **Rendering**: `wgpu` with the Metal backend via `eframe`. wgpu's Metal backend
//!   talks to AppKit/MetalKit — there is no hidden web layer.
//! - **UI**: `egui` immediate-mode widgets, GPU-rendered through wgpu.
//! - **Networking**: a tokio runtime running on a worker thread. Communicates with
//!   the UI via `mpsc` channels — the UI never blocks on network IO.
//!
//! ## Architecture
//!
//! Two threads, one channel pair:
//!
//! ```text
//!   ┌──────────────────┐   GuiToNet (mpsc)   ┌────────────────────┐
//!   │   UI thread      │ ──────────────────► │   Network thread   │
//!   │   (winit + egui  │                      │   (tokio runtime,  │
//!   │   on main)       │ ◄────────────────── │   TCP to server)   │
//!   └──────────────────┘   NetToGui (mpsc)   └────────────────────┘
//! ```
//!
//! The UI thread polls its `NetToGui` receiver each frame (non-blocking) and
//! mutates its local [`AppState`]. User clicks push `GuiToNet` messages which the
//! network thread forwards to the server.

#![forbid(unsafe_code)]

pub mod app;
pub mod net;
pub mod state;
pub mod tls;

pub use app::PokerApp;
pub use net::{spawn_network_thread, GuiToNet, NetToGui};
pub use state::AppState;
