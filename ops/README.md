# Ops

## Database migrations

`ops/migrations/` contains the SQL schema for persistent server state. The
schema is final for v1; what's not yet wired is the runtime path that reads
and writes to it.

### What's persisted

- **accounts** — registered players, password hashes, current chip balance.
- **hand_histories** — append-only event logs of every completed hand, with
  the RNG seed revealed for replay/audit.
- **ledger_entries** — per-hand chip deltas per player. The `chip_balance`
  column on `accounts` is the materialised view of this.

### Production wire-up checklist

This is what's left to do *after* a real Postgres instance exists. None of
these are blocked on architecture; they all slot into the existing
[`actors::TableActor`](../crates/poker-server/src/actors.rs) and
[`connection`](../crates/poker-server/src/connection.rs) modules.

1. **Add `sqlx` to `poker-server`:**
   ```toml
   sqlx = { version = "0.8", features = ["runtime-tokio-rustls", "postgres", "macros", "json", "chrono"] }
   ```

2. **Create a connection pool at server boot.** In `Server::start`, read
   `DATABASE_URL` from the env, build a `PgPoolOptions::new().connect(&url)`,
   pass the `PgPool` into the lobby actor.

3. **Wire signup / signin protocol messages.** Add two `ClientMsg` variants:
   - `SignUp { username, password }` → server hashes via
     [`auth::hash_password`](../crates/poker-server/src/auth.rs), inserts the
     account, mints a JWT via [`auth::mint_token`], returns
     `ServerMsg::Token { token, expires_at }`.
   - `SignIn { username, password }` → look up account, verify with
     [`auth::verify_password`], mint and return the token.

4. **Switch `Hello` to require a real JWT in prod mode.** This is already
   wired — set `PP_JWT_SECRET` and the server validates JWTs via
   [`auth::verify_token`]. The protocol is identical; only the token semantics
   change. Dev mode (no `PP_JWT_SECRET`) continues to accept the literal
   `player_id`.

5. **Load player chip balance at seat time.** In
   [`actors::LobbyActor`](../crates/poker-server/src/actors.rs) when a player
   joins a table, query `accounts.chip_balance` and use it as the starting
   stack instead of the hard-coded `DEFAULT_STACK`.

6. **Persist on hand complete.** In
   [`actors::TableActor`](../crates/poker-server/src/actors.rs), once a hand
   completes:
   - Insert into `hand_histories` (with `commit`, `seed`, `events`,
     `final_stacks`).
   - Insert one `ledger_entries` row per seat with their `delta`.
   - `UPDATE accounts SET chip_balance = chip_balance + delta` for each.

   All three in a single `BEGIN ... COMMIT` so they're atomic.

7. **Optional: Redis event bus.** For spectator feeds, HUDs, and downstream
   audit pipelines, publish every `HandEvent` to a Redis Stream keyed by
   `table_id`. The schema and event types are already there — this is just an
   additional sink alongside the current `mpsc<ServerMsg>` broadcast.

### Why this is split out from the architecture work

The architecture is stable: actor-per-table, engine + protocol shared between
client and server, commit-reveal RNG, TLS + WebSocket transport. None of the
above changes that. They're the operational concerns (which DB host, which
secret manager, which Redis cluster) that a real deployment needs to decide
*before* the code can be exercised against live infrastructure.

The schema in `migrations/` is the long-lived contract — wiring is mechanical
once a DB exists.

## Operational env vars

| Variable                | Purpose                                  | Default            |
|-------------------------|------------------------------------------|--------------------|
| `BIND_ADDR`             | Listener address                         | `127.0.0.1:9999`   |
| `RUST_LOG`              | Tracing filter                           | `info`             |
| `PP_JWT_SECRET`         | HMAC signing key for session tokens      | unset (dev mode)   |
| `PP_JWT_LIFETIME_SECS`  | Token lifetime in seconds                | `86400`            |
| `DATABASE_URL`          | Postgres URL (once wired per checklist)  | unset (in-memory)  |
