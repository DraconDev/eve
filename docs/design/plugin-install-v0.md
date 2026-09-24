# Local plugin installation lifecycle v0 (`eve-install`)

## Scope

`eve-install` owns the on-disk lifecycle of first/subprocess
plugins under one operator-chosen `<plugins_dir>`: install from
explicitly requested local-path or pinned git sources, SHA-256
checksums, enable/disable/remove, install locking, and atomic
rollback. No registry service, no network distribution, no
version resolution: every source is named explicitly by the
operator (path or git remote + exact commit hash).

## Non-goals

- Distribution checksums and upgrade channels live at EVE-43/44;
  v0 checks tamper-evidence *of the copy* (source → staging →
  current), not provenance of the source itself.
- WASM guests (EVE-41/42) and declarative UI/commands (EVE-35/45).
- Touching `eve-config` trust snapshots: install state
  (`installed` + `enabled`) is on-disk fact; config
  `plugins.allow` stays the operator-trust layer. Effective
  availability = installed + enabled + config-allowed. The installer
  never edits config. The host startup bridge and transactional
  ABI-v0 activation contract are specified in
  `docs/design/pi-command-platform-v0.md`.

## Layout (all under `<plugins_dir>`)

```text
<plugins_dir>/
  .install.lock            # exclusive install lock (fail-fast)
  <name>/                  # current install: eve-plugin.json + files
  .staging/<name>.<pid>/   # in-progress copy + install.intent
  .backup/<name>/          # previous current, during commit only
  enabled                  # newline names, atomic replace, fsync
```

Only the installer writes here. Foreign files are ignored, never
scanned (the EVE-22 ledger lesson: refuse foreign files, don't
interpret them).

## Manifest (`eve-plugin.json`, in source root and installed copy)

Parsed with the `eve-provider` bounded JSON reader (no serde,
the fs/shell/git precedent). Shape:

```json
{
  "name": "my-tool",
  "version": "0.1.0",
  "entry": "bin/my-tool",
  "files": [{"path": "bin/my-tool", "sha256": "<hex>"}],
  "build": {"script": "make plugin", "approved": false}
}
```

- `name`: `PluginId` rules (shared validator).
- `entry`: relative path, `Component::Normal` segments only, no
  `..`, no absolute, must be in `files`.
- `files[].path`: same lexical rules; `sha256` is 64 lowercase
  hex of the source file bytes.
- `build` is optional. `approved:false` (or absent) means the
  script MUST NOT run. The installer never flips it; only an
  explicit `approve_build(name)` operator call does.

## Operations (all take `&mut Installer`; single-threaded, no races)

- `install_local(name, source_dir, opts)` — copy `files` from an
  absolute existing `source_dir` into staging, hashing each copy.
- `install_git(name, remote, commit, git_binary, opts)` —
  `git_binary` must be absolute (the `eve-git` rule); `remote`
  is a local path in tests (real deployments pass URLs, which
  the operator explicitly requested); `commit` is a full 40-hex
  (or 64-hex SHA-256) object name, never a branch/tag. Clone
  `--no-checkout` into staging, `checkout <commit>`, verify the
  manifest exists, then proceed as local.
- `approve_build(name)` — records operator approval for the
  installed manifest's build script; runs it via `eve-bash`
  (`/bin/sh`, timeout, group kill) with output capped; failure
  is an error, never silent. Without approval the install
  completes but the plugin is inert until approval+build.
- `enable(name)` / `disable(name)` — edit `enabled` atomically
  (temp + rename + dir fsync). Enabling requires installed +
  (no unapproved build script). Idempotent: enabling an enabled
  plugin is `Ok(Already)`. The `eve plugin enable` CLI additionally
  checks the user allowlist before changing state; the installer
  library does not rewrite or infer that permission.
- `remove(name)` — idempotent: absent plugin is
  `Ok(Removed{absent:true})`. Removes current + enabled entry;
  never touches `.backup` of another op. Removing an enabled
  plugin disables first, atomically.
- `status(name)` / `list()` — read-only views for hosts.

`opts`: `{ replace: bool }`. Name collision with different
content and `replace:false` → `Conflict` naming both versions.
`replace:true` is the explicit operator override.

## Atomicity: stage → verify → commit

1. **Stage**: create `.staging/<name>.<pid>/`, write
   `install.intent` (`{name, version, source}`) + fsync file and
   staging dir. Copy + hash every manifest file (streaming
   reads, 8 KiB chunks; files larger than `MAX_FILE_BYTES`
   (8 MiB) refused before copy).
2. **Verify**: re-hash staged files against the manifest;
   any mismatch → abort (staging removed), `ChecksumMismatch`
   naming the path. For git sources, `rev-parse HEAD` must equal
   the pinned commit.
3. **Commit**: `rename <name> → .backup/<name>` (if present),
   `rename staging → <name>`, write commit marker, fsync
   parent, remove backup. Failure between the renames leaves
   `.backup/<name>` + no commit marker.

**Crash recovery** (`Installer::open` runs it): staging dirs
with an intent but no commit marker are discarded; a `.backup`
with no commit marker is renamed back over current. Every
recovery is reported (`Recovered{discarded, restored}`), never
silent. Interrupted installation therefore always resolves to
the previous working tree or a clean absent — pinned by the
interrupted-install test (failure hook after N files, then
reopen + assert old version intact and staging gone).

**Locking**: `.install.lock` via `try_lock_exclusive` (the
kernel-mutex doctrine). Contention fails fast with
`Locked{holder}` (PID/boot diagnostics only) — no waiting, no
deadlines. The lock is held for stage+verify+commit only;
`status`/`list` never lock.

## Build scripts: approval is the boundary, never sandbox

- Manifest-declared `build.script` runs ONLY after explicit
  `approve_build(name)`; install/enable/remove never execute
  anything. No ambient lifecycle scripts exist: files named
  `postinstall`, hooks, or dot-scripts are inert data (copied
  + hashed like any file, never scanned for executability).
- Execution reuses `eve-bash::run_command` (absolute
  `/bin/sh -c`, `DEFAULT_TIMEOUT`, group kill, capped output).
  The script runs with cwd = installed dir, inherited env.
- `enable` refuses `BuildPending` (script declared, no
  approval yet) with an actionable error; after approval +
  successful build the manifest on disk records
  `build.approved=true` + `build.ran=true` (atomic rewrite +
  fsync) so the state survives reopen.

## Errors (`InstallError`)

`Io`, `Locked{holder}`, `Conflict{name, installed_version,
wanted_version}`, `ChecksumMismatch{path}`, `Manifest{reason}`,
`UnknownPlugin`, `BuildPending`, `BuildDenied` (script changed
after approval → approval voided, re-approval required),
`BuildFailed{head}`, `Git{head}`, `TooLarge{path}`,
`NotEmpty` (staging collision — never reuse). Every variant
names the plugin and the decisive fact; remote output only as
token-cleaned heads.

## Limits

`MAX_FILE_BYTES = 8 MiB`, `MAX_FILES = 1024`,
`MAX_MANIFEST_BYTES = 64 KiB`, `MAX_PATH_BYTES = 1024`.
Build output capped by `eve-bash` (`MAX_OUTPUT_BYTES`).

## Tests (local fixtures only, no network)

- interrupted install (failure hook → reopen → old tree intact)
- name/version conflict (`replace:false` errors, `:true` swaps)
- idempotent remove (absent → `Ok`, enabled → disabled+gone)
- build approval (no marker after install/enable-refused;
  approve → marker; tampered script after approval →
  `BuildDenied`)
- no ambient scripts (decoy `postinstall.sh` copied, never run)
- git source from a local fixture repo (init + commit via the
  absolute git binary, `GIT_CONFIG_NOSYSTEM=1`, repo-local
  identity; clone by path; wrong pin → `Git` error; unborn HEAD
  refused)
- lock contention (second `Installer` on same dir → `Locked`)
- recovery sweep (orphan staging discarded, backup restored,
  reported)
