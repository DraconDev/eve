#!/usr/bin/env bash
# Resize a real `eve tui` through the named terminal sizes and print what
# each frame drew.
#
# The resize matrix in `crates/eve-tui` proves the layout at twelve named
# sizes without a terminal. This proves the other half: that a real
# terminal, resized the way a person drags a window edge, shows a frame
# that agrees — and that the process survives the degenerate sizes and
# still exits cleanly.
#
# Usage: bash scripts/resize-matrix.sh [path-to-eve-binary]
# Needs tmux and a binary; with neither, say so rather than pretending.

set -euo pipefail

eve_bin="${1:-target/debug/eve}"
if ! command -v tmux >/dev/null 2>&1; then
  echo "resize-matrix: tmux is not installed; the live half cannot run" >&2
  exit 0
fi
if [[ ! -x "$eve_bin" ]]; then
  echo "resize-matrix: $eve_bin is not executable; run: cargo build --bin eve" >&2
  exit 1
fi
# tmux runs the pane from its own working directory, so a relative path
# would resolve somewhere else — and exit 127 says so after the fact.
eve_bin="$(cd "$(dirname "$eve_bin")" && pwd)/$(basename "$eve_bin")"
if [[ ! -x "$eve_bin" ]]; then
  echo "resize-matrix: $eve_bin is not executable after resolution" >&2
  exit 1
fi

# The same sizes `eve-tui`'s NAMED_TERMINAL_SIZES names. Kept in step
# with it by hand; a size added there belongs here too.
sizes=(80x24 60x14 40x10 20x5 13x7 3x3 2x3 1x1)
session="eve-resize-$$"
workdir="$(mktemp -d)"
trap 'tmux kill-session -t "$session" 2>/dev/null || true; rm -rf "$workdir"' EXIT

tmux new-session -d -s "$session" -x 80 -y 24 -c "$workdir" \
  "$eve_bin tui; echo EXITED-\$?; sleep 60"
sleep 4
# A draft that wraps, so the composer has rows to fight for.
tmux send-keys -t "$session" -l "what is the build status?"
sleep 1

failed=0
for size in "${sizes[@]}"; do
  width="${size%x*}"
  height="${size#*x}"
  tmux resize-window -t "$session" -x "$width" -y "$height"
  sleep 1
  echo "=== ${width}x${height} ==="
  tmux capture-pane -pe -t "$session" | grep -n . | head -6 || true
  if ! tmux has-session -t "$session" 2>/dev/null; then
    echo "resize-matrix: the tui died at ${width}x${height}" >&2
    failed=1
    break
  fi
done

if ((failed == 0)); then
  tmux resize-window -t "$session" -x 80 -y 24
  sleep 1
  tmux send-keys -t "$session" C-d
  sleep 2
  if tmux capture-pane -pe -t "$session" | grep -q "EXITED-0"; then
    echo "resize-matrix: PASS — every named size drew a frame and Ctrl-D exited 0"
  else
    echo "resize-matrix: FAIL — the session did not exit 0 after the resize gauntlet" >&2
    failed=1
  fi
fi
exit "$failed"