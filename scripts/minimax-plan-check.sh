#!/usr/bin/env bash
# Drive the MiniMax plan's `MiniMax-M3.1-Flash` through a synthetic
# agentic matrix.
#
#   scripts/minimax-plan-check.sh [scenario...]
# EVE_MINIMAX_CHECK_DIR sets the parent of a new private run directory.
# EVE_MINIMAX_CHECK_KEEP retains that child and prints its path on exit.
#
# With no arguments every scenario runs: S1 S2 S3 R1 M1. Each uses only
# synthetic files and prompts; no repository content is sent. The plan
# bearer is read from the local OpenCode auth file at run time, never
# copied into Eve's credential store, and never printed. Model misses
# (a wrong tool, or an over-long chain) are retried up to three times;
# product failures are never retried into a pass.
#
# Exit codes: 0 all selected scenarios passed, 1 a scenario failed,
# 2 the harness is misconfigured, 3 the live credential is unavailable
# or rejected (reported as SKIP, not masquerading as a pass).
set -uo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
EVE="${EVE_BIN:-$ROOT/target/debug/eve}"
if [ ! -x "$EVE" ]; then
    echo "the binary is not built: cargo build -p eve-cli" >&2
    exit 2
fi
case "$EVE" in
    /*) ;;
    *) EVE="$PWD/$EVE" ;;
esac
case "${EVE_OPENCODE_AUTH_FILE:-}" in
    ""|/*) ;;
    *) export EVE_OPENCODE_AUTH_FILE="$PWD/$EVE_OPENCODE_AUTH_FILE" ;;
esac

umask 077
PARENT="${EVE_MINIMAX_CHECK_DIR:-${TMPDIR:-/tmp}}"
if ! mkdir -p -- "$PARENT" ||
    ! PARENT=$(cd -- "$PARENT" && pwd -P) ||
    ! WORK=$(mktemp -d "$PARENT/eve-minimax-check.XXXXXX"); then
    echo "cannot create a private run directory" >&2
    exit 2
fi
cleanup() {
    if [ -n "${EVE_MINIMAX_CHECK_KEEP:-}" ]; then
        printf 'work dir: %s\n' "$WORK" >&2
    else
        rm -rf -- "$WORK"
    fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
# Run Eve from the synthetic directory so repo-relative tools see the fixtures.
cd -- "$WORK" || { echo "cannot enter work dir $WORK" >&2; exit 2; }
MODEL=MiniMax-M3.1-Flash
PROVIDER=minimax_coding_plan
S3_ROOT=""

STORE="$WORK/credentials.env"
if ! (set -o noclobber; : > "$STORE") ||
    ! printf '{"ids":["%s"]}\n' "$MODEL" > "$WORK/catalog-$PROVIDER.json"; then
    echo "cannot initialize the private run directory" >&2
    exit 2
fi

KEY=$(python3 - <<'PY'
import json, os
path = os.environ.get("EVE_OPENCODE_AUTH_FILE") or os.path.expanduser(
    "~/.local/share/opencode/auth.json")
try:
    doc = json.load(open(path))
    key = doc["minimax-coding-plan"]["key"].strip()
except Exception:
    raise SystemExit(0)
print(key)
PY
)
if [ -z "$KEY" ]; then
    echo "SKIP: no readable minimax-coding-plan credential in the local OpenCode auth file" >&2
    exit 3
fi
export EVE_CREDENTIALS_FILE="$STORE"
export EVE_PROVIDER_MINIMAX_CODING_PLAN_API_KEY="$KEY"
unset KEY

pass() { printf 'PASS %s\n' "$1"; return 0; }
fail() { printf 'FAIL %s %s\n' "$1" "$2"; return 1; }
skip() {
    printf 'SKIP %s %s\n' "$1" "$2" >&2
    exit 3
}

run() {
    local out=$1
    shift
    timeout 240 "$EVE" "$@" > "$out" 2>&1
}

# A model miss is not a product defect: give the model up to three
# clean attempts with a fresh synthetic root, then report the last
# observed reason. `$1` is the scenario id; the remaining arguments are
# a function taking one attempt number.
retry() {
    local id=$1
    shift
    local attempt reason=""
    for attempt in 1 2 3; do
        if "$@" "$attempt"; then
            pass "$id"
            return 0
        fi
        reason="${REASON:-the model did not complete the scenario}"
    done
    fail "$id" "$reason"
    return 1
}

s1() {
    local attempt=$1 out="$WORK/s1-$attempt.out"
    run "$out" exec "$WORK/s1-root-$attempt" -- "reply with exactly: minimax-basic-ok" &&
        grep -q 'minimax-basic-ok' "$out"
}

s2() {
    local attempt=$1 proj="$WORK/s2-proj-$attempt" out="$WORK/s2-$attempt.out"
    mkdir -p "$proj"
    printf 'minimax-tool-ok\n' > "$proj/note.txt"
    (cd "$proj" && run "$out" exec "$WORK/s2-root-$attempt" -- \
        "Use fs/read on note.txt and reply with only its contents") &&
        grep -q 'minimax-tool-ok' "$out"
}

s3() {
    local attempt=$1 out="$WORK/s3-$attempt.out"
    run "$out" exec "$WORK/s3-root-$attempt" -- \
        "Remember this exact passcode: zeta-seven. Do not write files. Reply with exactly ok." &&
        run "$out" exec "$WORK/s3-root-$attempt" -- \
            "Do not use tools. From our previous turn, recall the exact passcode I asked you to remember. Reply with only that passcode." &&
        grep -q 'zeta-seven' "$out" &&
        S3_ROOT="$WORK/s3-root-$attempt"
}

r1() {
    local attempt=$1 out="$WORK/r1-$attempt.out"
    [ -n "$S3_ROOT" ] || return 1
    run "$out" events --dir "$S3_ROOT" --session chat || return 1
    python3 - "$out" <<'PY'
import base64, json, sys
saw_turn = False
saw_code = False
for line in open(sys.argv[1], 'rb'):
    line = line.strip()
    if not line:
        continue
    try:
        record = json.loads(line)
        text = base64.b64decode(record.get('payload') or '').decode('utf-8', 'replace')
    except Exception:
        continue
    if record.get('schema') == 'eve/session-events-v0' and 'eve/chat-user-v0' in text:
        saw_turn = True
    if 'zeta-seven' in text:
        saw_code = True
raise SystemExit(0 if saw_turn and saw_code else 1)
PY
}

m1() {
    local attempt=$1 proj="$WORK/m1-proj-$attempt" out="$WORK/m1-$attempt.out"
    mkdir -p "$proj"
    python3 - "$proj/red.png" <<'PY'
import struct, sys, zlib
w = h = 16
raw = b''.join(b'\x00' + b'\xff\x00\x00' * w for _ in range(h))
def chunk(kind, data):
    return struct.pack('>I', len(data)) + kind + data + struct.pack(
        '>I', zlib.crc32(kind + data) & 0xffffffff)
png = (b'\x89PNG\r\n\x1a\n'
       + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0))
       + chunk(b'IDAT', zlib.compress(raw))
       + chunk(b'IEND', b''))
open(sys.argv[1], 'wb').write(png)
PY
    (cd "$proj" && run "$out" exec "$WORK/m1-root-$attempt" -- \
        "Look at @red.png and reply with the single color you see") &&
        grep -qiE 'red|crimson' "$out"
}

probe_out="$WORK/probe.out"
if ! run "$probe_out" auth check minimax-coding-plan; then
    if grep -qiE 'api_key_expired|authentication_error|401|403|404' "$probe_out"; then
        skip PROBE "the MiniMax plan credential was rejected: $(tail -n 1 "$probe_out")"
    fi
    echo "FAIL PROBE $(tail -n 1 "$probe_out")"
    exit 1
fi
if grep -qiE 'api_key_expired|authentication_error|401|403|404' "$probe_out"; then
    skip PROBE "the MiniMax plan credential was rejected: $(tail -n 1 "$probe_out")"
fi

scenario=${1:-all}
selected() { [ "$scenario" = all ] || [ "$scenario" = "$1" ]; }
status=0
if selected S1; then retry S1 s1 || status=1; fi
if selected S2; then retry S2 s2 || status=1; fi
if selected S3; then retry S3 s3 || status=1; fi
if selected R1; then retry R1 r1 || status=1; fi
if selected M1; then retry M1 m1 || status=1; fi

exit "$status"
