# pp

Online multiplayer No-Limit Texas Hold'em. Mac only. Pure Rust. Play money.

Designed to scale to tens of millions of monthly active users without rewriting the core.

## Read first

- [`ARCHITECTURE.md`](ARCHITECTURE.md) — system shape and load-bearing invariants.
- [`docs/adr/`](docs/adr/) — short, dated records of each significant decision.
- [`tasks/todo.md`](tasks/todo.md) — the build plan and current phase.

## Development

```bash
# Build everything
cargo build --workspace

# Run all tests
cargo test --workspace

# Lints (warnings are errors)
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

## Workspace layout

```
crates/
  poker-engine/      pure: cards, evaluator, NLHE state machine. No IO.
  poker-protocol/    shared wire types, postcard binary serialization
  poker-server/      tokio service, actor-per-table, postgres + redis
  poker-client/      Mac .app: winit + wgpu (Metal)
  poker-testkit/     fixtures, simulated clients, fake clock
```

## Status

Phase 0 — foundations. See [`tasks/todo.md`](tasks/todo.md) for what's next.
