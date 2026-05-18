# Lessons

Captured patterns from corrections, surprises, and successes during this project. Review at session start. One entry per pattern, dated.

## 2026-05-18 — `[T; 5]` is not "obviously a reference"

**Pattern:** Clippy's `trivially_copy_pass_by_ref` nursery lint fires on `&[Rank; 5]` parameters because the array is only 5 bytes and copying is cheaper than dereferencing. I wrote `fn detect_straight(ranks: &[Rank; 5])` from instinct ("arrays are big, take by reference") and had to undo it.

**Rule:** For small `Copy` types under ~8 bytes — including small `[u8; N]` and `[Rank; N]` arrays — pass by value. Clippy will catch this but the lint is a noise source we can avoid up-front.

## 2026-05-18 — Don't reach for Cactus Kev by default

**Pattern:** The poker-evaluator literature is dominated by lookup-table approaches (Cactus Kev, 2+2, OMP). They are 10-50× faster but require ~14KB-32MB of precomputed tables and meaningfully more code to audit. For an online-poker server we evaluate hands once at showdown, not millions of times per second.

**Rule:** Pick the evaluator strategy based on the actual call-rate the caller produces, not on the algorithm's reputation. The direct categoriser is the right v1 default. Only swap in lookup tables when a profiler points at evaluation; the function signatures don't change either way.
