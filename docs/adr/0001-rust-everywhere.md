# ADR-0001: Rust everywhere

- **Status:** Accepted
- **Date:** 2026-05-18
- **Deciders:** matthew

## Context

The product is an online multiplayer NLHE poker room. We need:

- A native Mac client with sub-frame-budget input handling and tight memory.
- A server that hosts tens of thousands of tables per node with predictable latency (no GC pauses).
- A shared definition of poker rules and the wire protocol — implementing them twice (once per side) is a known source of bugs in real-time game products.

User candidates considered: Rust, Go, Swift (+ Rust core), TypeScript/Node.

## Decision

Use Rust for **every** layer: `poker-engine`, `poker-protocol`, `poker-server`, `poker-client`, `poker-testkit`. No Go service, no Swift shell, no TS anywhere on the hot path.

## Consequences

- **Positive:**
  - One language for the whole stack — engineers move between layers freely.
  - Engine and protocol crates are *literally* shared between client and server. Game rules cannot drift.
  - No GC. Predictable tail latency on the server, smooth frame pacing on the client.
  - `forbid(unsafe_code)` in our crates gives strong memory-safety guarantees.
  - Excellent testing & fuzzing tooling (`proptest`, `cargo-fuzz`).
- **Negative:**
  - Slower iteration speed than TS for UI changes (we accept this: poker UIs are not where the product wins).
  - Smaller hiring pool than Go or TS. Mitigated by the small team size needed and the long-term clarity of the codebase.
- **Neutral:**
  - Build times are non-trivial. We use a fat workspace + sccache in CI to keep this under control.

## Alternatives considered

- **Go server + Rust client.** Cleaner concurrency story for the server, but loses the *shared engine crate* — the engine would need to be reimplemented or run via cgo. Either path is worse than Rust on both sides.
- **Swift client + Rust core via FFI.** Most "Mac native" feel, but adds an FFI boundary, a second build system, and a second language for what is mostly OpenGL/Metal rendering anyway. We get most of the win with pure Rust + winit + AppKit FFI where strictly needed.
- **TypeScript anywhere.** Real-time poker servers need predictable latency under load. V8 GC pauses and Node's single-thread event loop make this a poor fit at our scale target.
