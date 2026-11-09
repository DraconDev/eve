#!/usr/bin/env bash
# Packaged-artifact smoke test (EVE-43): verifies checksums, runs the
# native binary probe, checks the WASM preamble, and exercises the
# retained cargo-install channel. Local only; no network, no upload.
# Usage: smoke.sh <package-out-dir>
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The package dir is caller-relative: resolve it against the
# caller's cwd BEFORE cd'ing to the repo root.
CALLER_PWD="$PWD"
OUT="${1:?usage: smoke.sh <package-out-dir>}"
case "$OUT" in
  /*) ;;
  *) OUT="$CALLER_PWD/$OUT" ;;
esac
cd "$ROOT"
# GNU sha256sum, stat and tar: macOS ships BSD ones and Homebrew
# installs the GNU ones under a `g` prefix.
# shellcheck source=dist/gnu-tools.sh
source "$ROOT/dist/gnu-tools.sh"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
TARGET="$(rustc -vV | sed -n 's/^host: //p')"
NATIVE="$OUT/eve-$VERSION-$TARGET.tar.gz"
WASM_BUNDLE="$OUT/eve-wasm-$VERSION.tar.gz"

[[ -f "$NATIVE" ]] || { echo "smoke.sh: missing $NATIVE" >&2; exit 1; }
[[ -f "$WASM_BUNDLE" ]] || { echo "smoke.sh: missing $WASM_BUNDLE" >&2; exit 1; }

echo "smoke.sh: verifying checksums"
(cd "$OUT" && "$SHA256SUM" -c SHA256SUMS)

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
"$TAR" -xzf "$NATIVE" -C "$work"
mkdir -p "$work/wasm-tmp"
"$TAR" -xzf "$WASM_BUNDLE" -C "$work/wasm-tmp"

echo "smoke.sh: native version probe"
probe="$("$work/bin/eve" --version)"
[[ "$probe" == "eve $VERSION" ]] || {
  echo "smoke.sh: version mismatch: got '$probe', want 'eve $VERSION'" >&2
  exit 1
}
echo "smoke.sh: probe ok: $probe"

echo "smoke.sh: WASM component preamble"
magic="$(head -c 8 "$work/wasm-tmp/eve-guest-fixture.wasm" | od -An -tx1 | tr -d ' \n')"
# 00 61 73 6d = \0asm, then 0d 00 01 00 = component layer version.
[[ "$magic" == "0061736d0d000100" ]] || {
  echo "smoke.sh: bad preamble: $magic" >&2
  exit 1
}
[[ -f "$work/wasm-tmp/plugin.wit" ]] || { echo "smoke.sh: plugin.wit missing" >&2; exit 1; }
echo "smoke.sh: component preamble ok"

echo "smoke.sh: notices coverage"
# `ls` on a missing or empty vendor/ yields zero directories and the
# pipeline status is `wc`'s, so the comparison below became trivially true:
# the third-party notices check passed while proving nothing. The vendored
# tree is a tracked build input (AGENTS.md), so its absence is a failure.
[[ -d "$ROOT/vendor" ]] || { echo "smoke.sh: vendor/ is missing; notices coverage cannot be proven" >&2; exit 1; }
vendored="$(ls -d "$ROOT"/vendor/*/ 2>/dev/null | wc -l)"
[[ "$vendored" -gt 0 ]] || { echo "smoke.sh: vendor/ holds no crate directories" >&2; exit 1; }
covered="$(grep -c -E '^[a-z0-9_-]+ +[0-9]' "$work/THIRD-PARTY-NOTICES" || true)"
[[ "$covered" -ge "$vendored" ]] || {
  echo "smoke.sh: notices cover $covered crates, vendor has $vendored" >&2
  exit 1
}
echo "smoke.sh: notices cover $covered vendored crates"

echo "smoke.sh: cargo-install channel (debug profile for speed)"
install_root="$work/install-root"
cargo install --locked --offline --debug --path "$ROOT/crates/eve-cli" --root "$install_root" --quiet
installed_probe="$("$install_root/bin/eve" --version)"
[[ "$installed_probe" == "eve $VERSION" ]] || {
  echo "smoke.sh: installed version mismatch: '$installed_probe'" >&2
  exit 1
}
echo "smoke.sh: cargo-install channel ok: $installed_probe"

echo "smoke.sh: ALL SMOKE CHECKS PASSED (target $TARGET)"
