# Retired TUI reference archive

Eve's line surface is a plain CLI: submit a prompt, answer required
questions, receive a settled result. That contract still holds for the bytes
it owns - a pipe, a redirect, a script, `eve chat` by name.

The fullscreen surface is back, by an explicit product decision
(`docs/design/tui-revival-v0.md`): a bare `eve` on a terminal opens it.
This directory stays reference source. The driver that runs today is
`crates/eve-cli/src/tui.rs`, written against the current session API; the
files under `cli/src/` are the pre-retirement snapshot, kept for what they
say about the shape rather than for what they do.

## Provenance

The initial reference snapshot is from revision
`75fdad2b1095a50bce21203b03f55770806054ec` on `main`, immediately before the
plain-CLI migration. Files under `cli/src/` preserve the former driver,
session integration (including presentation-specific unit tests), and themes.
The session snapshot includes shared execution code for context; the active
session implementation remains authoritative for current execution behavior.
`cli/tests/` preserves the former fullscreen/default-surface expectations.

Further retired presentation scripts and design/claim-gate artifacts
are relocated here during the migration, with their original layout
recorded in the migration notes. The fullscreen *renderer* was not:
its source is preserved in-tree at `crates/eve-tui`, where a shipped binary
uses it again, and it is built and tested by the workspace gates.
This directory is reference material, not a
supported build target. Historical manifests and tests may refer to their
original workspace-relative paths; they are not runnable unchanged here.
Do not use archived claims or test names as evidence of current CLI behavior.

No vendored build inputs are removed as part of retirement. Transport-neutral
`eve-frontend` models and journal/replay contracts remain active. Explicit
`eve plugin dev --watch` is a developer utility, not a session UI.
