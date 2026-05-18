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

## Phase 1 — `poker-engine` core types  *(done — see review)*

- [x] `Card`, `Rank`, `Suit`, `Deck` (no shuffle — that's the server's job)
- [x] `Hand` (5- and 7-card evaluator)
- [x] Property tests (`proptest`): determinism, permutation invariance, flush invariant, rank ordering
- [x] Exhaustive cross-check: all 2,598,960 5-card hands classify into a category whose count matches the reference distribution
- [ ] ~~Cactus Kev / 2+2 lookup-table evaluator~~ *(deferred — see review)*
- [ ] ~~Benchmarks: `< 50ns` per 7-card evaluation target~~ *(deferred — see review)*

## Phase 2 — `poker-engine` NLHE state machine  *(done — see review)*

- [x] `TableState` state machine: `PreDeal → Preflop → Flop → Turn → River → Showdown → Complete`
- [x] `apply(state, action) -> Result<(NewState, Vec<Event>), Error>`
- [x] Side pots (`Pot::from_contributions`) with same-eligibility merging
- [x] All-in handling (regular + short all-in that doesn't reopen action)
- [x] Determinism: replay test (same seed + actions → identical events)
- [x] Integration tests: full hand from blinds through showdown
- [ ] ~~Sit-out / timeout~~ *(deferred, not in v1 scope)*
- [ ] ~~proptest pot conservation property~~ *(integration tests cover chip-conservation; proptest can come later)*

## Phase 3 — `poker-protocol`  *(done — see review)*

- [x] `ClientMsg` / `ServerMsg` enums with `u16` version prefix
- [x] Postcard binary serialization
- [x] Length-prefixed frame codec with [`MAX_FRAME_BYTES`] guard
- [x] Async `read_frame` / `write_frame` over tokio
- [x] Roundtrip tests, version-mismatch rejection, length-prefix invariants
- [ ] ~~`poker-testkit`: simulated client driver~~ *(end-to-end test absorbed this; testkit stays empty until something else needs it)*
- [ ] ~~Fuzz target for protocol decoder~~ *(future hardening)*

## Phase 4 — `poker-server` MVP  *(done — see review)*

- [x] tokio runtime + tracing + `BIND_ADDR` env config
- [x] Lobby actor + Table actor (`(Handle + Msg + Actor)` pattern)
- [x] Per-connection task with reader/writer split
- [x] One playable table per batch of 3 players, no persistence
- [x] Commit-reveal RNG plumbed end-to-end (`getrandom` → engine seed → blake3 commit)
- [x] Integration test: 3 real TCP clients play a full hand end-to-end
- [x] `poker-client-cli` example for hands-on connect/play
- [ ] ~~WebSocket transport~~ *(plain TCP for v1 is simpler and proves the same architecture; WebSocket is a thin swap at the connection layer)*
- [ ] ~~TLS~~ *(transport hardening; deferred to Phase 5)*
- [ ] ~~Persistence (Postgres / Redis)~~ *(Phase 5)*
- [ ] ~~Real auth~~ *(Phase 5)*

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

### Phase 1 review — 2026-05-18

**Delivered:** [`crates/poker-engine/src/card.rs`](../crates/poker-engine/src/card.rs) and [`crates/poker-engine/src/hand.rs`](../crates/poker-engine/src/hand.rs). 34 tests pass; `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` are all green.

**Key correctness signal:** [`exhaustive_5_card_distribution_matches_reference`](../crates/poker-engine/src/hand.rs) iterates every one of the 2,598,960 distinct 5-card hands and confirms the per-category counts match the published reference (1,302,540 high-card / 1,098,240 pair / … / 40 straight flush). If the evaluator misclassified even one hand in either direction, the totals would be off. Runs in <200ms in the test profile.

**Two items deferred vs the original plan, deliberately:**

1. **Cactus Kev / 2+2 lookup-table evaluator.** Replaced with a direct categoriser (sort ranks, count groups, detect straight + flush, pattern-match). Reason: at the only place we evaluate hands in the *server* hot path — showdown — we do it once per hand, not millions of times. Cactus Kev's ~10-50× speedup buys nothing here while costing ~32MB of precomputed tables and significantly harder-to-audit code. The fast evaluator can drop in behind the existing [`evaluate_5`](../crates/poker-engine/src/hand.rs) / [`evaluate_7`](../crates/poker-engine/src/hand.rs) signatures without breaking callers if equity/solver work ever appears on the profiler. This is documented in the module docstring at [`crates/poker-engine/src/hand.rs`](../crates/poker-engine/src/hand.rs).

2. **`< 50ns` benchmark target.** Removed because that target was tied to a lookup-table evaluator. The direct categoriser sits at ~hundreds of ns per 5-card eval and ~few μs per 7-card eval — irrelevant to online-play performance. We'll add `criterion` benches only when we have a perf-sensitive caller to justify the threshold.

**Design notes worth capturing:**

- `HandRank` is `(category, [Rank; 5])` with `derive(Ord)`. Lex order on the tiebreak array does the right thing for every category because each category fills the slots in descending importance and pads the rest with `Rank::Two`. No special-case comparison code is needed.
- The wheel straight (A-2-3-4-5) is the only place an Ace plays low. The convention is to record the top of the wheel as `Rank::Five`, which makes ordering between straights purely a function of the top rank.
- `Card::index()` / `from_index()` are bijective over `0..52`, verified by test, useful for compact bitset representations later.

### Phase 2 review — 2026-05-18

**Delivered:** `crates/poker-engine/src/state/` as a 5-file submodule ([mod.rs](../crates/poker-engine/src/state/mod.rs), [types.rs](../crates/poker-engine/src/state/types.rs), [seat.rs](../crates/poker-engine/src/state/seat.rs), [shuffle.rs](../crates/poker-engine/src/state/shuffle.rs), [pot.rs](../crates/poker-engine/src/state/pot.rs), [table.rs](../crates/poker-engine/src/state/table.rs)), an integration-test file ([tests/full_hand.rs](../crates/poker-engine/tests/full_hand.rs)), and a hands-on CLI ([examples/play_hand.rs](../crates/poker-engine/examples/play_hand.rs)). 56 tests pass — 42 lib + 14 integration. `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` all clean.

**End-to-end demo:**

```
cargo run --example play_hand                 # scripted hand → showdown
cargo run --example play_hand -- fold fold    # everyone folds to BB
cargo run --example play_hand -- raise:80 fold call check check check check check check check check
```

The CLI prints every event the engine emits — hand start, blinds posted, hole cards dealt, every action, burns, board cards, showdown ranks, pot award, seed reveal. Same seed + same actions = bit-for-bit identical output, hand after hand.

**Key design choices worth flagging:**

1. **Functional state-machine API.** Every transition takes `self` by value and returns `(Self, Vec<HandEvent>)`. No interior mutability, no shared state, no callbacks. The server's actor task just does `let (state, events) = state.apply(action)?;` and the events get fanned out. Replays are `state.fold(actions, apply)`.

2. **Three different "next seat" predicates.** Conflating them caused one engine bug that the play_hand CLI surfaced before any test did: postflop first-to-act was picking the folded SB because the helper accepted "has chips" rather than "currently active". Fixed by `next_seat_where(seats, from, predicate)` with three named callers. See the lessons file.

3. **Short all-in does not reopen action.** A standard NLHE rule that's easy to get wrong. If a player goes all-in for less than the current bet, their commitment doesn't update `last_raise`, and players who already acted don't get to act again. Encoded in [`apply_resolved`](../crates/poker-engine/src/state/table.rs) for `ResolvedAction::AllIn`.

4. **Commit-reveal RNG plumbed through.** [`commit_seed`](../crates/poker-engine/src/state/shuffle.rs) hashes the seed; the hash goes out in `HandStarted`; the seed itself is revealed in `HandComplete`. Anyone with the event log can verify the deck order matches `shuffled_deck(seed)`.

5. **`expect()` policy.** Engine-internal-invariant `.expect("…")` is allowed inside [state/table.rs](../crates/poker-engine/src/state/table.rs) (documented at the top). Boundary methods return `Result`s for actual user-input errors. The lint stays strict for callers outside the engine.

**Deferred (still in v1 backlog but not blocking next phases):**

- proptest pot-conservation property (integration tests already verify chip conservation per hand; proptest would generalise it across random action sequences — worth adding but the cost-benefit is lower now).
- Sit-outs / time banks / mid-hand player events — these are presence/server concerns not table-state concerns.
- A faster evaluator behind the same API (still deferred from Phase 1).

### Phase 3+4 review — 2026-05-18

**Delivered**: `poker-protocol` ([crates/poker-protocol/src/lib.rs](../crates/poker-protocol/src/lib.rs)) with `ClientMsg`/`ServerMsg`/frame codec, and `poker-server` (lobby + table actors, TCP connection layer, runnable `poker-server` binary). End-to-end integration test ([crates/poker-server/tests/end_to_end.rs](../crates/poker-server/tests/end_to_end.rs)) spawns the server on an ephemeral TCP port and runs three real `TcpStream` clients through a complete hand to showdown — proving the actor-per-table architecture end-to-end with zero shared mutable state. A `poker-client-cli` example lets you point a process at a running server and watch the events stream in.

**Verification**: 62 tests passing across the workspace (42 engine lib + 14 engine integration + 5 protocol + 1 server end-to-end + others). `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, all green.

**Demo path (try it):**

```bash
# Terminal 1
cargo run -p poker-server

# Terminals 2, 3, 4 — in any order, server seats the first 3
cargo run -p poker-server --example client_cli -- 101 call
cargo run -p poker-server --example client_cli -- 102 call
cargo run -p poker-server --example client_cli -- 103 call
```

**Key architectural choices worth flagging:**

1. **Plain TCP + length-prefixed binary frames, not WebSocket.** Same actor logic; WebSocket is a thin connection-layer swap. The proof point we want from this phase is the actor model, not the transport. ADR-worthy if we keep TCP long-term; for v1 it's a deliberate scope cut.

2. **`Option<TableState>` in the table actor.** The engine's `apply` consumes `self` by value (the functional API that makes replays trivial). To use it from `&mut self` actor code we `.take()` the inner state, transition, and put the new state back. Validation happens *before* the take so errors don't lose state. Captured as a lesson because this took one real failed test to find.

3. **Lobby is the dispatcher for `Act`.** The MVP routes Action commands through the lobby (single `HashMap` lookup) instead of giving each connection a `TableHandle` directly. Simple, scales fine to one-box, and migrates cleanly to per-table sharding later (the lookup becomes a hash on `table_id`).

4. **`ServerMsg::ActionRequired` as the turn-driver.** Clients don't maintain a shadow `TableState`; the server broadcasts a `ActionRequired { hand_id, seat_id }` after every state advance, and clients gate their `Act` sends on receiving one addressed to them. Saves the entire class of "did I correctly mirror the engine state" bugs on the client side.

5. **Engine `apply` consumes `self` was the right call.** The actor-side `Option` dance is a small price for the engine to be functionally pure (replays, audits, snapshots are trivial). I considered refactoring to `&mut self` but the actor cost is small while the engine-purity win is big.

**Deferred (in backlog):**

- WebSocket + TLS transport (Phase 5).
- PostgreSQL persistence + Redis event bus (Phase 5).
- Real auth: signed JWT, Argon2id password hashing (Phase 5).
- Fuzz target for the protocol decoder.
- Multi-hand sessions (a table currently exits after one hand).
- Sit-out / re-buy / leave-mid-hand.

### Lessons

- Captured in [tasks/lessons.md](lessons.md).
