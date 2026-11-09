#!/usr/bin/env bash
# Local release packaging (EVE-43): native tarball + WASM bundle.
# Offline apart from the local toolchain; never publishes/uploads.
# Usage: package.sh [--release] <out-dir>
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The out-dir is caller-relative: resolve it against the caller's
# cwd BEFORE cd'ing to the repo root, so a relative path keeps
# meaning what the caller meant. (dist/notices.sh never cd's; the
# templates refuse relative paths outright.)
CALLER_PWD="$PWD"
PROFILE="dev"
if [[ "${1:-}" == "--release" ]]; then
  PROFILE="release"
  shift
fi
OUT="${1:?usage: package.sh [--release] <out-dir>}"
case "$OUT" in
  /*) ;;
  *) OUT="$CALLER_PWD/$OUT" ;;
esac
mkdir -p "$OUT"
cd "$ROOT"
# GNU sha256sum, stat and tar: macOS ships BSD ones and Homebrew
# installs the GNU ones under a `g` prefix.
# shellcheck source=dist/gnu-tools.sh
source "$ROOT/dist/gnu-tools.sh"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
TARGET="$(rustc -vV | sed -n 's/^host: //p')"
VALIDATED_TARGET="x86_64-unknown-linux-gnu"
TOOLCHAIN="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$ROOT/rust-toolchain.toml")"
LOCK_HASH="$("$SHA256SUM" "$ROOT/Cargo.lock" | cut -d' ' -f1)"
# Deterministic tarballs: Cargo.lock mtime unless overridden.
EPOCH="${SOURCE_DATE_EPOCH:-$("$STAT" -c %Y "$ROOT/Cargo.lock")}"

echo "package.sh: building eve-cli ($PROFILE) for $TARGET"
cargo build --locked --offline -p eve-cli ${PROFILE:+--profile "$PROFILE"} --manifest-path "$ROOT/Cargo.toml"
BINDIR="debug"; [[ "$PROFILE" == "release" ]] && BINDIR="release"
BIN="$ROOT/target/$BINDIR/eve"
[[ -x "$BIN" ]] || BIN="$ROOT/target/$BINDIR/eve-cli"
[[ -x "$BIN" ]] || { echo "package.sh: no eve binary at target/$BINDIR" >&2; exit 1; }

echo "package.sh: building eve-plugin-wasm (for the guest component)"
# Provenance: drop this package's prior build-script outputs first
# (fingerprints plus stale artifacts, forcing a fresh rebuild),
# then require exactly one guest artifact. A stale or ambiguous
# match fails closed instead of shipping the first sorted path.
# Surgical `rm` on the build dirs only: `cargo clean -p` would
# also delete this package's already-built test binaries, which
# breaks `cargo test --workspace` when packaging runs mid-suite.
rm -rf -- "$ROOT/target/$BINDIR/build"/eve-plugin-wasm-*
cargo build --locked --offline -p eve-plugin-wasm ${PROFILE:+--profile "$PROFILE"} --manifest-path "$ROOT/Cargo.toml"
WASM_LIST="$(find "$ROOT/target/$BINDIR/build" -name eve-guest-fixture.wasm | LC_ALL=C sort)"
# `grep -c` exits 1 when it counts nothing, which under `set -e` would kill
# the script on the assignment before the diagnostic below could run: a
# missing guest artifact was indistinguishable from the intended ambiguity
# refusal. The `|| true` keeps the count; the equality check below refuses.
WASM_COUNT="$(printf '%s\n' "$WASM_LIST" | grep -c . || true)"
[[ "$WASM_COUNT" -eq 1 ]] || { echo "package.sh: expected exactly one current eve-guest-fixture.wasm, found $WASM_COUNT" >&2; exit 1; }
WASM="$WASM_LIST"

"$ROOT/dist/notices.sh" "$OUT/THIRD-PARTY-NOTICES"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT

# --- native tarball ---
mkdir -p "$stage/native/bin"
cp "$BIN" "$stage/native/bin/eve"
cp "$OUT/THIRD-PARTY-NOTICES" "$stage/native/"
cp "$ROOT/dist/README.md" "$stage/native/README"
cat > "$stage/native/manifest.json" <<EOF
{
  "name": "eve",
  "version": "$VERSION",
  "target": "$TARGET",
  "profile": "$PROFILE",
  "toolchain": "$TOOLCHAIN",
  "cargo_lock_sha256": "$LOCK_HASH",
  "validated": $([[ "$TARGET" == "$VALIDATED_TARGET" ]] && echo true || echo false)
}
EOF
"$TAR" --sort=name --mtime="@$EPOCH" --owner=0 --group=0 \
  -czf "$OUT/eve-$VERSION-$TARGET.tar.gz" -C "$stage/native" .

# --- WASM bundle (platform-independent) ---
mkdir -p "$stage/wasm"
cp "$WASM" "$stage/wasm/eve-guest-fixture.wasm"
cp "$ROOT/crates/eve-plugin-wasm/wit/plugin.wit" "$stage/wasm/"
cp "$OUT/THIRD-PARTY-NOTICES" "$stage/wasm/"
cat > "$stage/wasm/manifest.json" <<EOF
{
  "name": "eve-wasm",
  "version": "$VERSION",
  "target": "wasm32-component (platform-independent)",
  "profile": "$PROFILE",
  "toolchain": "$TOOLCHAIN",
  "cargo_lock_sha256": "$LOCK_HASH",
  "validated": false
}
EOF
"$TAR" --sort=name --mtime="@$EPOCH" --owner=0 --group=0 \
  -czf "$OUT/eve-wasm-$VERSION.tar.gz" -C "$stage/wasm" .

(cd "$OUT" && "$SHA256SUM" "eve-$VERSION-$TARGET.tar.gz" "eve-wasm-$VERSION.tar.gz" > SHA256SUMS)
echo "package.sh: wrote $OUT (target $TARGET, version $VERSION)"
ls "$OUT"
