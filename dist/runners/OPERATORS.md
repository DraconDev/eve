# Operator guide — beta smoke runners (EVE-71)

Local-only beta: each platform is validated by running its runner
on that hardware. Nothing here uploads, publishes, or needs the
network beyond the toolchain you already have.

## Linux x86_64 (validated here)

Prerequisites: rust 1.97.1, this checkout.

```sh
bash dist/runners/linux.sh /tmp/eve71-runner
# expected tail: LINUX RUNNER PASS
```

What it does: debug package + `dist/smoke.sh`, release package +
`dist/smoke.sh`, then `cargo install --locked --offline --path
crates/eve-cli` into a temp root and a `--version` match against
`Cargo.toml`. Validated on this host (see matrix).

## macOS aarch64 (operator Mac — unvalidated here)

Prerequisites: Xcode CLT (`xcode-select --install`), rust 1.97.1
(`rustup toolchain install 1.97.1`), GNU coreutils (`sha256sum`,
GNU `stat`, and GNU `tar`; install with Homebrew if needed — Homebrew
installs them as `gsha256sum`, `gstat` and `gtar`, and
`dist/gnu-tools.sh` resolves those names for the packaging scripts),
and this checkout on an Apple-silicon Mac.

```sh
bash dist/runners/macos.sh /tmp/eve71-runner
# expected tail: MACOS RUNNER PASS
```

What it does: host check (`aarch64-apple-darwin`), debug package
+ smoke, then the same cargo-install channel check as Linux.
Release packaging on the Mac is optional — debug already proves
the channel; add `--release` via `dist/package.sh --release` if
you want parity with Linux.

Timeouts: wrap long steps like CI does — see the current bounds in
`.github/workflows/quality.yml` (at the time of writing:
`timeout --kill-after=5s 5100s bash scripts/verify.sh` for the workspace
gates and `timeout --kill-after=5s 4200s bash scripts/test-gates.sh` for
the gate fixtures, or `gtimeout` from GNU coreutils on macOS). Copy the
numbers from the workflow, not from memory: an operator wrapping the Linux runner's
package/smoke steps in a smaller bound gets a SIGKILL mid-run on a
cold target and reads it as a product failure.

## Windows x86_64 MSVC (operator Windows — unvalidated here)

Prerequisites: VS Build Tools (MSVC), rust 1.97.1, PowerShell,
this checkout on 64-bit Windows.

```powershell
.\dist\runners\windows.ps1 -WorkDir C:\Temp\eve71-runner
# expected tail: WINDOWS RUNNER PASS
```

What it does: host check (`x86_64-pc-windows-msvc`), `cargo
build --locked --offline -p eve-cli`, `eve.exe --version`, then
the cargo-install channel check with a `Cargo.toml` version
match. GNU tar is NOT required — packaging on Windows uses
`Compress-Archive` equivalents; checksums via `Get-FileHash`.
See the script header for the exact commands.

## CI definitions (`.github/workflows/quality.yml`)

`quality.yml` is definition-only (`workflow_dispatch`, no push
triggers) and remote execution needs separate operator
authorization. It declares three jobs mirroring the local
runners:

- `linux` (`ubuntu-24.04`): `scripts/verify.sh` +
  `scripts/test-gates.sh`.
- `macos` (`macos-15`): package + smoke + install check, same
  steps as `dist/runners/macos.sh`.
- `windows` (`windows-2025`): build + version probe + install
  check, same steps as `dist/runners/windows.ps1`.

## Recording a result

After running on real hardware, update `dist/runners/matrix.md`:
set Validated to the machine/date and Status to PASS (with the
tail line) or FAIL (with the log excerpt). Only the build
machine's target counts as validated — no cross-compilation
claims without execution.
