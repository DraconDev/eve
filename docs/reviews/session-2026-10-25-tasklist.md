# Session audit tasklist — pi-session Oct 25 → Nov 2

Source: `pi-session-2026-10-25T23-01-53-973Z_01a1754c-8eb5-743b-9508-20f197e4f6a8.html`
(96 MB, 15262 entries, 41 user turns, Oct 25 – Nov 2).

Method: HTML `session-data` JSON decoded to text, split into 8 chunks
(~1.16 MB each), each audited for TODOs / decisions / bugs / open
questions / commitments / files, then deduplicated into this list.
Work products: `/tmp/session-audit-01a19a36/` (`full.txt`, `chunks/`,
`index.json`, `extract.py`, draft `TASKLIST.md`).

## Worktree anchor (verified Nov 2)

- HEAD is `1187bbc5` (pre-TUI-cut revision from the session).
- The session's end state sits **uncommitted**: 194 changed paths,
  187 files, +5575/−3448 (TUI cut staged, remainder unstaged).
- `.pi-glla/goals/` is empty; the phase-facts goal
  `20261029085158-21gn3s` is in `.pi-glla/archive/` (completed).
- Nearly every fix below is present in the worktree but unlanded.
  The dominant task is therefore landing + re-verifying, not rebuilding.

## P0 — genuinely remaining work

- [ ] Land the 187-file uncommitted state: review the staged TUI cut
  (`crates/eve-tui` → `archive/tui/retirement-20261029/`) plus the
  unstaged remainder, then commit as one or a few coherent commits.
- [ ] Re-run `bash scripts/verify.sh` and `bash scripts/test-gates.sh`
  green on the landed state within the 600 s cap (last session state:
  7 gates PASS + 21 negative cases; suite margin was tight at ~569 s
  warm under load — needs headroom).
- [ ] Defect 7: compaction's own provider call is not journalled as
  usage (see `docs/reviews/kilo-free-model-extensive.md:407`).
  Recorded with repro, needs an interface-level fix.
- [ ] Defect 8: `plugin add` cannot yield an enable-acceptable plugin
  (deriver refuses abi, dedupes by version). Recorded with repro,
  needs interface changes beyond local repair.
- [ ] C1 blank line: post-compaction answer present in journal but
  stdout prints nothing (`docs/reviews/kilo-free-model-extensive.md:743`).
  Root cause still unknown; currently an open observation.
- [ ] Decide the persistent free-model default (kilo-auto vs
  glyph cluster) after the harness proves it; wire only then.
- [ ] Determine the free-tier 429 quota window length (no Retry-After;
  observed closed 24 min+, then reopened).
- [ ] Apply the kill-server guard follow-up to sibling capture scripts
  (only `scrollbar-capture.sh` got fail-closed + own-session teardown).
- [ ] Answer and close: is a pending approval durable, and how is the
  journal schema versioned? (raised during TUI-cut drafting, unresolved)
- [ ] Confirm nothing reads `EffectiveConfig` provider fields for the
  Kilo route (no `EffectiveConfig` symbol found in `crates/eve-cli/src`;
  close out or file the wiring gap).
- [ ] Reviewer finding item 1 of 2 is unrecoverable (redacted/truncated
  in transit; item 2 was the C1 rewrite, already done). Either re-run a
  fresh read-only reviewer over the landed state or drop it explicitly.

## P1 — valuable follow-ups (open)

- [ ] Triage top pi-gap capabilities (editor, search, keys) into queue
  items (`docs/reviews/pi-gap-tasklist.md` is updated to 56 commands
  but the triage queue itself is still open).
- [ ] Decide whether Eve wants a numeric auto-compaction threshold.
  Current state is a recorded finding, not a gate: `/compact` is
  operator-invoked and `bytes=` counts message text only
  (see `scripts/kilo-free-check.sh` C1).
- [ ] Re-check the `display_width` doc finding flagged during the audit
  pass (called out as needing a second look).
- [ ] Confirm stale-binary vs different-eve-on-PATH diagnosis the next
  time styling looks unchanged after a rebuild (process note).

## Done in worktree (verified present, unlanded)

TUI retirement + YOLO (goal `20261029085158-21gn3s`, archived):

- [x] TUI cut: `eve tui` removed, crate archived with `PROVENANCE.md`,
  `FrontendKind::Tui` v2 contract preserved, docs/gates retired.
- [x] YOLO by default with exact-name hard deny on both shells
  (`crates/eve-cli/src/session.rs`: `hard_deny_tools`,
  `read_hard_deny_tools`; `policy.deny_tools` additive-only).
- [x] Hard deny covers `!command` and `eve exec` shells too.
- [x] Durable phase facts: `eve/session-phase-v0` schema + producer
  (`crates/eve-loop/src/lib.rs`: `SESSION_PHASE_SCHEMA`,
  `append_session_phase`) wired to RUNNING/WAITING/DONE/FAILED
  journals (`session.rs`: `journal_session_phase`); EventKind set and
  frontend contract v2 stayed FROZEN; event reader read-only.
- [x] Ledger gate requires ≥1 recognisable cited path
  (`scripts/check-ledger-attribution.sh`); 12 legacy entries amended.
- [x] Refused turns journal billed usage; `Refused` carries usage;
  `QueueProvider::cancel` no longer latches RunEnd.
- [x] Command count recount 57 → 56 across docs.

Security / correctness fixes (all present in worktree):

- [x] `git/diff` textconv RCE blocked via `--no-textconv`
  (`crates/eve-git/src/lib.rs:746`).
- [x] Atomic replace masks privilege bits (setuid commentary + handling
  in `crates/eve-fs/src/lib.rs`).
- [x] `tool/` blind spot closed: `tool/shell` classified as execution,
  other `tool/<name>` by method
  (`crates/eve-plugin-api/src/approval.rs`).
- [x] Skill run-target intermediate-symlink containment
  (`crates/eve-skills/src/script.rs` runtime check).
- [x] Advisory Deny no longer silently folded to Allow
  (`crates/eve-hooks/src/lib.rs` advisory chain).
- [x] share-trust UTF-8 boundary panic fixed (byte-safe hex parse,
  `crates/eve-config/src/share_trust.rs`).
- [x] Unreadable enabled set keeps plugins fenced instead of unfencing
  all (`crates/eve-install/src/lib.rs`).
- [x] Restore-failure marker no longer bricks sessions.
- [x] `wrap_text` narrow-width infinite loop fixed
  (`crates/eve-frontend/src/view.rs:883`).
- [x] Reserved executor row consumption (two calls, one row).
- [x] EPIPE means child exited (stdin-ignoring children succeed,
  `crates/eve-skills/src/script.rs`).
- [x] Crash-orphaned calls split from real cancellations
  (`crates/eve-loop/src/lib.rs`, `session.rs` reconciler).
- [x] MCP description truncation against the byte cap
  (`MAX_MCP_LINE_BYTES`, `MAX_RESULT_BYTES`).
- [x] `eve exec --sandbox` root no longer swallowed as prompt text.
- [x] Wide-glyph card rows use `display_width`, not `chars().count()`;
  `ESC[1~` tilde leak fixed; suggestion menu width capped.
- [x] `fsync` (`sync_all`) in secret/config stores
  (`crates/eve-config/src/trust.rs`, `credentials.rs`, 0600 atomic).
- [x] FIFO hang fixed: picker + resolver refuse non-inlineable content
  with regression tests (`session.rs` FIFO guards).
- [x] `/resume` no-result-recorded + `resume --headless` live-journal
  rejection fixed (run's own tail events compared).
- [x] `tool_ok` decodes the outcome byte; harness self-test rejects
  Failed/Unknown (`scripts/kilo-free-check.sh`).
- [x] `ensure_loadout_binaries` stale-binary skip + mtime rebuild guard
  (`loadout.rs`, `local_plugins.rs`).
- [x] Git ahead/behind real parsing; `token_clean` redacts
  provider-echoed credentials; Anthropic usage deltas as increments.
- [x] Supervisor `Drop` reaps (group-kill-and-blocking-reap).
- [x] Home-dir writes bounded: `last-model-*` retention; PTY isolation
  at the `run_surface` choke point; tests out of real HOME.

CLI / UX (all present in worktree):

- [x] Static run report: `report.rs` + `/report` per run-report-v0.
- [x] F9 (border live state), F11 (fullscreen-only OSC133 zones),
  F12a/b (scrollbar marker, regular raw mode) landed with goldens —
  then retired with the TUI cut (artifacts under `archive/`).
- [x] GitHub-inspired dark semantic palette, teal primary accent
  (`dist/themes/default.toml`: `card_*` roles); only default theme
  declares card roles, others inherit.
- [x] `/mo` + finite-choice args open titled menus; footer follows the
  pick; `/fork` turn completion from the same journal as `/tree`.
- [x] Composer readline word motions and kills (`plain.rs`).
- [x] @-mention file picker (G7) mirroring resolver refusals
  (secrets, dirs, binaries, out-of-root) with regression tests.
- [x] Relative fs paths accepted; `eve-git` repo optional, defaults
  to cwd (`check_repo`).
- [x] `/styles reset` verb removed (was offered, unhandled); `/styles`
  switch writes for real.
- [x] Captures regenerated; scripts resolve tmux via PATH, fail closed,
  kill only their own session.
- [x] Kilo-free harness `scripts/kilo-free-check.sh`: 9-scenario matrix
  (S1 fs/read+write+edit, S2 trunk diffs, S3 exact tool/shell denial,
  S5, R1 exact turn accounting, R2 reopen comparison, C1 compaction,
  M1 full sweep), 429 fast-fail/SKIP + bounded quota wait, MISS
  retried ≤3 / FAIL never, fs outside-root hint predicate hardened
  (`crates/eve-fs/src/lib.rs:82`).
- [x] Plugin guide §4 matches the shipped conformance contract.

## Open questions (carried forward)

- Suite margin vs the 600 s cap stays tight under load — needs headroom
  or a longer-term timing budget.
- Soak/storage policy (zero iterations exits 1; verdict gates on
  independent on-disk byte scan) — confirm it matches current intent.
- Observation policy: report missing measurements instead of
  fabricated zeros — kept as convention.

## Decisions log (from the session)

- Bare `eve` is plain CLI; TUI fully cut (`eve tui` unknown command).
- YOLO default minus exact-name hard-deny set on both shells.
- Pretty full-auto UX lives in the promoted line loop; orchestrators
  consume durable phase facts via `eve events`.
- Phase facts are loop-owned custom journal records; EventKind set +
  frontend contract v2 FROZEN.
- Refused turns journal billed usage.
- Harness: fixed scenario matrix run twice; C1 asserts the journal
  (stdout blank is a recorded quirk); R1 chain contiguity + byte-prefix
  proof; plugins rebuilt on source mtime.
- Display-branch hint fix: clone reason, settle consumes.

## Coverage gaps in this audit

- 14 image blocks were placeholders in the extraction; all 10 user
  screenshots still exist under `~/Pictures/Screenshots/` and the 4
  `/tmp` derivatives are reproducible from recorded PIL crops.
- Long tool-result/thinking blocks were capped during extraction; exact
  omitted text lives only in `/tmp/session-audit-01a19a36/full.txt`
  (ephemeral) or the source HTML.
- Auditor-5 mid-range lines covered via regex scans, not sequential
  reads; auditor-7 lost some windows to output bounds; goal-event
  bodies truncate at 1500 chars in the export.
- Named unrecoverable item: reviewer finding 1 of 2 (see P0).

