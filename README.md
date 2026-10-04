# Eve

A Rust coding-agent harness with a terminal surface, a local web
workbench, headless/CLI frontends, extensive community-oriented runtime
plugin support, and a tiny trusted core.

Bare `eve` opens the terminal surface; `eve web` serves the workbench in a
browser and `eve exec` runs one-shot turns in a pipe. The TUI was
retired once and is now a supported product surface again — it is the
default because a terminal surface fails *legibly* without one (it says
so and names the surfaces that do not need a terminal), where the
workbench fails like a broken install on a machine with no port and no
browser.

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
| `eve-web` | Localhost web transport and neutral session projection | eve-frontend, eve-core |
| `eve-cli` | Binary wiring across core, web, and headless contracts | workspace runtime crates |

Dependency rule: `eve-core` and `eve-plugin-api` never depend on providers,
UI libraries or each other; `eve-cli`/`eve-web` are composition points.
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
timeout --kill-after=5s 660s bash scripts/verify.sh
timeout --kill-after=5s 660s bash scripts/test-gates.sh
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

Not yet decided. Do not copy GPL-3.0-only code (e.g. zerostack) into this
repository; see `docs/research/harnesses.md` for license notes on reviewed
projects.
