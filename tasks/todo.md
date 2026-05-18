# pp — Build Plan

A Mac-only, online multiplayer No-Limit Texas Hold'em poker app. Pure Rust everywhere. Play-money v1. Architected to scale to tens of millions of MAU.

## Locked decisions (2026-05-18)

- **Game scope (v1):** NLHE only.
- **Mode:** Play-money. No KYC, no licensing, no payments.
- **Client:** Pure native Rust on macOS — `winit` + `wgpu` (Metal). No Swift shell. Universal binary.
- **Server:** Rust + tokio. Actor-per-table. WebSocket-over-TLS for v1 (QUIC later).
- **Shared core:** `poker-engine` + `poker-protocol` compiled into both client and server.
- **Wire format:** postcard (binary), versioned.
- **Persistence:** PostgreSQL (sqlx) + Redis Streams (event bus).
- **RNG:** OS CSPRNG with commit-reveal (provably-fair).

## Load-bearing invariants

1. Server is authoritative for all game state.
2. `poker-engine` is pure: no IO, no async, no clock.
3. Each table = one `tokio::task` with an `mpsc` inbox. No locks on the hot path.
4. Commit-reveal on every deal.
5. Binary wire protocol, versioned. No JSON on the hot path.
6. Engine + protocol crates are shared client/server.

## Phase 0 — Foundations  *(this PR)*

- [ ] Git repo + `.gitignore` + `rust-toolchain.toml` (pin stable)
- [ ] Workspace `Cargo.toml`
- [ ] Five empty crates compiling: `poker-engine`, `poker-protocol`, `poker-server`, `poker-client`, `poker-testkit`
- [ ] `ARCHITECTURE.md` at repo root
- [ ] ADR-0001: Rust everywhere
- [ ] ADR-0002: Actor-per-table concurrency
- [ ] GitHub Actions CI: `fmt`, `clippy -D warnings`, `test`, `cargo-deny`, `cargo-audit`
- [ ] `cargo build --workspace` green
- [ ] `cargo test --workspace` green (placeholder tests)

## Phase 1 — `poker-engine` core types

- [ ] `Card`, `Rank`, `Suit`, `Deck` (no shuffle — that's the server's job)
- [ ] `Hand` (7-card evaluator) — Cactus Kev / 2+2 style lookup table
- [ ] Property tests (`proptest`): hand-rank ordering is total, evaluator agrees with a brute-force reference on random samples
- [ ] Test vectors: all 7,462 unique 5-card hand classes
- [ ] Benchmarks: `< 50ns` per 7-card evaluation target

## Phase 2 — `poker-engine` NLHE state machine

- [ ] `Table` state machine: `WaitingForPlayers → DealHole → PreflopBet → … → Showdown → Payout`
- [ ] `apply(state, action) -> Result<(NewState, Vec<Event>), Error>`
- [ ] Side pots, all-in handling, sit-out/timeout
- [ ] Property tests for invariants: pot conservation, no negative stacks, side pots sum correctly, action order respected
- [ ] Determinism test: same `(seed, actions[])` → same outcome, always

## Phase 3 — `poker-protocol` + `poker-testkit`

- [ ] `ClientMsg` / `ServerMsg` enums with `u16` version prefix
- [ ] Postcard serialization round-trip tests
- [ ] Size-limit guards
- [ ] `poker-testkit`: simulated client driver, fixture loader, fake clock
- [ ] Fuzz target for protocol decoder

## Phase 4 — `poker-server` MVP (in-memory)

- [ ] tokio + axum WebSocket endpoint, TLS via rustls
- [ ] Connection actor + Table actor + Lobby actor
- [ ] One playable table, no persistence
- [ ] Commit-reveal RNG plumbed end-to-end
- [ ] Integration test: 6 simulated clients play a full hand

## Phase 5 — Persistence + Auth

- [ ] sqlx + PostgreSQL: `accounts`, `ledger`, `hand_histories`, `audit_log`
- [ ] Argon2id password hashing
- [ ] JWT access + refresh tokens
- [ ] Hand histories signed with server key
- [ ] Redis Streams for event bus

## Phase 6 — `poker-client` MVP

- [ ] `winit` + `wgpu` table renderer (basic green felt, cards, chips)
- [ ] tokio worker thread for networking
- [ ] Connect → sit → play → see showdown
- [ ] Codesign + notarize universal `.app`

## Out of scope for v1

- Real money, KYC/AML, payments
- Tournament structures (cash only)
- Multi-variant (no PLO, Stud, mixed)
- Mobile/Windows/Linux clients
- Anti-collusion/bot-detection pipeline (data model supports it; analysis comes later)
- Spectator mode, replays UI, achievements, social features

## Reviews & lessons

_Filled in as phases complete. Captures what changed vs the plan and why._
