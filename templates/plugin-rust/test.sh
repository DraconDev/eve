#!/usr/bin/env bash
# Author smoke path for the Rust starter plugin (EVE-68): offline
# build plus the expanded suite the eve-templates gate runs —
# protocol, lifecycle, tool/echo, unknown-tool error, cooperative
# cancel of tool/wait, oversize-echo kill, provider walk with cancel
# close. (--stubborn is NOT passed: it only passes against a binary
# that ignores EOF. Expect 9 passed.)
# Usage: ./test.sh [ABSOLUTE_PATH_TO_eve-conformance]
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
conf=${1:-"$PWD/../../target/debug/eve-conformance"}
if [[ $conf != /* ]]; then
    echo "pass the ABSOLUTE path to the eve-conformance binary" >&2
    exit 2
fi
cargo build --offline --locked
big_params=$(python3 -c 'print("{\"msg\":\"" + "x"*70000 + "\"}")')
"$conf" --protocol --lifecycle \
    --tool tool/echo --params '{"msg":"hi"}' --expect-ok '{"msg":"hi"}' \
    --tool tool/nope --params '{}' --expect-err '-32601:unknown_method' \
    --cancel tool/wait --params '{}' --code -32000 \
    --output-limit tool/echo --params "$big_params" \
    --provider 2:finish \
    -- "$PWD/target/debug/eve-echo-tool"
