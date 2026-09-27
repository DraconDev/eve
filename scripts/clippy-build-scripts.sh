#!/usr/bin/env bash
# Lints workspace build scripts (custom-build targets), which the
# `--lib --bins` clippy gate does not select. Build scripts are
# production code, so they hold the same bar as libraries and
# binaries. Cargo offers no build-script-only target selector, and
# `--all-targets` would also lint integration tests (which may use
# `unwrap` by policy), so this runs a workspace check with
# RUSTC_WORKSPACE_WRAPPER routing every workspace-member
# compilation — libraries, binaries, and build scripts, but never
# vendored dependencies — through clippy-driver at `--deny
# warnings`. Cargo does not rebuild a build script merely because
# the rustc wrapper changed, and the preceding `--lib --bins` gate
# already compiled it with plain rustc, so each discovered script
# is touched first to force recompilation under the wrapper
# (mtime-only; contents are untouched). Exit status is cargo's own
# (101 on findings).
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
command -v clippy-driver >/dev/null 2>&1 || {
    echo 'clippy-driver required for the build-script lint' >&2
    exit 2
}
while IFS= read -r build; do
    [ -n "$build" ] || continue
    echo "clippy build script: $build"
    touch -- "$build"
done < <(find . -name build.rs -not -path './target/*' -not -path './vendor/*' -not -path './.git/*' | LC_ALL=C sort)
export RUSTC_WORKSPACE_WRAPPER="$PWD/scripts/clippy-deny-warnings.sh"
exec cargo check --workspace --lib --bins --locked --offline
