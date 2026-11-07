# Local release artifact pipelines (EVE-43)

Local-only packaging: native executable plus WASM component bundle,
with checksums, dependency/license notices, and reproducible
instructions. **No publishing, no uploads** — artifacts stay on the
build machine. `cargo install` remains a supported channel.

## Channels

1. **Native tarball** (`dist/package.sh`): `cargo build --locked
   --offline` of `eve-cli`, packed as
   `eve-<version>-<target>.tar.gz` with `bin/eve`,
   `THIRD-PARTY-NOTICES`, `README`, and a `manifest.json`
   recording version, target triple, toolchain, and source state.
2. **WASM bundle** (same script): the componentized guest fixture
   (`eve-guest-fixture.wasm`, built by `eve-plugin-wasm`'s build
   script) plus `plugin.wit`, packed as
   `eve-wasm-<version>.tar.gz`. The component is
   platform-independent; one bundle serves all targets.
3. **`cargo install` channel** (retained): documented and
   smoke-tested —
   `cargo install --locked --offline --path crates/eve-cli`.
   Same binary, no tarball.

## Integrity

- Every bundle ships a `SHA256SUMS` file; `dist/smoke.sh`
  re-verifies with `sha256sum -c` before running anything.
- `manifest.json` pins what the checksums cannot: package
  version, `rustc` host triple, toolchain channel, and the
  `Cargo.lock` hash. Rebuilds compare manifests first.

## Notices

License metadata lives in the workspace (`publish = false`, and every
member inherits `license = "AGPL-3.0-only"` from the root manifest, a
fact the license gate refuses to let a member drop), so `dist/notices.sh` generates
`THIRD-PARTY-NOTICES` from `vendor/*/Cargo.toml` (`name`,
`version`, `license`) — fully offline, deterministic
(sorted, pinned to the vendored closure). Eve's own crates are
listed separately as workspace sources. Any vendored crate
missing a `license` field fails the script loudly instead of
shipping a silent gap.

## Reproducibility

- Pinned toolchain (`rust-toolchain.toml`, currently 1.97.1),
  vendored sources (`.cargo/config.toml`
  `replace-with = vendored-sources`), `--locked --offline`
  builds.
- Tarballs are deterministic: `tar --sort-name
  --mtime="@$SOURCE_DATE_EPOCH"` (default epoch = `Cargo.lock`
  mtime), fixed owner/group. `dist/README.md` holds the
  step-by-step instructions.
- Debug profile is the test default (fast); `--release` is the
  human channel. Both profiles produce the same layout.

## Platform validation matrix

Single-Linux-host alpha stance: only the build machine's target
is validated.

| Target | Status |
|---|---|
| `x86_64-unknown-linux-gnu` | Smoke-tested (`eve-cli/tests/package.rs` + `dist/smoke.sh`) |
| `aarch64-unknown-linux-gnu` | Not validated: no runner available |
| `x86_64-apple-darwin` / `aarch64-apple-darwin` | Not validated: no runner available |
| `x86_64-pc-windows-msvc` | Not validated: no runner available; scripts assume POSIX (`tar`, `sha256sum`) |

`package.sh` records the actual host triple in `manifest.json`
and refuses to stamp any other triple as validated. Adding a
platform means adding a runner, running the same smoke, and
extending this table — never editing the table by hand.

**What the gate proves, and what it cannot.** The smoke reads the
manifest back out of the shipped tarball (the staging copy is removed
by the script's EXIT trap, so the tarball is the artifact an operator
receives) and requires the stamped `target` to be the host triple this
run actually saw — a manifest naming a different triple fails the gate
(`packaged_artifacts_smoke`, whose manifest reader is `Manifest::parse`). The `validated` flag is checked for
*agreement* with that triple, not for being computed: this gate only
runs on the one host where the two are indistinguishable, so a
hardcoded `true` would look identical to a computed one here. Proving
the computation needs a `rustc` shim on `PATH` reporting a foreign
triple, which costs a full package build inside the workspace's
heaviest fixture; it is the named next step, not a claim this gate
makes.

## Smoke contract (`dist/smoke.sh` + `eve-cli/tests/package.rs`)

1. `SHA256SUMS -c` passes for both bundles.
2. Extracted `bin/eve --version` prints the packaged version.
3. The bundled `.wasm` starts with the component preamble
   (`\0asm` + component version bytes).
4. `THIRD-PARTY-NOTICES` is non-empty and covers the vendored
   closure count.
5. `cargo install --locked --offline --debug --path
   crates/eve-cli --root <tmp>` succeeds and the installed `eve --version`
   matches (cargo channel retained).
6. No network access: scripts never fetch, upload, or publish.
7. **Provenance, not just shape.** A guest `.wasm` found in more than
   one candidate build directory is a refusal, not a first-sorted pick:
   the packager must not silently ship an artifact whose provenance it
   cannot prove. The fixture plants a stale component outside the
   package's own build dirs (so the pre-build sweep misses it) and
   requires the uniqueness check to fail closed
   (`stale_wasm_artifact_fails_closed`). This was enforced before it
   was written down; it is in the contract because a release gate that
   ships an unproven artifact is the failure this whole milestone
   exists to prevent.

The two fixtures in `crates/eve-cli/tests/package.rs` serialize against
each other on one lock because both drive `dist/package.sh` against the
shared `target/` tree. **The smoke re-enters cargo**: `package.sh` runs
`cargo build --locked --offline`, so it contends for the same target
lock the suite that invoked it is holding. It is therefore the heaviest
gate in the workspace, and a transient failure here is an environment
symptom until proven otherwise — not a contract breach, and not a reason
to relax what it checks
(`packaged_artifacts_smoke`).

## Non-goals

Registry publication, installers, auto-update, code signing,
and multi-platform CI. Those need runners and signing
infrastructure this goal explicitly does not build.
