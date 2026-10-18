# Eve

A Rust coding-agent harness with plain CLI prompt/result frontends,
extensive community-oriented runtime plugin support, and a
tiny trusted core. The local web workbench was retired on 2026-Q?
(per `docs/design/web-retirement.md`); there is no browser UI. The
fullscreen terminal surface was retired per
`docs/design/plain-cli-v0.md` and is preserved only as reference
source under `archive/tui/`; there is no alternate-screen UI.

Bare `eve` (or `eve chat [session-root]`) runs a plain line-oriented
prompt loop and `eve exec` runs one-shot turns in a pipe. Each
submitted line prints one settled result; necessary questions and
actionable errors go to stderr, and no escape sequences, token
animation, or live transcript is ever emitted.

This repository currently contains the **bootstrap workspace** (EVE-02) and the
approved research/design documents. The implementation follows the gated
milestones in [`docs/design/implementation-plan.md`](docs/design/implementation-plan.md)
with the dependency roadmap in
[`docs/design/implementation-backlog.md`](docs/design/implementation-backlog.md).

## Workspace layout

| Crate | Role | Depends on |
|---|---|---|
| `eve-core` | Trusted kernel contracts (event spine, journal, agent loop) | nothing |
| `eve-plugin-api` | Public subprocess plugin protocol (v0 framing, byte caps) | nothing |
| `eve-cli` | Binary wiring across core and headless contracts | workspace runtime crates |

Dependency rule: `eve-core` and `eve-plugin-api` never depend on providers,
UI libraries or each other; `eve-cli` is the composition point. The
view model lives in `eve-frontend::view` (see
`docs/design/web-retirement.md`); `eve-cli` drives it through the
plain prompt/result adapter.
The dependency graph is checked on every change to these manifests.

## Toolchain policy

- `rust-toolchain.toml` pins the exact stable toolchain (currently `1.97.1`)
  used by the local quality gates.
- `rust-version = "1.95"` in `[workspace.package]` is the MSRV floor; the
  workspace is verified to compile on 1.95 in addition to the pinned toolchain.
- `rustfmt` uses edition-2021 defaults (`rustfmt.toml`); clippy MSRV is 1.95
  (`clippy.toml`).

## Local quality gates

From the repository root:

```sh
timeout --kill-after=5s 3900s bash scripts/verify.sh
timeout --kill-after=5s 4200s bash scripts/test-gates.sh
```

The shared runner checks formatting, compilation, Clippy (warnings denied), tests,
and MSRV with per-command deadlines. The separate fixture harness proves failures
propagate without modifying workspace sources. See [development conventions](docs/development.md)
for prerequisites, gate selectors, fixtures, CI authorization, and platform coverage.

`unsafe` code is forbidden workspace-wide; lints are declared in
`[workspace.lints]` and inherited by every crate.

## Status

Research and design are complete and were independently approved; the
implementation backlog (EVE-01…EVE-51) is queued and in progress. Nothing here
is a release; publication, CI runs against external services, and live
provider/API use are out of scope until separately authorized.

## License

AGPL-3.0-only (decided, EVE-81: `Cargo.toml` declares `AGPL-3.0-only` and the
tracked `LICENSE` is AGPL-3.0; see `docs/design/plugin-loadout-v0.md` and
`docs/roadmap.md` for the recorded decision). AGPL-compatible inbound code is
welcome; copy code under stricter licenses only after an explicit decision
update.
