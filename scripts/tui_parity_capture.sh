#!/bin/sh
# Capture the shipped binary's frame in a real terminal, for the
# terminal-parity audit (docs/reviews/tui-parity-audit.md).
#
#   scripts/tui_parity_capture.sh [out-dir]
#
# The goldens and the screenshot pipeline render the surface from the
# same `draw_in` path, but they render it into a buffer: they cannot
# show what a terminal does with the frame around it, and they cannot
# show what the surface does while a turn is *running* — the state
# every gap about "what the operator can see while it works" is about.
# This drives the real binary in a real terminal (tmux), against the
# scripted provider fixture, and writes what the terminal showed as
# text, so a reviewer can read the frame the operator read.
#
# It needs `tmux`, `python3` and the built binary
# (`cargo build -p eve-cli`). It writes into docs/reviews/ by default
# and never into the session root it reads.
set -eu

OUT="${1:-docs/reviews}"
HERE=$(cd "$(dirname "$0")/.." && pwd)
EVE="$HERE/target/debug/eve"
FIXTURE="$HERE/crates/eve-cli/tests/fixtures/mock_provider.py"
PORT="${EVE_PARITY_PORT:-8931}"
ROOT=$(mktemp -d "${TMPDIR:-/tmp}/eve-parity-capture.XXXXXX")
SESSION="eve-parity-$$"

if ! command -v tmux >/dev/null 2>&1; then
    echo "tmux is not installed: the live frames cannot be captured" >&2
    exit 2
fi
if ! command -v python3 >/dev/null 2>&1; then
    echo "python3 is not installed: the scripted provider cannot run" >&2
    exit 2
fi
if [ ! -x "$EVE" ]; then
    echo "the binary is not built: cargo build -p eve-cli" >&2
    exit 2
fi

mkdir -p "$OUT"
cleanup() {
    tmux kill-session -t "$SESSION" 2>/dev/null || true
    if [ -f "$ROOT/provider.pid" ]; then
        kill "$(cat "$ROOT/provider.pid")" 2>/dev/null || true
    fi
    rm -rf "$ROOT"
}
trap cleanup EXIT

# The scripted provider: one text fragment, three tool plans, one
# closing sentence.
start_provider() {
    if [ -f "$ROOT/provider.pid" ]; then
        kill "$(cat "$ROOT/provider.pid")" 2>/dev/null || true
        sleep 0.4
    fi
    python3 "$FIXTURE" "$PORT" > "$ROOT/provider.log" 2>&1 &
    echo $! > "$ROOT/provider.pid"
    sleep 1
}

# Wait for the surface to paint. A fixed sleep is a race: on a loaded
# host the first frame can land after the sleep, and the capture then
# records an empty pane. Polling the pane for content makes the
# capture a function of what the surface drew, not of the clock.
#
#   wait_for_paint <marker>   the pane must contain the marker
#   wait_for_paint ""         the pane must be non-blank
wait_for_paint() {
    marker="$1"
    waited=0
    while [ "$waited" -lt 150 ]; do
        if tmux capture-pane -t "$SESSION" -p 2>/dev/null | grep -qF -- "$marker"; then
            return 0
        fi
        sleep 0.2
        waited=$((waited + 1))
    done
    echo "the surface never painted the expected content ($marker)" >&2
    return 1
}

# A project with a few files, so the path completion has something to
# complete and the fs/read plan has a file to name.
mkdir -p "$ROOT/project"
printf 'hello project\n' > "$ROOT/project/README.md"

# The credential store and the model cache live beside each other: the
# catalog the picker reads is `catalog-<provider>.json` next to the
# credentials file, and a live provider with no cached model is
# refused ("run `eve models openai`").
: > "$ROOT/credentials.env"
chmod 600 "$ROOT/credentials.env"
printf '{"ids":["mock-model"]}\n' > "$ROOT/catalog-openai.json"

start_surface() {
    start_provider
    tmux kill-session -t "$SESSION" 2>/dev/null || true
    tmux new-session -d -s "$SESSION" -x 100 -y 30 -c "$ROOT/project" \
        -e HOME="$ROOT/home" \
        -e EVE_CREDENTIALS_FILE="$ROOT/credentials.env" \
        -e EVE_PROVIDER_OPENAI_API_KEY=key \
        -e EVE_PROVIDER_OPENAI_BASE_URL="http://127.0.0.1:$PORT/v1" \
        "$EVE"
    wait_for_paint "Ask anything"
}

start_surface
tmux capture-pane -t "$SESSION" -p > "$OUT/live-fresh-session.txt"

# A mistyped command: the error path an operator hits, and the state
# the operator's own screenshot shows after one.
tmux send-keys -t "$SESSION" -l "/mo"
wait_for_paint "completions"
tmux capture-pane -t "$SESSION" -p > "$OUT/live-completion-open.txt"
tmux send-keys -t "$SESSION" Enter
wait_for_paint "unknown session command"
tmux capture-pane -t "$SESSION" -p > "$OUT/live-after-bad-command.txt"

# A turn, and the tool call inside it: the surface while the provider
# is answering, and the surface while a call runs.
start_surface
tmux send-keys -t "$SESSION" -l "look at the project and run the tests"
tmux send-keys -t "$SESSION" Enter
sleep 2
tmux capture-pane -t "$SESSION" -p > "$OUT/live-turn-streaming.txt"
sleep 2
tmux capture-pane -t "$SESSION" -p > "$OUT/live-turn-approval.txt"
# Answer the approval, so the call runs, and look at the frame while
# it does.
tmux send-keys -t "$SESSION" -l "y"
sleep 2
tmux capture-pane -t "$SESSION" -p > "$OUT/live-call-running.txt"
# Escape while the call runs: the frame after it, and the frame once
# the call has finished on its own.
tmux send-keys -t "$SESSION" -l ""
tmux send-keys -t "$SESSION" Escape
sleep 1
tmux capture-pane -t "$SESSION" -p > "$OUT/live-call-after-escape.txt"
sleep 9
tmux capture-pane -t "$SESSION" -p > "$OUT/live-turn-settled.txt"

# The line surface's own suggestion menu. It is a different surface
# from the one above (`eve chat` is the plain prompt loop), so it gets
# its own session: the menu is drawn under the line prompt, and it is
# what F13 is about.
start_line_surface() {
    start_provider
    tmux kill-session -t "$SESSION" 2>/dev/null || true
    tmux new-session -d -s "$SESSION" -x 100 -y 30 -c "$ROOT/project" \
        -e HOME="$ROOT/home" \
        -e EVE_CREDENTIALS_FILE="$ROOT/credentials.env" \
        -e EVE_PROVIDER_OPENAI_API_KEY=key \
        -e EVE_PROVIDER_OPENAI_BASE_URL="http://127.0.0.1:$PORT/v1" \
        "$EVE" chat "$ROOT/chat"
    wait_for_paint "eve>"
}

start_line_surface
# A slash prefix opens the menu, and the menu is drawn under the
# prompt as a bare block of names.
tmux send-keys -t "$SESSION" -l "/"
wait_for_paint "▌"
tmux capture-pane -t "$SESSION" -p > "$OUT/live-line-menu.txt"

echo "captured into $OUT"
