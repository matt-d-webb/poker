-- Initial schema for poker-server persistence.
--
-- Apply with `sqlx migrate run --database-url $DATABASE_URL` once the server
-- has been wired to use `sqlx`. The wiring itself is the next step after this
-- file lands; the schema here is the contract.

-- ----- Accounts -----------------------------------------------------------
-- One row per registered player. `player_id` is the public identifier shipped
-- in protocol messages. `password_hash` is the Argon2id encoded hash produced
-- by `poker_server::auth::hash_password`. `chip_balance` is the player's
-- play-money balance (chips, not dollars).
CREATE TABLE accounts (
    player_id     BIGSERIAL PRIMARY KEY,
    username      TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    chip_balance  BIGINT NOT NULL DEFAULT 5000,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE UNIQUE INDEX accounts_username_lower_idx ON accounts (LOWER(username));

-- ----- Hand histories -----------------------------------------------------
-- Append-only. One row per hand, with the event log captured as a JSONB array
-- of `HandEvent`s and the RNG seed for replay/audit. `commit` matches the
-- pre-deal commit broadcast in `HandEvent::HandStarted`.
--
-- This is the authoritative record for dispute resolution. Never UPDATE or
-- DELETE; revisions arrive as new rows pointing at the original via
-- `superseded_hand_id` if/when we add corrections (out of scope for v1).
CREATE TABLE hand_histories (
    hand_id        BIGSERIAL PRIMARY KEY,
    table_id       BIGINT NOT NULL,
    started_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    completed_at   TIMESTAMPTZ,
    commit         BYTEA NOT NULL,
    seed           BYTEA NOT NULL,
    events         JSONB NOT NULL,
    final_stacks   JSONB NOT NULL  -- {seat_id: stack_after_hand}
);

CREATE INDEX hand_histories_table_started_idx
    ON hand_histories (table_id, started_at DESC);

-- ----- Ledger entries ----------------------------------------------------
-- Per-hand chip changes per seat. Lets us reconstruct any player's balance
-- by summing their entries. The accounts.chip_balance column above is the
-- materialised view of this — kept in lockstep at the end of each hand.
CREATE TABLE ledger_entries (
    id             BIGSERIAL PRIMARY KEY,
    player_id      BIGINT NOT NULL REFERENCES accounts(player_id),
    hand_id        BIGINT NOT NULL REFERENCES hand_histories(hand_id),
    delta          BIGINT NOT NULL,  -- positive = won chips, negative = lost
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX ledger_player_idx ON ledger_entries (player_id, created_at DESC);
