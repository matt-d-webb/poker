#!/usr/bin/env bash
#
# Boot a poker-server, fill the seats with bot opponents, and launch the
# native GUI client as player 101. When you close the GUI window, everything
# else shuts down too.
#
# Usage:
#   ./scripts/play.sh                                  # 2 call-bots vs you
#   ./scripts/play.sh --strategies aggressive,allin    # custom opponent mix
#   ./scripts/play.sh --bots 4                         # 4 bots → next table has you alone
#   PP_PROFILE=debug ./scripts/play.sh                 # faster build, slower runtime
#
# Logs land in a temp dir; the path is printed at startup.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR/.."

PROFILE="${PP_PROFILE:-release}"
ADDR="${PP_ADDR:-127.0.0.1:9999}"

# Defaults.
STRATEGIES=""
BOT_COUNT=2

# Parse our own args; pass everything else through to the GUI binary.
PASSTHROUGH=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --strategies) STRATEGIES="$2"; shift 2 ;;
        --bots)       BOT_COUNT="$2"; shift 2 ;;
        *)            PASSTHROUGH+=("$1"); shift ;;
    esac
done

LOG_DIR="$(mktemp -d -t pp.XXXXXX)"
echo "logs → $LOG_DIR"

echo
echo "[build] cargo build --$PROFILE -p poker-server -p poker-client -p poker-bot"
if [[ "$PROFILE" == "release" ]]; then
    cargo build --release -p poker-server -p poker-client -p poker-bot --example spawn
    BIN_DIR="target/release"
else
    cargo build -p poker-server -p poker-client -p poker-bot --example spawn
    BIN_DIR="target/debug"
fi

SERVER_BIN="$BIN_DIR/poker-server"
GUI_BIN="$BIN_DIR/poker-client"
SPAWN_BIN="$BIN_DIR/examples/spawn"

for bin in "$SERVER_BIN" "$GUI_BIN" "$SPAWN_BIN"; do
    if [[ ! -x "$bin" ]]; then
        echo "missing binary: $bin"
        exit 1
    fi
done

PIDS=()
cleanup() {
    echo
    echo "[cleanup] shutting down background processes…"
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

# Wait for port.
echo -n "[server] waiting for port"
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

FP_LINE="$(grep -m1 fingerprint "$LOG_DIR/server.log" 2>/dev/null || true)"
if [[ -n "$FP_LINE" ]]; then
    echo "[server] $FP_LINE"
fi

# Spawn the bots. If --strategies was given, that takes precedence over --bots.
if [[ -n "$STRATEGIES" ]]; then
    echo "[bots]   spawning: --strategies $STRATEGIES"
    SERVER="$ADDR" "$SPAWN_BIN" --strategies "$STRATEGIES" >"$LOG_DIR/bots.log" 2>&1 &
    PIDS+=("$!")
else
    echo "[bots]   spawning: --count $BOT_COUNT --strategy call"
    SERVER="$ADDR" "$SPAWN_BIN" --count "$BOT_COUNT" --strategy call \
        >"$LOG_DIR/bots.log" 2>&1 &
    PIDS+=("$!")
fi

sleep 0.5

cat <<'BANNER'

============================================================
  pp poker — opening the GUI as player 101
    1. The connect form is already filled in.
    2. Click "Connect" to take a seat — the hand starts when the
       lobby has its third player.
    3. Use the action bar at the bottom on your turn.
    4. Close the window to shut down everything.

  Tail logs (server / bots) live:
BANNER
echo "    tail -f $LOG_DIR/{server,bots}.log"
echo "============================================================"
echo

SERVER="$ADDR" RUST_LOG="${RUST_LOG:-info}" "$GUI_BIN" "${PASSTHROUGH[@]}"
