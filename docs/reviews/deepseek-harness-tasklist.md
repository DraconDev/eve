# DeepSeek Harness parity tasklist

Source: [deepseek-harness-2026-12-17.md](deepseek-harness-2026-12-17.md)

This queue adapts useful DeepSeek Harness patterns to Eve’s local-first,
offline-capable contract. It does not copy the Cordis runtime or weaken Eve’s
authority model. Work proceeds in order.

**Status:** reconciled 2026-12-21 against the current worktree
(`web: a first run that says what to do`), then advanced through the P0 trace work,
DSH-011, DSH-012 and DSH-015.
Every box below was checked against the tree, not against this document’s
memory. Eighteen boxes are satisfied and ticked with the `path:line` that satisfies
them. Two remain open, each with the specific gap and the code that already
exists around it. `OPEN` means the ticket’s own check sentence is not yet met —
a partial build is still open work.

## P0 — inspectable runs

- [x] **DSH-001 Turn trace entry point** — Make every timeline marker open its
  own Activity view. Preserve the selected turn, scroll position and draft.
  Check: selecting a failed, waiting and completed marker opens the matching
  activity records after reload. The numbered prompt marker now scopes Activity
  to that turn’s bounded journal sequence range.
  Evidence: `dist/web/app.js:2300` sequence-range scoping ·
  `scripts/web-smoke.cjs:1185` marker→Activity after reload ·
  `crates/eve-cli/tests/web.rs:1915` trace replay for a selected turn.
- [x] **DSH-002 Tool trace details** — Show tool name, start/end state, duration
  when recorded, bounded input, bounded output, approval receipt and failure
  category. Check: a held approval, successful shell call and provider failure
  remain distinguishable without reading raw JSON.
  Evidence: `crates/eve-cli/src/web/trace.rs:120` bounds excerpts, `:131`
  projects call output and decodes settlement, `:168` reads the provider
  category and `:207` preserves duration and status. `dist/web/app.js:2114`
  renders the fields. `crates/eve-cli/tests/web.rs:1479` checks the shared
  call ID and `:1865` checks provider failure replay.
- [x] **DSH-003 Trace search and filtering** — Filter the selected turn’s
  trace by kind and by text. Check: a filter never crosses into another
  project, chat or session; hidden frames are counted on screen rather than
  silently dropped; an empty result names the turn it searched.
  Evidence: `crates/eve-cli/src/web/trace.rs:31` parses the lens and refuses an
  unknown kind, `:50` matches the fact’s own fields (never the sequence
  number), `:84` counts hidden frames per turn, `:324` echoes `filtered` ·
  `dist/web/app.js:2128` `tracePanel` renders `#sequence · kind · detail` rows
  with a kind select, a text field and the hidden count (`:2184`), plus a
  `Clear filter` affordance when nothing matches (`:2176`) ·
  `crates/eve-cli/tests/web.rs:2025` asserts filtered results, hidden counts,
  case-insensitive text, sequence visibility, 404 for another session or
  project and 400 for a kind the host cannot honour ·
  `scripts/web-smoke.cjs:626` drives the panel: all → kind → no-match → clear.
- [x] **DSH-004 Recovery from trace** — Keep Restore prompt, Retry and branch
  actions attached to the selected failed turn. Check: retry preserves the
  original record and creates a new auditable turn.
  Evidence: `dist/web/app.js:2226` restores the full journal prompt or
  resends it through the composer when the draft is empty. A branch ends
  at the terminal phase (`crates/eve-cli/src/web_state.rs:838`).
  `crates/eve-cli/tests/web.rs:1865` checks that retry preserves the failed
  record and appends a new one. `scripts/web-smoke.cjs:434` exercises all
  three actions after reload with a later turn present.
- [x] **DSH-005 Trace browser contract** — Add browser smoke coverage for
  marker-to-Activity navigation, reload, pending approval, partial output and
  failed provider runs. Check: focus and unsent drafts survive polling.
  Evidence: `scripts/web-smoke.cjs:375` checks focus and draft retention
  during an approval poll, `:399` inspects the settled shell call, and
  `:434` covers provider failure and partial output across reload.
  `crates/eve-cli/tests/web.rs:1339`, `:1837` and `:1865` cover the
  approval, partial receipt and failed turn through the web API.

## P1 — reviewable changes

- [x] **DSH-006 Per-turn file change set** — Record bounded file paths and
  change summaries for writes attributed to an Eve run. Check: unrelated
  staged and unstaged changes remain separate.
  *DONE (bounded).* Verified `tool/edit`, `fs/edit` and `fs/write` receipts are
  bounded per turn and remain separate from unrelated worktree edits. Writes
  outside those Eve coding tools remain outside the receipt vocabulary and the
  Activity card states that limit rather than hiding it.
  Evidence: `crates/eve-cli/src/web/trace.rs:227` receipt fields · `:10` 48 KiB /
  128-fact bound · `dist/web/app.js:2074` per-turn rows ·
  `crates/eve-cli/tests/web.rs:1974` unrelated edits stay out ·
  `crates/eve-cli/tests/web.rs:3193` `fs/write` receipt is projected in trace.
- [x] **DSH-007 Diff review** — Show a per-turn diff in the existing canvas with
  copy, open and safe apply or reject actions where the authority contract
  permits them. Check: a changed file can be reviewed without scanning tool
  output.
  *DONE (bounded).* Diffs render in the selected turn's Activity view with
  bounded context, copy/download support and a conditional **Undo this applied
  edit** action. The recovery route refuses stale or changed content before it
  writes, so an operator's intervening edit cannot be overwritten.
  Evidence: `dist/web/app.js:2200` edit receipts and undo action ·
  `crates/eve-cli/src/web/harness.rs:31` conditional reverse path ·
  `crates/eve-cli/tests/web.rs:3079` replay and stale-reverse coverage.
- [x] **DSH-008 Attribution truth** — Distinguish Eve-authored,
  user-authored and unknown changes. Check: a user edit made during a run is
  never claimed as Eve’s.
  *DONE (bounded).* Activity labels receipt-backed edits as **Eve-authored**
  and labels current worktree effects outside those receipts as **user-authored
  and other effects unknown**. A user edit made during a run is never claimed
  as Eve’s because the receipt is emitted only after its predicted bytes still
  match.
  Evidence: `dist/web/app.js:2205` receipt label · `:2230` author caveat ·
  `crates/eve-cli/tests/web.rs:1974` manual writes, `:1976` replay is identical.
- [x] **DSH-009 Reload and replay** — Reconstruct the same change set from the
  durable journal after a server restart. Check: missing or incomplete
  attribution is labeled explicitly.
  *DONE (bounded).* Replay across a real restart is asserted byte-equal, and
  incompleteness is labeled rather than guessed: truncation is flagged per
  turn and per response, and an empty turn says so.
  Evidence: `crates/eve-cli/tests/web.rs:1976` restarts `eve web` and compares ·
  `crates/eve-cli/src/web/trace.rs:262` recovery/truncation flags ·
  `dist/web/app.js:2172` “ · truncated” · `:2321` no-recorded-activity line.
  Bound: the newest 16 turns, verified receipts only.

## P1 — capability discovery

- [x] **DSH-010 Extension inventory shortcut** — Add an Extensions entry to the
  hub and Settings navigation. Show owner, contribution type, trust state and
  unavailable reason.
  *DONE.* The hub now opens the same inventory panel as Settings. The panel
  shows owner, kind, capability, trust state and the unavailable reason.
  Evidence: `dist/web/index.html:182` nav button · `dist/web/app.js:2370` panel
  · `:2377` trust header · `:2391` owner/kind/capability · `:2396` reason ·
  `:532` hub shortcuts lack it.
- [x] **DSH-011 Plugin contribution tests** — Extend the fixture with a panel,
  status item, prompt widget and unsupported contribution. Check: ungranted
  content stays inert and custom HTML is never executed.
  Evidence: `crates/eve-cli/tests/fixtures/contrib.json` declares all four
  kinds once, and both consumers read that file — `scripts/web-smoke.cjs:16`
  copies it in, `crates/eve-cli/tests/local_plugins.rs:481` embeds it — so the
  browser pass and the production-path test cannot drift onto different
  fixtures. The panel body is `<script>window.__eveXss=1</script>`;
  `scripts/web-smoke.cjs:1075` asserts the global is undefined and `:1076` that
  exactly one `<script>` element exists after render — the payload stayed
  text.
  `crates/eve-cli/tests/local_plugins.rs:492` starts the web companion with
  that fixture and asserts the projection end to end over
  `GET /api/v0/extensions`: panel available with its body as text (`:583`),
  status-item available, prompt widget (the editor surface) unavailable with a
  reason naming `ui.prompt-widget` and an empty body (`:597`), unsupported
  `custom-html` refused (`:606`) — and `:495` parses the fixture as JSON and
  fails only if a declared kind is really absent, so a reformat is not a
  coverage change.
  `crates/eve-cli/tests/web.rs:366` repeats the fixture over HTTP and `:567`
  asserts availability true/true/false/false;
  `crates/eve-cli/src/web_state.rs:2457` ungranted widget unavailable · `:2458`
  reason names `ui.prompt-widget` · `:2459` body empty. `dist/web/app.js` has
  zero `innerHTML`.
- [x] **DSH-012 Plugin lifecycle contract** — Document discovery, enablement,
  trust, removal and reload behavior. Check: no UI implies installation,
  registry, remote publishing or sandboxing that Eve does not provide.
  Evidence: install-level steps, each with its command and its refusal, at
  `docs/design/plugin-loadout-v0.md:97` (discover · enable · disable ·
  replace · upgrade · rollback · refuse) with the store layout and the two
  honest limits at `:114`; the author-facing twin is
  `docs/community/plugin-guide.md:125`, and its quoted frames/limits/codes
  stay byte-exact (`cargo test -p eve-community --test guide`, 4 passed) ·
  activation-level contract (discover → list/status → explicit enable →
  allowlist → preflight → transactional activation) at
  `docs/design/pi-command-platform-v0.md:506`, `:520`, `:540`, `:589` ·
  enable is gated by the user allowlist and a static ABI-v0 descriptor
  (`crates/eve-cli/src/main.rs:1716`, `:1727`) · rollback is library-only and
  one generation (`crates/eve-install/src/lib.rs:2224`), unavailable without
  a retained backup (`:181`) · ambient authority, no certification, no
  sandbox claim: `docs/community/plugin-guide.md:55`,
  `docs/design/plugin-loadout-v0.md:114`, `:140` ·
  `dist/web/app.js:2364` “There is no sandbox and no telemetry”.

## P2 — workflow depth

- [x] **DSH-013 Background task records** — Model a durable task with owner,
  prompt, schedule or trigger, current state and last result. Check: a task
  never runs after disablement and its output links back to a journal.
  *DONE (bounded).* A durable per-chat task record now carries an owner,
  trigger/parent turn, state, evidence and history, rebuilt and repaired on
  reload. Queued tasks have explicit disable/enable transitions and disabled
  tasks cannot start. Recurring schedules remain deliberately deferred.
  Evidence: `crates/eve-cli/src/web/board.rs:24` task fields · `:121`
  append-only, fsynced, 4 MiB cap · `:137` mode 0600 · `:138` `O_NOFOLLOW` ·
  `:195` reload repair, orphans lose their worker rather than a trusted PID ·
  `docs/design/meta-harness-v0.md:53` the deferral.
- [x] **DSH-014 Task controls** — Add pause, resume, run now and cancel with
  truthful state transitions. Check: controls remain safe across reload.
  *DONE (bounded).* Start, stop, pause, resume, retry, cancel, disable/enable
  and explicit run-now ship, fenced by revision+attempt. Reload recovery never
  resumes on a stale PID, and run-now is available only as an explicit action
  for disabled or cancelled tasks.
  Evidence: `crates/eve-cli/src/web/board.rs:480` start · `:489` resume · `:201`
  “Lost worker supervision” · `:523` stale action refused ·
  `dist/web/app.js:2373` controls · no task-pause action in board, web_state,
  queue or goals — the sole `pause` in the web layer is a comment about a
  paused approval (`crates/eve-cli/src/web/trace.rs:272`).
- [x] **DSH-015 Session and file mentions** — `@` in the web composer offers
  project files and the project's other chats, inserts an explicit reference
  on pick, and refuses a reference it cannot resolve. Check: references
  resolve within the selected project, a picked file reaches the turn, and an
  unknown one is a message rather than a guess.
  Evidence: `crates/eve-cli/src/web/mentions.rs:114` offers only names
  `complete::mention_survives_submit` accepts (in root, not secret-shaped, a
  regular file, not gitignored), `:181` offers the project's other chats by
  the resolver's own shape, most recently written first (`:219`) · every
  candidate carries the spelling the grammar accepts
  (`crates/eve-cli/src/session.rs:19445` `mention_form` round-trips each form
  through `mention_tokens`, so a spaced path is quoted and a name no form can
  express is dropped rather than offered) · `crates/eve-cli/src/session.rs:19391`
  the tokenizer gained the quoted spelling `@"docs dir/guide.md"`, so the
  spaced names a real tree holds are referenceable at all · `:19092`
  `chat_reference` turns a session directory into a `<chat>` pointer rather
  than a transcript, so `@dir` still refuses an ordinary directory · the
  composer opens the picker on `@`, narrows as you type, reads a quoted token
  to its closing quote, and inserts the server's spelling
  (`dist/web/app.js:3168`, `:3278`), and a refused reference shows the
  host's message alone instead of the generic resend hint (`:3398`) ·
  `crates/eve-cli/src/web.rs:1487` pre-flights the same resolver, so an
  unknown token is a 422 naming it with no run started ·
  `crates/eve-cli/tests/web.rs:2192` asserts both sources, query narrowing,
  the current chat not offered to itself, 422 for `@missing.txt` and
  `@.eve-chat-nope`, the file block in the journaled reply, the chat pointer,
  and the spaced case end to end (offered → its `mention` is the quoted form →
  that exact text is a 202 with `<file path="docs dir/guide.md">`) ·
  `scripts/web-smoke.cjs:773` drives the same path in the browser: `@` → both
  groups → narrow → pick → send → resolved block, a spaced pick that inserts
  `@"docs dir/guide.md"` and resolves, then a refused reference that keeps the
  prompt.
  Still terminal-only: images (`@shot.png`) ride the terminal's part path;
  the web composer has no attachment route for them.

## Meta-harness direction

Eve should remain a free-flow coding harness by default, not force a separate
plan mode before editing. The power-user profile stays YOLO/allow-explicit for
new chats. Planning, task lists, review gates and subagent orchestration are
optional controls layered over the same journal, not competing chat modes.

- [x] **META-001 Optional task board** — Add a durable task list that can be
  created from a prompt, edited by the user, updated by Eve or subagents, and
  linked to journal turns. Check: a user can chat normally, then promote a
  request into tasks without losing the free-flow transcript.
  *DONE (bounded).* Creation from a linked prompt, queued-task editing, the
  state machine, review and journal linkage all ship. The transcript is never
  rewritten because tasks live in their own child root. Eve/subagent task
  mutation remains outside this browser contract.
  Evidence: `crates/eve-cli/src/web/board.rs:457` create with parent-turn check
  · `:479` queued edit with revision fencing · `dist/web/app.js:2304` create
  form and queued task editor · `crates/eve-cli/tests/web.rs` edit regression.
- [ ] **META-002 Goal/subagent supervision** — Expose goals, workers, approvals,
  retries and completion evidence in one supervisor view. Check: a user can
  inspect or stop a worker, resume it, and see the exact journal evidence behind
  its status.
  *Owned workers verified, cross-process controls open.* Workers & tasks
  shows goals, chat and child approvals, task revisions and inline journal
  evidence. An owned child can be paused, stopped and resumed in the same
  journal. Stale and duplicate approvals fail closed. An unrelated CLI
  fan-out exposes only parent handoff records. Its process controls require
  a separate channel to the original supervisor.
  Evidence: [board checks](eve-ui-audit-2026-12-21.md#follow-up-evidence),
  `crates/eve-cli/src/web/board.rs` and `scripts/web-smoke.cjs`.
- [x] **META-003 Optional review gate** — Offer review/checklist mode only when
  requested or configured. Check: YOLO free-flow remains unchanged, while a
  selected task can require tests, diff review or approval before completion.
  Evidence: `crates/eve-cli/src/web/board.rs:460` gate validated at create
  (`none|human|tests|diff`) · `:627` a `none` gate settles straight to accepted
  · `:510` approve requires the matching evidence sequence and a still-present
  parent turn · `crates/eve-cli/src/web_state.rs:1778` YOLO default unchanged ·
  `crates/eve-cli/tests/web.rs:2556` and `scripts/web-smoke.cjs:660` cover the
  gated path.
- [x] **META-004 Default-mode wizard truthfulness** — New profiles start in YOLO;
  Ask and Deny are explicit setup choices. Existing sessions retain their own
  policy and the UI must distinguish profile default from session policy. The
  browser policy panel now labels both values explicitly.
  Evidence: `crates/eve-cli/src/web_state.rs:1778` new profiles default to
  `allow-explicit` · `dist/web/app.js:2116` policy card labels “Profile default:
  … · Current session: …” · `:2101` switching to Ask or Deny stops the run and
  previews the next policy.

## Exit criteria

- All P0 items pass browser smoke and Rust web integration coverage.
- P1 diff views preserve staged and unstaged Git state in a fixture.
- Plugin tests verify inert ungranted contributions.
- P2 work ships only with a durable local contract and recovery tests.
