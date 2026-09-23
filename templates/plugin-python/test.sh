#!/usr/bin/env bash
# Author smoke path for the Python starter plugin (EVE-68).
# Same expanded suite the eve-templates gate runs: protocol,
# lifecycle, tool/echo, unknown-tool error, cooperative cancel of
# tool/wait, oversize-echo kill, provider walk with cancel close.
# (--stubborn is NOT passed: it only passes against a binary that
# ignores EOF. Expect 9 passed.)
# Usage: ./test.sh [path/to/eve-conformance]
set -euo pipefail
cd "$(dirname "$0")"
BIN="${1:-../../target/debug/eve-conformance}"
PY="$(command -v python3)"
# Hermetic SDK unit tests first (stdlib only, no subprocess).
"$PY" test_eve_sdk.py
BIG_PARAMS=$("$PY" -c 'print("{\"msg\":\"" + "x"*70000 + "\"}")')
"$BIN" \
  --protocol --lifecycle \
  --tool tool/echo --params '{"msg":"hi"}' --expect-ok '{"msg":"hi"}' \
  --tool tool/nope --params '{}' --expect-err '-32601:unknown_method' \
  --cancel tool/wait --params '{}' --code -32000 \
  --output-limit tool/echo --params "$BIG_PARAMS" \
  --provider 2:finish \
  -- "$PY" "$PWD/plugin.py"
