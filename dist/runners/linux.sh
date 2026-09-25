#!/usr/bin/env bash
# Linux x86_64 beta runner (EVE-71): full local matrix — debug and
# release packages, smoke each, cargo-install channel check.
# Actually executed on this host. Local only; no network, no upload.
# Usage: runners/linux.sh <work-dir>
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORK="${1:?usage: runners/linux.sh <work-dir>}"
mkdir -p "$WORK"

echo "== debug package + smoke =="
"$ROOT/dist/package.sh" "$WORK/debug"
"$ROOT/dist/smoke.sh" "$WORK/debug"

echo "== release package + smoke =="
"$ROOT/dist/package.sh" --release "$WORK/release"
"$ROOT/dist/smoke.sh" "$WORK/release"

echo "== cargo-install channel =="
INSTALL_ROOT="$WORK/install-root"
rm -rf "$INSTALL_ROOT"
cargo install --locked --offline --path "$ROOT/crates/eve-cli" --root "$INSTALL_ROOT"
WANT="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
GOT="$("$INSTALL_ROOT/bin/eve" --version | awk '{print $2}')"
[ "$GOT" = "$WANT" ] || { echo "version mismatch: got $GOT want $WANT" >&2; exit 1; }

echo "LINUX RUNNER PASS"
