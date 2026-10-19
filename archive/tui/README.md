# Retired TUI reference archive

Eve's supported interface is a plain CLI: submit a prompt, answer required
questions, receive a settled result. The fullscreen TUI is retired, not a
second supported frontend. Reviving it requires an explicit product decision.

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
its source is preserved in-tree at `crates/eve-tui`, where no shipped
binary uses it, and it is built and tested by the workspace gates.
This directory is reference material, not a
supported build target. Historical manifests and tests may refer to their
original workspace-relative paths; they are not runnable unchanged here.
Do not use archived claims or test names as evidence of current CLI behavior.

No vendored build inputs are removed as part of retirement. Transport-neutral
`eve-frontend` models and journal/replay contracts remain active. Explicit
`eve plugin dev --watch` is a developer utility, not a session UI.
