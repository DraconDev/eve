#!/usr/bin/env bash
# macOS (aarch64-apple-darwin) beta runner (EVE-71): operator steps.
# NOT validated here — this repo has no Mac hardware. An operator
# with a Mac runs exactly these commands and compares outputs.
#
# Prerequisites: Xcode CLT (`xcode-select --install`), rust 1.97.1
# (`rustup toolchain install 1.97.1`), this checkout.
#
# Expected: package + smoke pass, `eve --version` prints the
# workspace version from Cargo.toml, install root binary matches.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORK="${1:?usage: runners/macos.sh <work-dir>}"
mkdir -p "$WORK"

rustc -vV | grep -q "host: aarch64-apple-darwin" \
  || { echo "run this on an Apple-silicon Mac" >&2; exit 1; }

"$ROOT/dist/package.sh" "$WORK/debug"
"$ROOT/dist/smoke.sh" "$WORK/debug"

INSTALL_ROOT="$WORK/install-root"
rm -rf "$INSTALL_ROOT"
cargo install --locked --offline --path "$ROOT/crates/eve-cli" --root "$INSTALL_ROOT"
WANT="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
GOT="$("$INSTALL_ROOT/bin/eve" --version | awk '{print $2}')"
[ "$GOT" = "$WANT" ] || { echo "version mismatch: got $GOT want $WANT" >&2; exit 1; }

echo "MACOS RUNNER PASS"
