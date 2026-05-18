# Architecture

A Mac-only, online multiplayer No-Limit Texas Hold'em poker app. Pure Rust everywhere. Designed to scale to tens of millions of monthly active users without rewriting the core.

This document is the single source of truth for *what* the system is and *why*. Detailed *how* lives in [`docs/adr/`](docs/adr/) (one short markdown file per significant decision).

---

## System diagram

```
                ┌─────────────────────┐
                │   poker-client      │
                │   (Mac .app)        │
                │                     │
                │  winit + wgpu       │
                │     │               │
                │     │ tokio worker  │
                │     ▼               │
                │  poker-protocol ◄───┼──── shared crate
                │  poker-engine   ◄───┼──── shared crate
                └─────────┬───────────┘
                          │ WebSocket + TLS 1.3
                          │ postcard binary frames
                          ▼
        ┌─────────────────────────────────────────────┐
        │              poker-server                   │
        │                                             │
        │   ┌─────────────┐    ┌──────────────────┐  │
        │   │ Connection  │───►│  Lobby actor     │  │
        │   │ acceptors   │    └──────────────────┘  │
        │   │ (stateless) │            │             │
        │   └─────────────┘            ▼             │
        │                  ┌────────────────────┐    │
        │                  │ Table actor #N     │    │
        │                  │ (one tokio::task,  │    │
        │                  │  owns engine state)│    │
        │                  └────────────────────┘    │
        │                          │   │             │
        │                          │   │             │
        │     ┌────────────────────┘   └──────────┐  │
        │     ▼                                   ▼  │
        │  PostgreSQL                       Redis    │
        │  (accounts, ledger,           Streams      │
        │   hand histories)             (event bus)  │
        └─────────────────────────────────────────────┘
```

---

## Crate map

| Crate              | Role                                                                  | IO? | async? |
|--------------------|-----------------------------------------------------------------------|-----|--------|
| `poker-engine`     | Cards, hand evaluator, NLHE state machine. Pure functions.            | No  | No     |
| `poker-protocol`   | Versioned wire types. Postcard serialization.                         | No  | No     |
| `poker-server`     | Authoritative game server. Tokio actor-per-table. Postgres + Redis.   | Yes | Yes    |
| `poker-client`     | Native Mac .app. winit + wgpu (Metal). Tokio worker thread.           | Yes | Yes    |
| `poker-testkit`    | Test-only: fixtures, simulated clients, fake clock.                   | No  | No     |

The engine and protocol crates compile into *both* the client and the server. Game rules and the wire format have one source of truth.

---

## Load-bearing invariants

These six invariants are what make the codebase scale — both to traffic and to engineers. Loosening any of them requires an ADR.

1. **Server is authoritative for all game state.** The client never decides anything about the pot, the deck, or another player's view. It can request actions and render state it's pushed — that's it.
2. **`poker-engine` is pure.** No IO, no async, no clock, no RNG owned inside. Every public function is `fn(state, input) -> (state, events)` or similar. This is what makes hands replayable, the codebase testable, and disputes auditable.
3. **One actor per table.** Each table is a single `tokio::task` with an `mpsc` inbox. The task owns its `TableState`; no other code touches it. Zero locks on the hot path.
4. **Commit-reveal RNG on every deal.** Server publishes `blake3(seed || deal_order)` *before* dealing, publishes `seed` at showdown. Provably-fair without the complexity of mental-poker protocols.
5. **Binary wire protocol, versioned.** Postcard frames prefixed with `u16` protocol version. No JSON on the hot path. Receivers reject unknown versions before parsing.
6. **Engine and protocol are shared crates.** Client and server compile the same code — never reimplement rules or message shapes per side.

---

## Scaling model

For the 10M-MAU target, the system scales by **adding stateless connection nodes** and **sharding table actors by `table_id`** across a fleet.

- A typical 9-max NLHE table is a few KB of state and trivial CPU. A modern box can host tens of thousands of concurrent tables.
- Connection acceptors are stateless — load-balanced freely, no sticky sessions needed at the LB layer (the *server* knows where to forward a player's messages).
- Postgres scales with read replicas for hand-history queries; the write-path is per-hand append, well within single-primary throughput at any realistic load.
- Redis Streams provide the live event bus for spectators and out-of-band consumers (HUDs, audit pipelines).

The two things that would *not* scale this way and that we deliberately avoided:

- **Shared mutable state across tasks.** We have none. Each table's state lives in one task.
- **A monolithic game loop.** We have N independent table actors, not one global tick.

---

## Out of scope for v1

- Real-money play. Architecture doesn't change, but compliance is a separate workstream.
- Tournaments (cash games only).
- Multi-variant. NLHE only. The engine is designed so PLO can be added later without forcing rewrites elsewhere, but we're not going to *prove* that until v2.
- Mobile, Windows, Linux clients. Mac only.
- Anti-collusion / bot-detection analysis pipelines. The data model supports them; the pipeline is future work.

---

## ADR index

- [ADR-0001 — Rust everywhere](docs/adr/0001-rust-everywhere.md)
- [ADR-0002 — Actor-per-table concurrency](docs/adr/0002-actor-per-table.md)

When you make a significant choice, add an ADR. They are short, dated, and immutable (supersede with a new ADR rather than editing an old one).
