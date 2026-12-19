# DeepSeek Harness parity tasklist

Source: [deepseek-harness-2026-12-17.md](deepseek-harness-2026-12-17.md)

This queue adapts useful DeepSeek Harness patterns to Eve’s local-first,
offline-capable contract. It does not copy the Cordis runtime or weaken Eve’s
authority model. Work proceeds in order.

## P0 — inspectable runs

- [x] **DSH-001 Turn trace entry point** — Make every timeline marker open its
  own Activity view. Preserve the selected turn, scroll position and draft.
  Check: selecting a failed, waiting and completed marker opens the matching
  activity records after reload. The numbered prompt marker now scopes Activity
  to that turn’s bounded journal sequence range.
- [ ] **DSH-002 Tool trace details** — Show tool name, start/end state, duration
  when recorded, bounded input, bounded output, approval receipt and failure
  category. Check: a held approval, successful shell call and provider failure
  remain distinguishable without reading raw JSON.
- [ ] **DSH-003 Trace search and filtering** — Add filters for turn, tool,
  status and text across the selected journal. Check: a search never crosses
  into another project or session and empty results explain the scope.
- [ ] **DSH-004 Recovery from trace** — Keep Restore prompt, Retry and branch
  actions attached to the selected failed turn. Check: retry preserves the
  original record and creates a new auditable turn.
- [ ] **DSH-005 Trace browser contract** — Add browser smoke coverage for
  marker-to-Activity navigation, reload, pending approval, partial output and
  failed provider runs. Check: focus and unsent drafts survive polling.

## P1 — reviewable changes

- [ ] **DSH-006 Per-turn file change set** — Record bounded file paths and
  change summaries for writes attributed to an Eve run. Check: unrelated
  staged and unstaged changes remain separate.
- [ ] **DSH-007 Diff review** — Show a per-turn diff in the existing canvas with
  copy, open and safe apply or reject actions where the authority contract
  permits them. Check: a changed file can be reviewed without scanning tool
  output.
- [ ] **DSH-008 Attribution truth** — Distinguish Eve-authored, user-authored
  and unknown changes. Check: a user edit made during a run is never claimed
  as Eve’s.
- [ ] **DSH-009 Reload and replay** — Reconstruct the same change set from the
  durable journal after a server restart. Check: missing or incomplete
  attribution is labeled explicitly.

## P1 — capability discovery

- [ ] **DSH-010 Extension inventory shortcut** — Add an Extensions entry to the
  hub and Settings navigation. Show owner, contribution type, trust state and
  unavailable reason.
- [ ] **DSH-011 Plugin contribution tests** — Extend the fixture with a panel,
  status item, prompt widget and unsupported contribution. Check: ungranted
  content stays inert and custom HTML is never executed.
- [ ] **DSH-012 Plugin lifecycle contract** — Document discovery, enablement,
  trust, removal and reload behavior. Check: no UI implies installation,
  registry, remote publishing or sandboxing that Eve does not provide.

## P2 — workflow depth

- [ ] **DSH-013 Background task records** — Model a durable task with owner,
  prompt, schedule or trigger, current state and last result. Check: a task
  never runs after disablement and its output links back to a journal.
- [ ] **DSH-014 Task controls** — Add pause, resume, run now and cancel with
  truthful state transitions. Check: controls remain safe across reload.
- [ ] **DSH-015 Session and file mentions** — Support explicit `@` references
  to sessions and bounded project files in the composer. Check: references
  resolve within the selected project and appear in the journal receipt.

## Meta-harness direction

Eve should remain a free-flow coding harness by default, not force a separate
plan mode before editing. The power-user profile stays YOLO/allow-explicit for
new chats. Planning, task lists, review gates and subagent orchestration are
optional controls layered over the same journal, not competing chat modes.

- [ ] **META-001 Optional task board** — Add a durable task list that can be
  created from a prompt, edited by the user, updated by Eve or subagents, and
  linked to journal turns. Check: a user can chat normally, then promote a
  request into tasks without losing the free-flow transcript.
- [ ] **META-002 Goal/subagent supervision** — Expose goals, workers, approvals,
  retries and completion evidence in one supervisor view. Check: a user can
  inspect or stop a worker, resume it, and see the exact journal evidence behind
  its status.
- [ ] **META-003 Optional review gate** — Offer review/checklist mode only when
  requested or configured. Check: YOLO free-flow remains unchanged, while a
  selected task can require tests, diff review or approval before completion.
- [x] **META-004 Default-mode wizard truthfulness** — New profiles start in YOLO;
  Ask and Deny are explicit setup choices. Existing sessions retain their own
  policy and the UI must distinguish profile default from session policy. The
  browser policy panel now labels both values explicitly.

## Exit criteria

- All P0 items pass browser smoke and Rust web integration coverage.
- P1 diff views preserve staged and unstaged Git state in a fixture.
- Plugin tests verify inert ungranted contributions.
- P2 work ships only with a durable local contract and recovery tests.
