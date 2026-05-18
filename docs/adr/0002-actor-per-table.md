# ADR-0002: Actor-per-table concurrency

- **Status:** Accepted
- **Date:** 2026-05-18
- **Deciders:** matthew

## Context

The server must host many concurrent tables. Choices:

1. **Global game loop.** One scheduler ticks all tables. Familiar pattern, but a single hot path becomes the scaling ceiling.
2. **Shared-state + locks.** Each request takes a lock on the relevant table. Simple to reason about with few tables, painful at scale.
3. **Actor-per-table.** Each table is its own task with an inbox. State is owned by exactly one task at any moment.

## Decision

Every table is a single `tokio::task` with an `mpsc` inbox. Connections forward incoming messages to the right table's inbox; the table emits outgoing events back through subscriber channels. The task owns `poker_engine::state::TableState`; no other code holds a reference.

Sharding: a consistent-hash function maps `table_id` to a server node. The connection layer routes accordingly. To scale horizontally we add nodes — table-level work never crosses nodes.

## Consequences

- **Positive:**
  - Zero locks on the hot path. No deadlocks, no priority inversions, no cache-line ping-pong between cores.
  - Each table is independent — one slow table cannot stall others (tokio scheduler isolates).
  - Trivial to reason about: a table's state at time T is the result of replaying its inbox up to T.
  - Hot tables can be migrated between nodes by serializing the actor state and replaying recent events on the new node.
- **Negative:**
  - Inter-table operations (e.g., a multi-table tournament) require explicit coordination via a higher-level actor. Out of v1 scope but on the radar.
  - Backpressure is per-inbox; we must size inboxes and define what to do when one fills (drop connection, kick player to lobby).
- **Neutral:**
  - We use `tokio::sync::mpsc` (not crossbeam or others) so we stay in one runtime.

## Alternatives considered

- **Global tick scheduler.** Becomes the single bottleneck once table count rises. Also makes per-table backpressure awkward.
- **`Arc<Mutex<Table>>` per table.** Works, but every action takes a lock and lock-acquisition contention shows up at high concurrency. The actor model gives us the same semantics with strictly better characteristics.
- **Async generators / future-per-hand.** Considered but rejected — each hand spanning thousands of awaits would complicate cancellation and shutdown semantics. A long-lived task per table with a state-machine inside is simpler.
