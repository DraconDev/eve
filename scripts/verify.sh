#!/usr/bin/env bash
# Shared local/CI gates. No pipelines: preserve the failing command's status.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
# The workspace suite includes process, MCP, and soak integration
# tests. Under shared-host load it can legitimately run for several
# minutes, so the default remains bounded but is not shorter than the
# documented full-gate envelope. Callers may lower it for focused runs.
seconds=${EVE_GATE_TIMEOUT_SECONDS:-600}
if [[ ! $seconds =~ ^[1-9][0-9]{0,2}$ ]] || (( seconds > 600 )); then
    echo 'EVE_GATE_TIMEOUT_SECONDS must be an integer from 1 to 600' >&2
    exit 2
fi
if command -v timeout >/dev/null 2>&1; then
    timer=timeout
elif command -v gtimeout >/dev/null 2>&1; then
    timer=gtimeout
else
    echo 'GNU timeout required (macOS: GNU coreutils gtimeout); refusing unbounded execution' >&2
    exit 2
fi
run() {
    local name=$1 status
    shift
    echo "GATE $name (deadline ${seconds}s + 5s kill grace)"
    if "$timer" --kill-after=5s "${seconds}s" "$@"; then
        echo "PASS $name"
    else
        status=$?
        echo "FAIL $name status=$status" >&2
        return "$status"
    fi
}
gate() {
    case "$1" in
        fmt) run fmt cargo fmt --check ;;
        check) run check cargo check --workspace --locked --offline ;;
        # `--examples` matters: the deny-warnings bar must cover every shipped
        # target, and R4 put the eval corpus recorder there.
        clippy) run clippy cargo clippy --workspace --lib --bins --examples --locked --offline -- -D warnings && run clippy-build-scripts bash scripts/clippy-build-scripts.sh ;;
        test) run test cargo test --workspace --locked --offline ;;
        # Lint coverage is a manifest invariant, not a code one: a crate that
        # restates `[lints]` instead of inheriting it can silently stop
        # receiving a workspace level. `crates/eve-core` must restate (its
        # pty test needs `unsafe_code = allow`), so the invariant is checked
        # rather than enforced by convention.
        lints) run lints bash scripts/check-crate-lints.sh ;;
        msrv) msrv_toolchain="$(sed -n 's/^rust-version *= *"\([^"]*\)"/\1/p' Cargo.toml | head -1)"; run msrv cargo +"$msrv_toolchain" check --workspace --locked --offline ;;
        *) echo 'Usage: bash scripts/verify.sh [all|fmt|check|clippy|test|msrv|lints]' >&2; return 2 ;;
    esac
}
if (( $# > 1 )); then
    echo 'Expected at most one gate selector' >&2
    exit 2
fi
if [[ ${1:-all} == all ]]; then
    for name in fmt check clippy test msrv lints; do gate "$name"; done
else
    gate "$1"
fi
