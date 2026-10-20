# Development quality gates

## Reproduce locally

Prerequisites: Bash, GNU coreutils (`timeout`, or `gtimeout` on macOS), Rustup,
the toolchains/components in `rust-toolchain.toml`, Rust 1.95, and Python 3 for
the three gates that parse YAML and this ledger with it (`scripts/test-gates.sh`,
`scripts/check-ledger-attribution.sh`, and the `lints` gate's
`scripts/check-crate-lints.sh`). No provider credentials, running
services, or external accounts are needed for gates.
Provision toolchains explicitly before verification; the runner never installs them.
The Rustup launcher may provision a missing pinned toolchain, so use an already
provisioned machine for a strictly network-free run. Cargo gates use locked,
offline resolution (formatting does not resolve dependencies). Currently all
workspace packages are local. Future dependency additions must be deliberately
fetched before offline verification; missing caches fail rather than skip checks.
External dependencies are vendored (`vendor/` + `.cargo/config.toml` source
replacement) so locked+offline gates — including the MSRV check on the 1.95
floor — resolve identically on every toolchain. Registry surgery (add/update/precise) requires the vendor
pointer disabled (`mv .cargo/config.toml aside`, mutate, `cargo fetch`,
`cargo vendor`, prune prebuilt `lib/*.a|*.lib` from Windows-only crates with
matching `.cargo-checksum.json` file-entry removal, restore config); never
commit a `Cargo.lock` that the vendored tree cannot satisfy.
After any blanket `cargo update`, re-apply the pinned versions below
via `cargo update -p <crate> --precise <ver>`, then re-vendor.
`eve-install` pulls `sha2 =0.10.9`
(+ `block-buffer`, `crypto-common`, `digest`, `generic-array`,
`typenum`, `version_check`; `cfg-if`/`cpufeatures` already vendored)
for manifest SHA-256 checksums; MSRV-clean per the msrv gate.
The WASM guest fixture is workspace-excluded with its own lockfile at
`crates/eve-wasm-guest-fixture/Cargo.lock`; root `cargo update` and
re-vendor commands do not cover it.

```sh
# The outer bound must exceed the sum of the per-gate budgets: `verify.sh`
# runs six gates at 600s each, so a bound below 3600s kills a run that is
# still progressing and then reports it as a failure.
timeout --kill-after=5s 3900s bash scripts/verify.sh
timeout --kill-after=5s 4200s bash scripts/test-gates.sh
```

Use `gtimeout` for the outer command on macOS. Scripts resolve their own workspace
root, independent of the caller's working directory.

## Installed binary

`~/.local/bin/eve` is a symlink to `target/debug/eve`, so source
changes reach the shell only after a rebuild — a stale binary shows
stale behavior with no error. Rebuild after every source change:

```sh
cargo build -p eve-cli --offline   # refreshes target/debug/eve in place
```

`verify.sh` defaults to all
six gates in order: `fmt`, `check`, `clippy`, `test`, `msrv`, `lints`; a single selector is
also accepted. It prints each result and exits on the first failure with that
command's status, without piping output through commands that mask failures.
All Cargo invocations have a 600-second default deadline plus 5-second
forced-kill grace. The workspace suite includes process, MCP, and soak
integration tests and can legitimately run for several minutes under
shared-host load; focused runs may override the deadline.

The 600-second default assumes a **warm target directory**. A cold
`cargo test --workspace` in a fresh checkout first compiles the test profile
for heavy dependencies (wasmtime, aws-lc-sys, aws-lc-rs), which can exceed the
deadline on its own and exit 124 with no test failure — observed on 2026-09-25
in a clean worktree, where the same gate passed once the target was warm. Warm
the target first (`cargo test --workspace --no-run --offline`, or run the
`check` gate before `test`), or raise the deadline within its documented cap.
A 124 from the `test` gate on a fresh clone is a cold-compile timeout, not a
test result: re-run before investigating.
`EVE_GATE_TIMEOUT_SECONDS=1..600` overrides the per-gate deadline, never
disables it; adjust the outer deadline accordingly. GNU timeout terminates
the ordinary process
group (including the parked negative-test child), not just the Cargo parent.
Detached/session-escaping processes are not supported fixtures or a sandbox claim.
An ordinary deadline exits 124; forced-kill escalation can exit 137. Invalid input
or absent timeout tooling fails closed. MSRV checks compilation, not full tests.

## Lint and panic policy

- Production code (`src`, bins) never calls `.unwrap()`: fallible paths
  use `.expect("reason")` with a message naming the invariant, or return
  a typed error; `.unwrap()` appears only in tests. Shared lints come
  from `[lints] workspace = true` in every crate (`unsafe_code =
  "forbid"`, `missing_debug_implementations = "warn"`, and
  `clippy::unwrap_used = "deny"`). The standard clippy gate checks
  workspace libraries and binaries with `-D warnings`, plus every
  workspace build script via `scripts/clippy-build-scripts.sh`
  (custom-build targets are production code); integration
  tests remain ordinary Rust tests and may use concise `unwrap`/`expect`
  assertions. `tests/fixtures/quality/clippy.rs` is the standing proof
  the gate catches `clippy::unwrap_used` in a crate that opts in, and
  `tests/fixtures/quality/clippy-build.rs` is the same proof for
  build scripts.
- MSRV floor is 1.95 (`rust-version.workspace`), checked by the
  `verify.sh` msrv gate on that MSRV toolchain — `cargo +1.95`, not the
  1.97.1 pin, so the floor is enforced independently of the pin: no
  post-1.95 language or library features, no new dependencies without
  vendoring.

## Terminal dependencies

The retired terminal surface's versions and their MSRV pinning live
here rather than being restated per design doc
(`docs/design/tui-chat-v0.md`'s compatibility section defers to this
file). The fullscreen surface is back
(`docs/design/tui-revival-v0.md`), so the active `eve-cli` binary
carries the terminal libraries again — `eve-tui`, `ratatui` and
`crossterm` — and they are named in exactly one module,
`crates/eve-cli/src/tui.rs`. The line surface holds the other half of
the line: it names none of them, because a pipe that received one
escape sequence would be a broken pipe. The interactive prompt editor
(completion, history) enters its terminal mode through the `stty`
subprocess and reads bytes with std, adding no dependency. The
versions below apply to the `eve-tui` crate and to the active driver
that uses it.

- Versions: `ratatui` is required as `0.29` and resolves to 0.29.0;
  `crossterm` is required as `0.28.1` and resolves to 0.28.1. Both are
  declared in `crates/eve-tui/Cargo.toml` and in
  `crates/eve-cli/Cargo.toml` (the fullscreen driver needs them
  directly),
  and the resolution that actually builds is `Cargo.lock` plus the
  vendored tree — the manifest range is a floor, not the version in use.
- Declared MSRVs, all below the workspace floor and all expected to be:
  ratatui declares `rust-version = 1.74.0`, crossterm `1.63.0`, and the
  transitive `instability` 0.3.1 declares `1.61`. `unicode-segmentation`
  1.12.0 declares no `rust-version` at all.
- The pinning rule: a dependency's declared MSRV is a claim about that
  crate, not this workspace's floor, and it is never what enforces the
  floor. The `verify.sh` msrv gate compiling on 1.95 is what enforces it,
  so every crate above — including `unicode-segmentation`, whose bound is
  whatever that gate proves rather than anything it states — must build
  on 1.95. A vendored crate that starts needing post-1.95 language or
  library features fails that gate instead of quietly raising the floor;
  raising the floor is a deliberate change to `rust-version.workspace`
  and to this paragraph, not a side effect of a dependency bump.

## Fixture conventions

- Crate unit tests live in `src` under `#[cfg(test)]`; integration tests live in
  `crates/<crate>/tests/`. Shared inert input data belongs in `tests/fixtures/<area>/`.
- Root fixture `.rs` files are **data**, not workspace members or test targets.
  `scripts/test-gates.sh` copies negative sources into an isolated temporary Cargo
  package. It never edits production sources, never changes workspace membership,
  and removes only its own temporary directory using an EXIT trap.
- The standalone gate harness first proves a clean package passes, then expects
  specific exit statuses and diagnostic markers for format, compile, lint, test,
  timeout, invalid-deadline, and fail-fast cases. Unrelated failures are failures
  of the harness, not accepted evidence. It is not invoked by any Rust test, so
  there is no recursive test-runner chain.
- Tests must be offline and deterministic: no live model, credentials, user files,
  wall-clock dependence, or arbitrary sleeps. Use explicit seeds, injected clocks,
  small byte-exact inputs, and isolated temporary storage. The deliberate timeout
  fixture parks indefinitely solely to verify the external deadline mechanism.
- Name success/error/cancellation cases, document each fixture's expected result,
  and assert stable semantic markers, not whole compiler diagnostics or timestamps.
  Never update expected output just to hide a regression. Keep input sizes capped;
  hostile-input fixtures must be inert. Large data should be generated deterministically.
- No private session content, production tokens, or third-party copyrighted code in
  fixtures. Domain fake models, clocks, and storage fault seams belong to EVE-05;
  this goal defines conventions and gate fixtures, not those runtime implementations.

## The claim loop

`docs/design/tui-claim-loop.md` is the specification the improvement
loop runs from: its target is the TUI contract claims in
`docs/design/tui-chat-v0.md` and `docs/design/tui-read-v0.md`, one claim
per turn, with the metric it has always run unchanged. The open claims
are a queue in that file; `bash scripts/tui-claim-queue.sh` prints the
next one, and `crates/eve-community/tests/claim_loop.rs` fails when the
spec stops naming both contracts, when the metric block drifts from the
recorded command, when an entry no longer points at the words it is
about, or when a checked entry neither names a test that exists nor
closes as a correction that removed its claim and left the words it
quotes in the doc.

## CI and platform coverage

`.github/workflows/quality.yml` is a GitHub Actions **definition only**. It offers
manual `workflow_dispatch` only, no push/PR trigger, publication, or secrets. It
uses a commit-pinned checkout with read-only permissions and no persisted Git
credentials, provisions the declared toolchains, and calls the same two scripts.
No account, remote, push, installation into user profiles, or remote workflow run
was created/performed for this goal. A manual trigger in the YAML is not permission
to execute it: obtain separate operator authorization first.

| Platform | Evidence / status | Remaining work |
|---|---|---|
| Linux x86_64 GNU host | Local gate execution target | Record actual results in the EVE-03 review evidence |
| GitHub ubuntu-24.04 runner | Definition provided, remote execution untested | Authorized first remote run |
| macOS Intel/Apple Silicon | Untested; Bash + GNU coreutils runner designed to work | Native build/test/timeout verification |
| Windows native | Untested; shell runner not supported natively | Native bounded-process runner and CI design |
| WSL Linux | Untested; not proof of native Windows support | Run Linux gates inside WSL |
| Linux ARM64 / musl | Untested | Toolchain availability and native/cross-target checks |

Linux-first is sequencing, not a portability guarantee. Do not claim a platform
passes based on compiling another target or on a CI matrix that was never run.
