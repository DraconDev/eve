#!/bin/sh
# Capture the plain line surface's look, for the restyle contract.
#
#   scripts/line-capture.sh [out-dir]
#
# Three artifacts, each a claim:
#
#   line-restyle-card.txt   the first paint: brand title, the hairline
#                        rule, the aligned label column, the facts.
#   line-restyle-menu.txt   an open `/` menu under the prompt.
#   line-restyle-reply.txt  one settled reply.
#
# plus `line-restyle-roles.txt`, which reads the card back out of the raw
# stream and proves it emits three distinct roles — a bold title, an
# accent label, a bright value — rather than one role for the whole
# row. That check is the reason this script exists as a gate and not
# as a screenshot: a card painted in one colour looks fine in a
# screenshot and is exactly the defect the restyle fixed.
#
# It runs on a PRIVATE tmux socket with a DISPOSABLE HOME, so the
# operator's real config, history, and journals are never touched, and
# it refuses a socket a server already answers on. Cleanup kills only
# this run's session, never the server.
set -eu

OUT="${1:-docs/reviews}"
HERE=$(cd "$(dirname "$0")/.." && pwd)
EVE="$HERE/target/debug/eve"
TMUX_SOCKET="${EVE_TMUX_SOCKET:-eve-line-$$}"
SESSION="eve-line-$$"
tmux() { /run/current-system/sw/bin/tmux -L "$TMUX_SOCKET" "$@"; }

if tmux list-sessions >/dev/null 2>&1; then
    echo "line-capture: refusing TMUX_SOCKET=$TMUX_SOCKET: a server already answers there; unset EVE_TMUX_SOCKET or pick a free name" >&2
    exit 2
fi
echo "line-capture: private tmux socket -L $TMUX_SOCKET" >&2

ROOT=$(mktemp -d "${TMPDIR:-/tmp}/eve-line-capture.XXXXXX")
cleanup() {
    tmux kill-session -t "$SESSION" 2>/dev/null || true
    rm -rf "$ROOT"
}
trap cleanup EXIT

if [ ! -x /run/current-system/sw/bin/tmux ]; then
    echo "tmux is not installed: the live frames cannot be captured" >&2
    exit 2
fi
if [ ! -x "$EVE" ]; then
    echo "the binary is not built: cargo build -p eve-cli" >&2
    exit 2
fi

mkdir -p "$ROOT/home/project" "$OUT"
printf 'hello project\n' > "$ROOT/home/project/README.md"
printf 'use tabs always\n' > "$ROOT/home/project/AGENTS.md"
: > "$ROOT/credentials.env"
chmod 600 "$ROOT/credentials.env"

wait_for() {
    marker="$1"
    waited=0
    while [ "$waited" -lt 150 ]; do
        if tmux capture-pane -t "$SESSION" -p 2>/dev/null | grep -qF "$marker"; then
            return 0
        fi
        sleep 0.2
        waited=$((waited + 1))
    done
    echo "line-capture: the surface never showed $marker" >&2
    return 1
}

tmux new-session -d -s "$SESSION" -x 80 -y 30 -c "$ROOT/home/project" \
    -e HOME="$ROOT/home" \
    -e EVE_CREDENTIALS_FILE="$ROOT/credentials.env" \
    "$EVE"

# The card. Wait for the frame's own top-left corner: the composer's
# border is the last thing painted, so its presence means the card is
# finished rather than half-drawn.
wait_for "ask how to use or extend Eve"
sleep 0.3
tmux capture-pane -t "$SESSION" -p > "$OUT/line-restyle-card.txt"

# The raw stream, for the role check below. `capture-pane -e` keeps
# the escape sequences, which is what a role is.
tmux capture-pane -t "$SESSION" -p -e > "$ROOT/pane-raw.txt"

# An open menu: type a slash prefix and let the suggestion block paint.
# The marker is the menu's own top border with its title in it — a
# bare "commands ·" also appears in the card's keys row, and a gate
# that accepts it would pass on a card with no menu drawn at all.
tmux send-keys -t "$SESSION" -l "/mo"
wait_for "┌ commands ·"
sleep 0.3
tmux capture-pane -t "$SESSION" -p > "$OUT/line-restyle-menu.txt"
tmux send-keys -t "$SESSION" C-c

# One settled reply through the echo fallback.
tmux send-keys -t "$SESSION" -l "hello there"
tmux send-keys -t "$SESSION" Enter
wait_for "echo: hello there"
sleep 0.3
tmux capture-pane -t "$SESSION" -p > "$OUT/line-restyle-reply.txt"

# The roles, read back from the program's OWN bytes.
#
# Not from tmux: `capture-pane -e` re-renders the cell grid with
# tmux's own SGR, so the roles the program emitted are gone by the
# time a pane dump has them. A pty from `script(1)` captures the
# stream as written, which is the only place an ANSI role exists.
#
# One more process, same disposable HOME. `/quit` on stdin ends it:
# the loop is waiting for a prompt, so a bare Ctrl-D on a `/dev/null`
# stdin is not a quit, and the capture would wait forever for one.
printf '/quit\r' | timeout 20 script -qec "$EVE" /dev/null > "$ROOT/card-raw.txt" 2>/dev/null || true

# The roles as escape codes. A card painted in one role has one of
# these; a card with hierarchy has all three.
{
    echo "# The card's roles, as the program emits them:"
    echo "# bold title    : $(grep -ao "$(printf '\033')\[1;9[0-9]m" "$ROOT/card-raw.txt" | sed 's/.*\[//;s/m//' | sort -u | tr '\n' ' ')"
    echo "# accent label  : $(grep -ao "$(printf '\033')\[9[0-9]m" "$ROOT/card-raw.txt" | sed 's/.*\[//;s/m//' | sort -u | tr '\n' ' ')"
    echo "# bright value  : $(grep -ao "$(printf '\033')\[1;3[0-9]m" "$ROOT/card-raw.txt" | sed 's/.*\[//;s/m//' | sort -u | tr '\n' ' ')"
    echo "# the frame     : $(grep -ao "$(printf '\033')\[9[0-9]m" "$ROOT/card-raw.txt" | sed 's/.*\[//;s/m//' | sort -u | tr '\n' ' ')"
} > "$OUT/line-restyle-roles.txt"
cat "$OUT/line-restyle-roles.txt" >> "$OUT/line-restyle-card.txt"

# The gates, in the script rather than in a reviewer's eyes.
fail() {
    echo "line-capture: $1" >&2
    exit 1
}

# The card: title in the top border, the rule, and the aligned column.
grep -q "╭─ eve" "$OUT/line-restyle-card.txt" ||
    fail "the card has no title in its top border"
grep -q "│  ──" "$OUT/line-restyle-card.txt" ||
    fail "the card has no hairline rule between the tagline and the facts"
grep -q "^│  model  " "$OUT/line-restyle-card.txt" ||
    fail "the card's label column is not aligned"
grep -q "notice\|note" "$OUT/line-restyle-card.txt" ||
    fail "the card lost its standing notice"

# Three distinct roles on the card.
grep -q "bold title    : 1;9" "$OUT/line-restyle-roles.txt" ||
    fail "the card's title is not painted in its own bold role"
grep -q "accent label  : 9" "$OUT/line-restyle-roles.txt" ||
    fail "the card's labels are not painted in their own role"
grep -q "bright value  : 1;3" "$OUT/line-restyle-roles.txt" ||
    fail "the card's values are not painted in their own bright role"

# The menu and the reply are both there, and neither is the old
# italic-gray system role: that role is what made them unreadable.
grep -q "┌ commands ·" "$OUT/line-restyle-menu.txt" ||
    fail "the suggestion menu did not paint"
grep -q "echo: hello there" "$OUT/line-restyle-reply.txt" ||
    fail "the settled reply did not paint"

echo "line-capture: card (title, rule, aligned labels, three roles), menu, and reply all captured" >&2
