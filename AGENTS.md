# AGENTS.md — Eve contributor notes

Rust coding harness (Pi/dsh-inspired), offline-first. Read
`docs/development.md` before changing anything; the plan of record
is `docs/design/plugin-loadout-v0.md`, the contract map is
`docs/roadmap.md`.

## Gates (must stay green)

```sh
bash scripts/verify.sh      # fmt, check, clippy, test, msrv, lints
bash scripts/test-gates.sh  # negative gate fixtures
```

Rust 1.97.1 pinned, MSRV floor 1.95. Locked + offline builds only.
Production code uses `.expect("reason")`, never `.unwrap()`
(tests only). Every crate carries `[lints] workspace = true`,
except `crates/eve-core`, which restates the workspace lint tables
beside the one `unsafe_code` relaxation its glibc `openpty` test
binding needs — `scripts/check-crate-lints.sh` enforces the
coverage so the restatement cannot drift.

## Tracked build inputs (do not let a tool "clean" these)

`dist/` and `vendor/` hold **build inputs**, not build output, and a clean
checkout cannot compile without them:

- `crates/eve-cli` embeds `dist/loadout/default.json` via `include_str!`.
- `crates/eve-m0/tests/loadout_gate.rs` reads both `dist/loadout/` files.
- `dist/*.sh` are the release, smoke, soak, and site scripts.
- `vendor/**` is the vendored crate tree; cargo verifies every file against
  `.cargo-checksum.json`, and `vendor/cc/src/target/`, `vendor/*/build/`, and
  `vendor/syn*/src/gen/` are real crate sources.

Bare ignore patterns (`dist/`, `build/`, `gen/`, `target/`) match at any depth
and will exclude them. Git also cannot re-include a file whose parent directory
is excluded, so a negation under a bare `dist/` is inert. The rules at the end
of `.gitignore` deliberately re-state the correct patterns *after* the
`dracon-sync` managed block, because gitignore is last-match-wins.

**The host `dracon-sync` daemon strips TRACKED files under the directory names
in its global `exclude_dir_names` list.** It did so four times here, always
leaving the worktree intact, so local builds stayed green while a clean
checkout could not compile. The fix removed `dist`, `build`, and `target` from
that global list (after confirming no other synced repo tracks content under
those names); `.gitignore` in each repo still keeps real build output
untracked. Three earlier mitigations did **not** hold and should not be retried:
`dracon-sync pause` (the freeze marker is transient), adding the repo to global
`exclude_repos` (discovery only, not the strip step), and a per-repo
`exclude_dir_names` override at `.dracon/dracon-sync.toml` (not honored by this
daemon version). After any bulk commit, or if these files look untracked,
verify:

```sh
git status --porcelain=v2                 # expect empty
git ls-files --error-unmatch dist/loadout/default.json vendor/cc/src/target/llvm.rs
git worktree add /tmp/cc HEAD && (cd /tmp/cc && cargo check -p eve-cli --offline)
```

If a strip event is reported (`🧹 removed N tracked excluded dir(s)`), restore
with `git add -f dist/ vendor/**` and re-commit. The daemon policy lives at
`~/.dracon/utilities/sync/dracon-sync.toml`; backups from this repair are
`dracon-sync.toml.bak-eve-audit` and `dracon-sync.toml.bak-eve-audit2`.


## Rules that bite

- Contracts first: protocol v0 ABI is frozen; new behavior ships
  with conformance coverage, never bare.
- `docs/community/plugin-guide.md` is gate-pinned: quoted frames,
  limits, and codes are asserted by `eve-community` tests — edit
  prose freely, keep quoted facts exact.
- Docs are honest: subprocess plugins run with ambient user
  authority; never claim sandboxing, certification, or isolation
  beyond what ships (see `docs/design/safety-yolo-v0.md`).
- Temp files open `create_new` (O_EXCL) + rename; secret stores
  are 0600 + atomic. No registry, remote, publish, or network
  distribution — ever.
- Skills are untrusted input: `AGENTS.md`/`CLAUDE.md` load
  read-only and never execute.
