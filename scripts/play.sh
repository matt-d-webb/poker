#!/usr/bin/env bash
#
# Boot a poker-server, two auto-call bots, and the native GUI client as
# player 101. When you close the GUI window, everything else shuts down too.
#
# Usage:
#   ./scripts/play.sh                  # release build (snappy, ~1 min first time)
#   PP_PROFILE=debug ./scripts/play.sh # dev build (faster compile, slower run)
#
# Logs land in a temp dir; the path is printed at startup.

set -euo pipefail

# Resolve repo root regardless of where the script was invoked from.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR/.."

PROFILE="${PP_PROFILE:-release}"
ADDR="${PP_ADDR:-127.0.0.1:9999}"

LOG_DIR="$(mktemp -d -t pp.XXXXXX)"
echo "logs → $LOG_DIR"

# ---- Build everything up front, then run the prebuilt binaries -------------
echo
echo "[build] cargo build --$PROFILE -p poker-server -p poker-client --example client_cli"
if [[ "$PROFILE" == "release" ]]; then
    cargo build --release -p poker-server -p poker-client --example client_cli
    BIN_DIR="target/release"
else
    cargo build -p poker-server -p poker-client --example client_cli
    BIN_DIR="target/debug"
fi

SERVER_BIN="$BIN_DIR/poker-server"
GUI_BIN="$BIN_DIR/poker-client"
BOT_BIN="$BIN_DIR/examples/client_cli"

for bin in "$SERVER_BIN" "$GUI_BIN" "$BOT_BIN"; do
    if [[ ! -x "$bin" ]]; then
        echo "missing binary: $bin"
        exit 1
    fi
done

# ---- Cleanup: kill everything we spawned on any kind of exit ---------------
PIDS=()
cleanup() {
    echo
    echo "[cleanup] shutting down background processes…"
    for pid in "${PIDS[@]:-}"; do
        if [[ -n "${pid:-}" ]] && kill -0 "$pid" 2>/dev/null; then
            kill "$pid" 2>/dev/null || true
        fi
    done
    # Give them ~200ms to exit politely, then force.
    sleep 0.2
    for pid in "${PIDS[@]:-}"; do
        if [[ -n "${pid:-}" ]] && kill -0 "$pid" 2>/dev/null; then
            kill -9 "$pid" 2>/dev/null || true
        fi
    done
    echo "[cleanup] done. logs in $LOG_DIR"
}
trap cleanup EXIT INT TERM

# ---- 1. Start the server ---------------------------------------------------
echo
echo "[server] starting on $ADDR"
RUST_LOG="${RUST_LOG:-info}" BIND_ADDR="$ADDR" \
    "$SERVER_BIN" >"$LOG_DIR/server.log" 2>&1 &
SERVER_PID=$!
PIDS+=("$SERVER_PID")

# Wait for the server's port to accept connections, up to 5s.
echo -n "[server] waiting for port to accept connections"
for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 \
         21 22 23 24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40 \
         41 42 43 44 45 46 47 48 49 50; do
    if nc -z "${ADDR%:*}" "${ADDR##*:}" 2>/dev/null; then
        echo " (ready after $((i * 100))ms)"
        break
    fi
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        echo
        echo "[server] died on startup. check $LOG_DIR/server.log:"
        sed 's/^/  | /' "$LOG_DIR/server.log"
        exit 1
    fi
    echo -n "."
    sleep 0.1
done

# Surface the cert fingerprint from the server log so the user sees it.
FP_LINE="$(grep -m1 fingerprint "$LOG_DIR/server.log" 2>/dev/null || true)"
if [[ -n "$FP_LINE" ]]; then
    echo "[server] $FP_LINE"
fi

# ---- 2. Spawn 2 auto-call bots --------------------------------------------
for pid in 102 103; do
    echo "[bot]    starting player $pid (policy=call)"
    SERVER="$ADDR" "$BOT_BIN" "$pid" call >"$LOG_DIR/bot-$pid.log" 2>&1 &
    PIDS+=("$!")
done

# Give them a moment to connect before the GUI takes the third seat.
sleep 0.5

# ---- 3. Launch the GUI in the foreground ----------------------------------
cat <<'BANNER'

============================================================
  pp poker — opening the GUI as player 101
    1. The connect form is already filled in (127.0.0.1:9999, id 101).
    2. Click "Connect" to take the third seat — the hand starts immediately.
    3. Use the action bar at the bottom on your turn.
    4. Close the window to shut down everything.

  Logs (server / bot-102 / bot-103) are tailed live below the GUI:

BANNER
echo "    tail -f $LOG_DIR/{server,bot-102,bot-103}.log"
echo "============================================================"
echo

SERVER="$ADDR" RUST_LOG="${RUST_LOG:-info}" "$GUI_BIN"
