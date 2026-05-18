//! Binary entry point for `poker-server`. Implemented in Phase 4.

#![forbid(unsafe_code)]

fn main() {
    // Phase 4 will wire up tokio runtime, tracing, config, and the connection acceptor.
    // Until then, exit with a clear non-zero code so it's obvious nothing is wired up.
    std::process::exit(2);
}
