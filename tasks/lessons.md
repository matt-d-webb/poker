# Lessons

Captured patterns from corrections, surprises, and successes during this project. Review at session start. One entry per pattern, dated.

## 2026-05-18 — `[T; 5]` is not "obviously a reference"

**Pattern:** Clippy's `trivially_copy_pass_by_ref` nursery lint fires on `&[Rank; 5]` parameters because the array is only 5 bytes and copying is cheaper than dereferencing. I wrote `fn detect_straight(ranks: &[Rank; 5])` from instinct ("arrays are big, take by reference") and had to undo it.

**Rule:** For small `Copy` types under ~8 bytes — including small `[u8; N]` and `[Rank; N]` arrays — pass by value. Clippy will catch this but the lint is a noise source we can avoid up-front.

## 2026-05-18 — Don't reach for Cactus Kev by default

**Pattern:** The poker-evaluator literature is dominated by lookup-table approaches (Cactus Kev, 2+2, OMP). They are 10-50× faster but require ~14KB-32MB of precomputed tables and meaningfully more code to audit. For an online-poker server we evaluate hands once at showdown, not millions of times per second.

**Rule:** Pick the evaluator strategy based on the actual call-rate the caller produces, not on the algorithm's reputation. The direct categoriser is the right v1 default. Only swap in lookup tables when a profiler points at evaluation; the function signatures don't change either way.

## 2026-05-18 — Three semantically-different "next seat" predicates

**Pattern:** While building the state machine I wrote a single `next_active_seat(seats, from)` helper with a permissive predicate (`stack > 0 || in_hand`). It silently returned folded-but-chipped seats when asked for the postflop first-to-act. The bug was invisible to my unit tests (which only had folds in spots that happened to be skipped naturally) and was only caught when I ran the play_hand CLI and saw "seat cannot act (status not Active)" after a fold.

**Rule:** Predicates that look obvious can be load-bearing. When a helper has multiple callers, name the predicate or pass it explicitly: `next_seat_where(seats, from, |s| s.can_act())`. Don't write a swiss-army "is this seat relevant" function. The three distinct semantics — chipped / in-hand / active — are not interchangeable, and silent conflation produces bugs that pass tests until a real run surfaces them.

**Corollary:** Run the CLI / dev binary once during the build phase even if all tests pass. Tests prove what they test; a real end-to-end run surfaces categories of bugs that no individual test thought to check.

## 2026-05-18 — `.expect()` is the right tool for engine-internal invariants

**Pattern:** Workspace lints have `expect_used = "warn"` which becomes `-D warnings` in CI. The poker engine's state machine has many `.expect("seat exists")` / `.expect("deck has cards")` calls that *cannot* fail given the engine's invariants. Replacing them with `unwrap_or_else(|| unreachable!())` or hand-rolled `match` arms is uglier and no safer.

**Rule:** Treat `expect_used` / `unwrap_used` as a *boundary* lint. Allow them at the module level inside engine internals where invariants are statically guaranteed, with a top-of-file comment explaining the policy. Keep them strict at boundary methods that take user input — those must return `Result`. See the lint-policy block at the top of [crates/poker-engine/src/state/table.rs](../crates/poker-engine/src/state/table.rs).

## 2026-05-18 — Consuming-API meets `&mut self` actor: use `Option<T>` + `take()`

**Pattern:** The poker engine's `TableState::apply(self, ...) -> (Self, Vec<Event>)` is functional by design. The server's `TableActor` is `&mut self`. To call apply, I had to `std::mem::replace(&mut self.state, placeholder)` — and my placeholder used `TableState::new(vec![], ...)` which always errors because empty seats are invalid. The actor panicked the first time it tried to start a hand. Three TCP clients sat connected with `Welcome` + `Seated` and then ... nothing. Took one real run to surface.

**Rule:** When a `&mut self` method needs to call a consuming API on a struct field, use `Option<T>` for the field and `.take()` / put-back. Avoid `mem::replace` with a "valid placeholder" — placeholders for non-trivial types tend to also be invalid, and the bug only surfaces on the unhappy path. Validate inputs *before* the `.take()` so errors don't lose state. See [crates/poker-server/src/actors.rs](../crates/poker-server/src/actors.rs) for the pattern.

## 2026-05-18 — End-to-end test catches actor bugs the unit tests can't

**Pattern:** The engine has 56 tests including a 2.6M-hand cross-check. None of them caught the actor's "placeholder fail" panic — because the engine is correct in isolation. The bug was in *how* the actor used the engine. The end-to-end test caught it on the first run.

**Rule:** Every layer of the stack needs a test that exercises *the next layer up*. Unit tests on the engine prove the engine. Integration tests on the actor (with real channels, real concurrency) prove the actor. Integration tests on the network stack (with real TCP, real sockets) prove the network stack. Skipping a level lets bugs slip through into the next phase where they're more expensive to find.
