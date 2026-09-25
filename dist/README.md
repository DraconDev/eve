# Eve local release packaging (EVE-43)

Build native + WASM artifacts on the local machine. Nothing here
touches the network (apart from the toolchain you already have)
and nothing publishes or uploads.

## Quick start

```sh
./dist/package.sh /tmp/eve-dist        # debug profile (fast)
./dist/package.sh --release /tmp/eve-dist
./dist/smoke.sh /tmp/eve-dist
```

Output:

- `eve-<version>-<target>.tar.gz` — `bin/eve`,
  `THIRD-PARTY-NOTICES`, `README`, `manifest.json`.
- `eve-wasm-<version>.tar.gz` — `eve-guest-fixture.wasm`,
  `plugin.wit`, notices, manifest. Platform-independent.
- `SHA256SUMS`, `THIRD-PARTY-NOTICES`.

The shipped binary is named `eve` (built from the `eve-cli`
crate). Its version probe is `eve --version`.

## Reproducible builds

1. Pinned toolchain: `rust-toolchain.toml` (currently 1.97.1).
2. Vendored dependencies: `.cargo/config.toml` replaces
   crates-io with `vendor/`; builds run `cargo build --locked
   --offline`.
3. Deterministic tarballs: `--sort-name`, fixed owner/group,
   `--mtime` from `SOURCE_DATE_EPOCH` (default: `Cargo.lock`
   mtime).
4. Compare `manifest.json` (`cargo_lock_sha256`, toolchain,
   target) before trusting a rebuild.

## Install (headline channel)

```sh
cargo install --locked --offline --path crates/eve-cli
eve --version   # matches workspace version in Cargo.toml
```

Local-only: installs from this checkout with vendored deps
(`--offline`), nothing published, no registry involved.
Verified from a clean checkout on Linux x86_64; the macOS and
Windows runners in `dist/runners/` repeat the same command.

## Cargo-install channel (exercise in smoke)

## Platforms

Only the build machine's target is validated (single-Linux-host
alpha). See `docs/design/release-artifacts-v0.md` for the
validation matrix and the rules for adding a platform.
