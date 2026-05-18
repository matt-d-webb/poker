//! Native macOS NLHE poker client. Implemented in Phase 6.
//!
//! Rendering: `winit` window with a `wgpu` Metal surface. Networking runs on a tokio
//! worker thread so the render thread stays at frame budget.

#![forbid(unsafe_code)]

fn main() {
    // Phase 6 will open a winit window, bring up wgpu, and connect to the server.
    // Until then, exit with a clear non-zero code so it's obvious nothing is wired up.
    std::process::exit(2);
}
