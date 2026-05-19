#!/usr/bin/env bash
#
# Pure-bot simulation: spawn the server and N bots playing each other.
# No human in the loop — useful for stress-testing the server and watching
# strategies interact. Defaults to 3 bots (matches the lobby's table size).
#
# Usage:
#   ./scripts/simulate.sh                                 # 3 callers
#   ./scripts/simulate.sh --strategies allin,call,fold    # specific mix
#   ./scripts/simulate.sh --count 6 --strategy random     # 6 random bots (2 tables)
#   ./scripts/simulate.sh --duration 30                   # stop after 30s
#
# Strategies: fold, call, allin, aggressive, random.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR/.."

PROFILE="${PP_PROFILE:-release}"
ADDR="${PP_ADDR:-127.0.0.1:9999}"

# Pass through unknown args to the bot spawner.
EXTRA_ARGS=("$@")
if [[ ${#EXTRA_ARGS[@]} -eq 0 ]]; then
    EXTRA_ARGS=("--count" "3" "--strategy" "call")
fi

LOG_DIR="$(mktemp -d -t pp.XXXXXX)"
echo "logs → $LOG_DIR"

echo
echo "[build] cargo build --$PROFILE -p poker-server -p poker-bot"
if [[ "$PROFILE" == "release" ]]; then
    cargo build --release -p poker-server -p poker-bot --example spawn
    BIN_DIR="target/release"
else
    cargo build -p poker-server -p poker-bot --example spawn
    BIN_DIR="target/debug"
fi

SERVER_BIN="$BIN_DIR/poker-server"
SPAWN_BIN="$BIN_DIR/examples/spawn"

PIDS=()
cleanup() {
    echo
    echo "[cleanup] shutting down…"
    for pid in "${PIDS[@]:-}"; do
        if [[ -n "${pid:-}" ]] && kill -0 "$pid" 2>/dev/null; then
            kill "$pid" 2>/dev/null || true
        fi
    done
    sleep 0.2
    for pid in "${PIDS[@]:-}"; do
        if [[ -n "${pid:-}" ]] && kill -0 "$pid" 2>/dev/null; then
            kill -9 "$pid" 2>/dev/null || true
        fi
    done
    echo "[cleanup] done. logs in $LOG_DIR"
}
trap cleanup EXIT INT TERM

echo
echo "[server] starting on $ADDR"
RUST_LOG="${RUST_LOG:-info}" BIND_ADDR="$ADDR" \
    "$SERVER_BIN" >"$LOG_DIR/server.log" 2>&1 &
SERVER_PID=$!
PIDS+=("$SERVER_PID")

for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    if nc -z "${ADDR%:*}" "${ADDR##*:}" 2>/dev/null; then break; fi
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        echo "[server] died — see $LOG_DIR/server.log"
        exit 1
    fi
    sleep 0.1
done

echo
echo "[bots] launching with: ${EXTRA_ARGS[*]}"
echo "[bots] tailing log: $LOG_DIR/bots.log"
echo
SERVER="$ADDR" "$SPAWN_BIN" "${EXTRA_ARGS[@]}" 2>&1 | tee "$LOG_DIR/bots.log"
