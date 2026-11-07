# Audit fix plan — 38 open findings (30 FIX + 8 DECIDE)

Source of truth: `.pi-glla/audit-loop/findings.md` (594 lines, 406 closed). This file is a
file-queue so the work can run without a supervised goal. Each milestone below is one
or more small, single-focus changes; each fix lands with its own commit and its
ledger disposition flips `- [x]` → `- [x] … — fixed in <hash>`.

Work in severity order. DECIDE items are never queued or silently fixed — they need
your call first (milestone 1), then their FIX follow-through lives in the relevant
milestone.

## Milestone 1 — DECIDE questions (8)

- [x] D1 wire usage cache — `wire.rs:532`: extend with `cache_read/write` (exact-keys ABI change + fixture/test updates) or document cache=0?
- [x] D2 `tool/edit` off vs symlink — `session.rs:351`: resolve-through, refuse, or leave lying?
- [x] D3 git unbounded `repo` — `eve-git:649`: narrow to project root or leave as-is?
- [x] D4 RPC error `token()` rule — `framing.rs:129`: keep frozen rule + host-side per-call fail, or relax to UTF-8 + version bump?
- [x] D5 rollback across restarts — `eve-install:1266`: preserve backup for rollback, or declare same-session-only?
- [x] D6 aggregate install cap — `eve-install:36`: add `MAX_INSTALL_BYTES` or document 8 GiB worst case?
- [x] D7 `poll_event` state bypass — `provider-host:240` vs `400`: apply guard or document latent-only?
- [x] D8 EVE-85 posture — `roadmap.md:423` vs `session.rs:5071`: rewrite roadmap to YOLO+hard-deny, or re-arm the Ask gate?

## Milestone 2 — HIGH admission earmark base64

- [x] HIGH earmark sized on RAW bytes, frame is base64 — `segments.rs:794` vs `envelope.rs:264`: near-cap outputs always refused `RecordSize`, call journaled `Unknown` (`eve-loop:1711`)

## Milestone 3 — Provider redaction + header sample (openai.rs)

- [x] MED redaction prefix-only, never compares configured key — `openai.rs:120`
- [x] LOW oversize-header diagnostic embeds 64 raw peer bytes — `openai.rs:682`

## Milestone 4 — @mention memory + image budget (session.rs)

- [x] MEDIUM read-whole before cap — `session.rs:15236`: one `@` on a multi-gigabyte file pulls it all into RAM
- [x] MEDIUM image mentions bypass aggregate budget — `session.rs:15221`: `N×8 MiB` into one turn

## Milestone 5 — tool/edit symlink (session.rs)

- [x] MEDIUM reads target, renames over symlink, reports success — `session.rs:1171,1229` (outcome per D2)

## Milestone 6 — Git deadline lock (eve-git)

- [x] MEDIUM kill takes the waiter-held lock, ignores `timeout_ms` — `eve-git/src/lib.rs:441,506`

## Milestone 7 — Invalid CallId abort (eve-loop)

- [x] MEDIUM one bad provider id kills the whole turn — `eve-loop/src/lib.rs:1670`

## Milestone 8 — eve-observe measurement gaps (3)

- [x] MEDIUM per-pid stat-failure guard unreachable — `process.rs:192`: partial tree, `missing` empty
- [x] LOW `/proc` entry errors swallowed — `process.rs:183`
- [x] LOW negative-rss `None` vs "real observation" contract — `process.rs:96`

## Milestone 9 — eve-bash hangs and dispatch (3)

- [x] MEDIUM pump-join hang wedges plugin — `lib.rs:910`
- [x] LOW fallback frame id `"bad-output"` — `main.rs:55`
- [x] LOW dispatch after EOF — `main.rs:166`

## Milestone 10 — eve-install guards + D6 (3)

- [x] LOW prebuilt/cargo join before store-name gate — `lib.rs:1709,2074`: `../../../` escapes store
- [x] LOW `enable` ignores build-hash drift — `lib.rs:2317`
- [x] D6 aggregate cap outcome applied — `lib.rs:36`

## Milestone 11 — Supervise + SDK + wire doc (3)

- [x] LOW `try_notify` blocks on full pipe — `eve-supervise:403` vs hooks "never blocks"
- [x] LOW SDK `.expect()` on EOF → panic 101 — `eve-plugin-sdk:75`, `eve-bash:main.rs:45`
- [x] LOW wire "last wins" dead doc — `wire.rs:90,263`

## Milestone 12 — eve-mcp + share + fleet (4)

- [x] LOW `"tools": false` still offered — `eve-mcp/src/lib.rs:397`
- [x] LOW bad HTTP status line → `code: 0` — `eve-mcp/src/http.rs:261`
- [x] LOW export can exceed verifier `MAX_TOTAL_BYTES` — `eve-share/src/lib.rs:26`
- [x] LOW `s-10` sorts before `s-2` — `eve-fleet/src/lib.rs:231`

## Milestone 13 — Doc drift batch (5)

- [x] HIGH core-contracts `660s` vs `verify.sh` `600s` — `core-contracts.md:122`
- [x] MEDIUM license claim false — `release-artifacts-v0.md:35` vs `Cargo.toml:47` AGPL
- [x] MEDIUM roadmap line-editor stale — `roadmap.md:103` vs `plain.rs:641,352`
- [x] LOW usage single-session replay — `usage-ledger-v0.md:114`
- [x] LOW impl-plan budget carving stale — `implementation-plan.md:85`

## Milestone 14 — Gates + ledger

- [x] `bash scripts/verify.sh` green (fmt, check, clippy, test, msrv, lints)
- [x] `bash scripts/test-gates.sh` green (negative gate fixtures)
- [x] Every fixed line flipped with `— fixed in <hash>`, append-only diff preserved

## Milestone 15 — Handoff

- [x] Summary: outcome / changed files / evidence / test commands + results / unresolved / next
