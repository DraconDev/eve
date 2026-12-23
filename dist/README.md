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

Packaging uses Python 3 to read Cargo build messages. Smoke uses
`tmux` to run both installed layouts through first connection, model
selection, and an approved edit at 44×16 and 80×24.

Output:

- `eve-<version>-<target>.tar.gz` — `bin/eve` and its three companions
  (`eve-fs`, `eve-bash`, and `eve-git`),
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

## Install

Keep all four executables in the same directory. The coding loadout also
requires Git on `PATH` and `/bin/sh` for shell calls.

To install a verified native archive, extract it into a local directory,
put that directory's `bin` on `PATH`, and run `eve plugin loadout` to
check the companion paths. Run bare `eve` from your project to open the
browser companion, or `eve tui` for the fullscreen terminal interface.

If Eve cannot open a session, run `eve doctor` from the project to check
the installation, config files, and writer locks offline.

To build and install the same executables directly from the checkout:

```sh
bash dist/install-local.sh "$HOME/.local/eve"
export PATH="$HOME/.local/eve/bin:$PATH"
eve plugin loadout
```

The source installer uses Cargo with locked, offline resolution. It
defaults to the release profile and accepts `--debug` for development.
The POSIX smoke test runs a loopback edit, shell verification, Git status,
and session resume from both installed layouts.

## Platforms

Only the build machine's target is validated (single-Linux-host
alpha). See `docs/design/release-artifacts-v0.md` for the
validation matrix and the rules for adding a platform.
