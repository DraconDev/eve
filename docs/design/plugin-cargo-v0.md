# Cargo plugins: manifest bridge + store CLI (v0)

## Scope

A cargo project declares its plugin identity in
`[package.metadata.eve]`; Eve derives a hashed `eve-plugin.json`
from it, then installs through the unchanged `eve-install` flows
(local, git-pinned, cargo-built). No registry, no resolution, no
network: every source stays operator-named and explicit.

## Metadata schema

```toml
[package.metadata.eve]
entry = "run.sh"          # file flow: must be listed in `files`
binary = "my-plugin"      # cargo flow: built, never listed
files = ["run.sh", "README.md"]
```

`name`/`version` default to the `[package]` values. `entry`
defaults to `bin/<binary>` in cargo flow and is required otherwise.
`files` defaults to `[entry]` (file flow) or `["Cargo.toml"]`
(cargo flow). Only a strict TOML subset is recognized (strings,
string arrays, `#` comments, dotted sections); anything else is
refused, never guessed.

Derivation (`eve-install::materialize_cargo_manifest`):

- Missing manifest → derive and write beside `Cargo.toml`.
- `Cargo.toml` newer than the manifest → the derivation is stale,
  regenerate (version bumps flow into `update`).
- Manifest newer, or no metadata section at all →
  hand-maintained; used as-is, never overwritten.

## Store CLI

```sh
eve plugin add <source> --name <n> [plugins-dir] [--replace]
eve plugin add <remote> --git-commit <sha> --name <n> [plugins-dir] [--replace] [--git-bin <path>]
eve plugin add --cargo <project-dir> --name <n> [plugins-dir] [--replace] [--cargo-bin <path>]
eve plugin list [plugins-dir]
eve plugin update <name> <source> [plugins-dir] [--git-commit <sha> --git-bin <path>] [--cargo --cargo-bin <path>]
eve plugin remove <name> [plugins-dir]
eve plugin enable|disable <name> [plugins-dir]
```

The store defaults to `./.eve-plugins` (explicit, session-local;
no HOME writes without a path). Bare tool names (`git`, `cargo`)
resolve through PATH explicitly at the CLI; the installer only
accepts absolute paths. Fresh installs are disabled until `enable`.
Git updates are explicit replace-installs against a new pinned
commit (there is deliberately no `upgrade_git`); the previous tree
is retained for `rollback` when replacing.

## Non-goals

- Hosted indexes, version resolution, lockfile-mediated upgrades.
- Building non-Rust projects (the `build` manifest section covers
  approved script builds; see `plugin-install-v0`).
- Touching `eve-config` trust snapshots: install state stays
  on-disk fact, `plugins.allow` stays the operator-trust layer.
