# AGENTS.md — Eve contributor notes

Rust coding harness (Pi/dsh-inspired), offline-first. Read
`docs/development.md` before changing anything; the plan of record
is `docs/design/plugin-loadout-v0.md`, the contract map is
`docs/roadmap.md`.

## Gates (must stay green)

```sh
bash scripts/verify.sh      # fmt, check, clippy, test, msrv
bash scripts/test-gates.sh  # negative gate fixtures
```

Rust 1.97.1 pinned, MSRV floor 1.95. Locked + offline builds only.
Production code uses `.expect("reason")`, never `.unwrap()`
(tests only). Every crate carries `[lints] workspace = true`.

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
