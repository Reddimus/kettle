#!/usr/bin/env bash
# Repro harness for the Terminator-style right-click
# context menu.
#
# Launches a real kettle window, drives xdotool to right-click 320px
# in and 240px down from its top-left corner, waits a beat for the menu
# to paint, then captures the fixture window via scrot. The resulting
# PNG lands in target/menu-shots/ for diffing against prior runs as
# further context-menu work lands.
#
# Why interactive rather than --screenshot-menu:
#   kettle's --screenshot-menu flag renders a synthetic context menu at
#   a fixed position for a deterministic PNG; it doesn't drive real UI
#   state. xdotool + scrot let us exercise the actual mouse path the
#   user takes.
#
# Exits early when:
#   - neither $DISPLAY nor $WAYLAND_DISPLAY is set (skips on CI / headless)
#   - scrot or xdotool aren't on PATH (fails with an install hint)
#   - the kettle binary isn't built yet (fails with a `cargo build` hint)
#
# Usage:
#   ./scripts/menu-screenshot.sh                       # captures default
#   ./scripts/menu-screenshot.sh --name baseline       # named output
#   ./scripts/menu-screenshot.sh --hold                # leave kettle running
#                                                       so the operator can
#                                                       drive it manually.

set -euo pipefail

NAME="menu"
HOLD=0
while [ $# -gt 0 ]; do
    case "$1" in
        --name) NAME="$2"; shift 2 ;;
        --hold) HOLD=1; shift ;;
        -h|--help)
            sed -n '2,30p' "$0"
            exit 0
            ;;
        *) echo "unknown arg: $1" >&2; exit 2 ;;
    esac
done

# --- Preflight ------------------------------------------------------

if [ -z "${DISPLAY:-}" ] && [ -z "${WAYLAND_DISPLAY:-}" ]; then
    echo "menu-screenshot: no \$DISPLAY (or \$WAYLAND_DISPLAY) — headless env, skipping." >&2
    exit 0
fi

for tool in scrot xdotool; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "menu-screenshot: missing \`$tool\`. Install with: sudo apt install scrot xdotool" >&2
        exit 1
    fi
done

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
KETTLE_BIN="$REPO_ROOT/target/release/kettle"
if [ ! -x "$KETTLE_BIN" ]; then
    if [ -x "$REPO_ROOT/target/debug/kettle" ]; then
        KETTLE_BIN="$REPO_ROOT/target/debug/kettle"
    else
        echo "menu-screenshot: kettle binary not built. Run \`cargo build --release -p kettle\` first." >&2
        exit 1
    fi
fi

OUT_DIR="$REPO_ROOT/target/menu-shots"
mkdir -p "$OUT_DIR"
TS="$(date +%Y%m%d-%H%M%S)"
OUT_PATH="$OUT_DIR/${NAME}-${TS}.png"

# --- Drive ---------------------------------------------------------

echo "menu-screenshot: launching $KETTLE_BIN" >&2
"$KETTLE_BIN" --new-process &
KETTLE_PID=$!

cleanup() {
    if [ "$HOLD" -ne 1 ] && kill -0 "$KETTLE_PID" 2>/dev/null; then
        kill "$KETTLE_PID" 2>/dev/null || true
        wait "$KETTLE_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT

# Wait up to ten seconds for a visible X11 window owned by the fixture.
WID=""
for ((attempt = 0; attempt < 100; attempt++)); do
    if ! kill -0 "$KETTLE_PID" 2>/dev/null; then
        break
    fi
    WID="$(xdotool search --onlyvisible --pid "$KETTLE_PID" 2>/dev/null | head -n1 || true)"
    if [ -n "$WID" ]; then
        break
    fi
    sleep 0.1
done
if [ -z "$WID" ]; then
    echo "menu-screenshot: couldn't find a visible window owned by kettle PID=$KETTLE_PID" >&2
    exit 1
fi

xdotool windowactivate --sync "$WID"
xdotool windowsize --sync "$WID" 1280 720 2>/dev/null || true

# Compute window geometry — right-click 320px in from left, 240px down
# from top so the menu has room to open downward + rightward.
eval "$(xdotool getwindowgeometry --shell "$WID")"
CLICK_X=$((X + 320))
CLICK_Y=$((Y + 240))

xdotool mousemove "$CLICK_X" "$CLICK_Y" click 3

# Wait for the menu to render its first frame.
sleep 0.35

scrot -o --window "$WID" "$OUT_PATH"
echo "menu-screenshot: wrote $OUT_PATH" >&2

if [ "$HOLD" -eq 1 ]; then
    echo "menu-screenshot: --hold set; kettle PID=$KETTLE_PID still running. Press Enter to terminate." >&2
    read -r _
    HOLD=0
fi
