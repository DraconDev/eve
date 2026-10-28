# Eve roadmap: from alpha to Codex/Pi parity and beyond

Standing rule: **take aggressively from the best, reimplement cleanly.**
Ideas, protocols, and UX patterns are fair game; verbatim code is not —
check licenses before porting, and keep every take behind Eve's own
contracts and gates. When Codex, Pi, or anyone else ships something
better, the response is a roadmap row and a conformance test, not envy.

Status: alpha verified on `x86_64-unknown-linux-gnu` (see
`docs/release/alpha-readiness.md`). EVE-01–EVE-52 done: durable
journal core, subprocess plugin protocol + conformance, fixture
frontend parity, starter templates, community guide, observability,
bounded soak harness, local packaging + smoke, provider auth +
model catalog.

## Coding-harness vertical slice (shipped seam)

The first Pi-like coding slice is documented in
`docs/design/pi-coding-harness-v0.md`. The named `coding` loadout is a
compatibility profile over the existing ABI-v0 `dist/loadout/default.json`
bundle; it is strictly preflighted and transactionally activated, then
its active catalog feeds the provider schema adapter and the existing
`AgentLoop` approval/executor/journal/replay/usage path. One typed command
registry now serves both `eve` argv and interactive slash commands.
The command palette, deterministic projection states, and local-only
plugin activation bridge are specified in
`docs/design/pi-command-platform-v0.md` and covered by the
`eve-cli` seams rather than a parallel runtime. The fullscreen terminal surface
is back by an explicit product decision per
`docs/design/tui-revival-v0.md`: `eve tui` opens it, with a completion
list under the caret whose candidates are ranked by
fit and say what they are. The plain line loop keeps the bytes it has
always owned (a pipe, a redirect, a script, `eve chat` by name, and a
bare `eve` on a terminal), and
the pre-retirement driver stays reference source under `archive/tui/`.
`eve exec` remains reachable by name. The local
web workbench's `eve web` surface was retired on 2026-Q? per
`docs/design/web-retirement.md`.

The current slice deliberately ends at a durable provider response plus
complete, approved tool plans; provider follow-up turns, LSP/DAP, remote
execution, hosted distribution, and multi-user fleet operation remain
future work. Subprocess tools run with ambient user authority and are not
sandboxed. The next phases are:

1. **Model follow-up contract:** return structured tool results to the
   provider and resume the same durable loop without changing ABI v0.
2. **Provider strategy:** retain one OpenAI-compatible contract while
   adding cached model switching, explicit timeout/budget policy, and
   recorded per-model evals.
3. **Resource trust and discovery:** extend the explicit project-trust
   seam to repo-local skills/templates/plugins, then add scoped recursive
   `AGENTS.md` discovery.
4. **UX depth:** the fullscreen surface is back
   (`docs/design/tui-revival-v0.md`) and now says what the run is
   doing: a live line above the composer carries the phase and what it
   acts on, a tool row names what the call acted on and why it failed,
   and the approval question reads in words instead of JSON
   (`docs/reviews/tui-visibility-review.md`). The live line carries a
   clock now: the provider's read yields on a short poll interval
   instead of blocking out the idle deadline, and the supervisor's
   response wait yields the same way, so a silent provider or a slow
   call costs the surface a repaint and not a frozen frame, and the
   border's marker moves while the model thinks or a child works
   (`docs/design/provider-v0.md`, "the read yields";
   `docs/design/subprocess-supervision-v0.md`, "the wait yields"). A
   call that asks for it can now be stopped: the wait asks the caller
   on every poll, so Escape reaches the call the operator is looking
   at instead of landing on whatever is pending after it. The calls
   themselves are in the conversation now: a call joins the transcript
   as a row carrying the tool's name and its arguments, one row per
   call, and the strip keeps the settled summary
   (`docs/design/tui-revival-v0.md`, "the call in the conversation").
   The row carries what came back, too: the result is collapsed behind
   a marker that says how many lines are hidden and which key shows
   them, and `Ctrl+T` expands every result at once. The result is the
   call's rather than the assistant's, and the line surface's reply
   falls back to it, so the pipe's bytes do not move.
   The operator's own message is a block too: it is painted on a field
   that reaches the right margin, so a long message is a region rather
   than a wall of tagged text, and the two speakers are told apart by
   shape rather than by colour — at a monochrome terminal as well, where
   the shipped theme's reversal carries what a background cannot
   (`docs/design/tui-revival-v0.md`, "the operator's message").
   And the border says how long the phase has been running: the
   elapsed time is the frame's own reading of it, pushed in by the
   driver that owns the clock, so the number on the screen and the
   number the frame holds cannot disagree. It moves once a second, so a
   row that is working says so without flickering
   (`docs/design/tui-revival-v0.md`, "the run's live state").
   The surface ships a fifth theme now: a GitHub-inspired dark
   high-contrast one, with the palette's own accents for the roles
   that mean something — the operator's own words wear the accent
   blue, a call in flight wears it too, one that finished wears the
   success green, one that failed the danger red, and the frame's
   furniture stays GitHub's muted grey. Nothing in it is painted a mid
   grey: the one field that repeats, the operator's own message, sits
   on GitHub's inset canvas — a step below the page — where a grey
   slab would have put the frame's dullest colour on the row the
   operator reads most. The default now uses this dark semantic palette
   too; `/styles github-dark` remains an explicit named switch, and
   every role it names is the one the operator sees.
   And the transcript stopped quoting the provider's envelope: the
   echo fallback answers with the operator's own request, not with
   the `<project-docs>` markup and the project's `AGENTS.md` that
   Eve puts in the request — those are the model's context, not the
   operator's words, and a resumed session replays them clean too
   (`docs/design/project-docs-v0.md`).
   And the strip has grown a second line: it says where the session is
   and what it has spent — the folder, the branch, the session's name,
   the tokens so far, the cost and the context's fill against the
   model's window — while the identity line stays the strip's bottom
   row, so the model stays rightmost where it was. An unknown fact
   leaves no label behind, and a narrow strip drops whole fields: the
   spend goes before the place does
   (`docs/design/tui-revival-v0.md`, "the strip's two lines").
   The next work
   is the reference implementation's remaining conveniences over the same
   terminal-neutral model — a word-wise editor, the `ctrl+g` external
   editor, per-command argument descriptions, and a history that
   survives the surface. The line loop, help, and headless contracts
   stay stable. The web contract is retired with the workbench
   (`docs/design/web-retirement.md`).
5. **Orchestration:** bounded background tasks, fresh-context review,
   and session-owned goal/checkpoint workflows over the existing journal.

## Where Eve stands vs the field (honest, Sept 2026)

- **Codex (Rust) — the pace car.** Ahead on everything a daily
driver touches: multi-provider auth, model switching, streaming
render, slash commands, approvals UX, `exec` mode for CI, and
project docs. Eve's answers: EVE-53–EVE-62 close the chat gap one
contract at a time — EVE-53's streaming target is the
headless/terminal projections (the "web" half of the original
"web/headless" phrasing is retired with the workbench in
`docs/design/web-retirement.md`); Eve's edge to build is the durable
journal underneath (every turn replayable, every byte budgeted) —
Codex can't reconstruct what it didn't record.
- **Pi (this harness) — the orchestration bar.** Subagents,
skills, hooks, checkpoints, long-run supervision. Eve's
plugin protocol + conformance rig is arguably *stricter* than
Pi's extension story; what's missing is the agent layer on top
(EVE-63–EVE-70). Take the patterns (bounded handoffs,
frontmatter skill manifests, fresh-context review),
reimplement the loaders.
- **DeepSeek / Grok harnesses — model shops.** They compete on
weights and price behind thin clients. Lesson, not threat:
providers are interchangeable commodities, so Eve must make
swapping one a config change, not a migration (EVE-54 matrix
+ EVE-76 evals pin behavior per model).
- **Eve's unfair advantages to press:** the journal (replay,
audit, resume for free), the conformance culture (fixture
frontends, negative gates), offline-first std-only builds.
Nobody else can `replay` a Tuesday. Double down there while
closing the chat gap.

## The capability comparison — where the gap is

[`docs/research/cli-capability-comparison.md`](../research/cli-capability-comparison.md)
compares Eve against pi, Claude Code, Codex CLI, Aider, OpenCode and
Goose, from each project's own documentation, and the summary is
short: **Eve's completion list is ahead of the field's, and Eve's
composer is behind it.**

- Ahead: the journal under everything (replay, resume, export, audit
  and the cost ledger read one record), one command registry for both
  surfaces, a frozen plugin ABI with a conformance runner, an
  offline-first build with no distribution, and honesty about what
  the harness is not.
- Behind, in order of how often an operator meets it: the composer is
  a line editor (no word-wise motion, no kill-ring, no undo, no
  external editor — pi and Claude Code have all of them); the key set
  is fixed (pi, Codex and Claude Code all let it be rebound); the
  masked key prompt is on the line surface rather than the default
  one; and there are no images, transcript search or queued
  follow-ups, nor a picker for the `@` mentions the session already
  expands on submit.
- Deliberately not: hosted surfaces (web, desktop, IDE, cloud) and a
  long provider list. The offline-first thesis is the point.

The next moves, in the order the comparison ranks them: a real text
editor in the composer; rebindable keys read from an agent-directory
`keybindings.json`; a masked key prompt on the fullscreen surface; a
shell completion script; and session forking, which for Eve is a
journal boundary rather than a file copy.

### The gap to Pi, measured against the version that runs

The ranking above is the September reading, and it is a comparison
against a **field**. Since then the gap to Pi itself has been measured
against the Pi the operator actually runs — **1.4.0**
(`pi --version`) — in
[`docs/reviews/pi-gap-tasklist.md`](../reviews/pi-gap-tasklist.md).
It carries seventeen ranked gaps and **one queue item each**
(`queueOrder` 17–33, behind the TUI audit's nine). Three findings
change the picture:

- **The gap to Pi is wider than the September record says.** Pi 1.4.0
  registers **90** rebindable key actions (47 `tui.*`, 43 `app.*`),
  not the 72 an earlier reading counted; and it ships transcript
  search (`ctrl+shift+f`), which the record never saw.
- **MCP is parity, not an advantage.** Pi 1.4.0 bundles MCP as a
  built-in extension, so Eve's `eve-mcp` matches it rather than
  beating it. The old "Pi has no MCP" reading is retracted.
- **A gap the field comparison missed: compaction.** Both compact, so
  the row looked like parity — but Eve's compaction policy makes no
  model call and elides the covered history's payload, so the model is
  left knowing only how many bytes it can no longer read, while Pi's
  summary names the goal, the decisions and the next steps. It is the
  one gap here that can lose a session's meaning rather than its
  convenience.

### The adjustment: scale first

The ranking above answers "where is Eve behind Pi in a coding session".
That is not the operator's workload. The real one is **a hundred
autonomous agents on one machine**, and the machine struggles at
thirty to fifty — the goal engine is already solved (that is Eve), and
the bottleneck is the **gigabytes per active agent**, not the
interface.

Both conversations the operator pointed at agree on the shape of the
fix, and the tasklist has been re-ranked to match:

1. **The event stream** — the substrate. A hundred headless workers
   with no way to say what they are doing is a hundred processes to
   poll. Shipped for the queue: `eve queue run --events <path>` writes
   one JSON object per record, one line each, as the run journals it.
   Shipped for a session: `eve events --dir <session-root> --session
   <id> [--after <sequence>]` writes the session's own durable record
   in the same grammar, with `--after` as the resync point. Both are
   views of a journal, never a second truth
   (`docs/design/headless-queue-run-v0.md`,
   `docs/design/session-event-stream-v0.md`).
   The **live half** ships too: `eve events --follow` keeps the stream
   open and prints what the session journals as it runs. It tails the
   journal — the only channel across the process boundary, and the
   truthful one — waits rather than failing on a torn head, and asks
   the journal's *shape* before every read, so an idle session costs a
   listing and a stat per segment rather than a replay of its whole
   history. That is what makes watching a hundred sessions affordable.
2. **Per-worker memory** — the diagnostic that says which runtime is
   actually costing the gigabytes. Shipped: a settled queue item
   carries the resident bytes of the tree that ran it, measured through
   `eve-observe`, and the number is absent — never zero — when that
   tree could not be measured.
3. **One fleet viewport** — a row per worker with its state, and a key
   that promotes a worker that needs a human into an interactive
   session without leaving the table. Shipped: `eve fleet status
   --table` renders one aligned row per worker with its state
   (`queued`, `running`, `verifying`, `waiting-for-human`, `done`,
   `failed`), and `eve fleet promote` opens the session that worker
   actually ran — its own root, its own journal. The table is **live**:
   every session is a row from the first moment, and `eve fleet run`
   writes the rows file as the fleet moves, so a supervisor in another
   shell watches the fleet it has now and not only the workers that
   have finished. The viewport can be watched too:
   `eve fleet status --table --follow` repaints the table in place as
   the fleet moves — and appends each changed table on a pipe, where an
   escape would break a contract — and it ends on the fleet's own
   `done` marker rather than waiting to be interrupted.
4. **A bounded fleet** — the pool width is the lever that turns "how
   many agents can I run" from a question about the machine's memory
   into a question about the operator's patience. Shipped:
   `--concurrency` is how many workers may run at once; the briefs
   queue and a worker takes the next one when it finishes, so the
   fleet's resident cost is the pool's and not the session count's.
   What remains is the fleet *using* it: `eve worktree add|list|merge|remove`
   gives each agent its own working tree beside the repository, on its own
   `eve/<name>` branch, and merges the work back — safely, or not at all. The
   pool's workers are scripted fixtures that never touch a repository, so they
   have nothing to isolate yet.
5. **A separated draft** — what the operator types while a run works
   is visible while they type it, and `Enter` hands it to a bounded
   queue that belongs to the running turn. A message past the bound is
   refused and handed back; a cancelled turn hands the queued messages
   back to the composer. When the turn can carry the message — a
   follow-up chain is alive — the message rides that turn's next model
   request and the model sees it mid-turn: **steering**. A turn that
   ends without carrying it runs the message as the next turn, which
   is the follow-up. `Alt+Up` **recalls** the queued messages into the
   composer so they can be edited and sent again, without stopping the
   run.
   (`docs/design/pi-terminal-parity.md`, T14.)
6. **A supervisor that can speak** — the write side of the tower. The
   session's own queue lives in the session's memory, so a supervisor in
   another shell could watch a run but never say anything to it. Shipped:
   `eve steer --dir <session-root> --session <id> <message>` writes into an
   addressed, append-only **inbox** in the session root
   (`<root>/steer.inbox`), and the running session reads it while the turn
   runs: a message that arrives mid-turn rides the follow-up chain's next
   model request, so the model sees it while the turn is still working. The
   journal is the **receipt** — the delivery is recorded with the message's
   token, so a session that restarts does not deliver the same message
   twice, and a message it never delivered is still owed. A steered message
   is a prompt, never a command. (`docs/design/steer-inbox-v0.md`.)
7. **One working tree per agent** — a hundred agents on one repository do not
   merely overwrite each other's files; they contend for the same index, the
   same `.git/index.lock` and the same branch, and the contention shows up as
   an agent's commit failing for a reason that has nothing to do with the
   agent's work. Shipped: `eve worktree add|list|merge|remove` gives each
   agent its own working tree **beside** the repository (a directory inside it
   is untracked noise in its own status), on its own `eve/<name>` branch, and
   merges the work back — refused before it starts over uncommitted changes,
   aborted and named when it conflicts, so the repository is left as it was
   found. `eve fanout --worktrees` gives each of a fan-out's workers its own
   tree, named after the worker's own identity. (`docs/design/worktree-v0.md.`)
8. **A branch in the session itself** — a hundred agents do not only
   contend for one repository; they also need to *try a different approach*
   to the same task without destroying the first one. A snapshot is not that:
   a snapshot restores, a branch continues from. Shipped: a turn marker now
   carries a **parent pointer** — the journal sequence of the turn it
   descends from — so the turns of a session are a tree read out of the
   journal, with no second file to keep in step. `/tree` shows the turns,
   which one the session continues on and which are on a branch it left;
   `/fork <turn>` moves the session's tip and **rewrites nothing**, so the
   abandoned path keeps its own turns and the original path stays
   reachable. The branch that is left is summarised — what was asked on it
   and what came back — and the summary rides the next turn, so the model
   knows what the session walked away from. The summary is a ledger of the
   journal's own facts; Pi writes it with the model, and that is the next
   piece. (`docs/design/session-branch-v0.md`.)
9. **A supervisor that can drive** — watching an agent and speaking to it
   are not the same as driving it. Shipped: `eve cmd --dir <session-root>
   --session <id> <command>` sends the session's **own command language**
   into a session that is already running — `/tree`, `/fork 2`,
   `/checkpoint manual` — dispatched through the same handler a typed line
   goes through. The steer channel carries *prompts* and this one carries
   *commands*, and they are separate files under separate schemas on
   purpose: a prompt is data the model reads, a command is control the
   session executes, and one must not be able to smuggle the other. A
   command that needs a human — the registry's approval seam — or that
   cannot be taken back — the registry's destructive marker — is refused by
   name, because there is nobody at the other end of the inbox to answer
   the question or undo it. The journal is the receipt, so a command runs
   at most once across restarts. (`docs/design/command-inbox-v0.md`.)
10. **A model that remembers** — a worker that forgets its own decision is a
    worker that repeats it, and a request that carried one message could not
    remember anything. Shipped: a turn's request now carries the exchanges
    that came before it, as real provider messages — the operator's lines and
    the model's own answers, oldest first — bounded so the request still fits
    the model's window: this turn's question and the tool schemas take their
    share first, and what is left is what the earlier turns may have,
    admitted newest-exchange-first and whole, because half an exchange is a
    conversation that starts in the middle. The conversation is the
    **journal's**, so a resumed session gives the model its history too. And
    the **summary is the model's own account**: written against a fixed
    template, carried forward from the one before, and given to the model
    *instead of* the turns it covers — so what the model loses when the
    conversation no longer fits is what it can still read. The **budget**
    landed with it: the separate compaction budget is gone, and the session
    summarises when the conversation it measured does not fit the model's
    window. The bound names the range it could not hold, that range is what
    the summary covers, and the account is written *before* the turn — so
    there is no turn in which the model is given a gap and nothing in its
    place. A tool's output is not part of the conversation the model reads,
    so a tool-heavy worker no longer pays a summary call per turn.
    (`docs/design/model-context-v0.md`.)

The full re-ranking, with the conversations' own numbers, is in
[`docs/reviews/pi-gap-tasklist.md`](../reviews/pi-gap-tasklist.md)
under "The adjustment: scale first, not ergonomics".

## Phase 1 — Providers are real (EVE-53–EVE-55, EVE-52 done)

- **EVE-52 (done): provider auth + model catalog.** Key storage
  with tight permissions, `eve login/logout/models`, per-provider
  model list on the OpenAI HTTP/SSE bones. Keys never in logs.
- **EVE-53: real chat completions.** Streaming POST, SSE parsing
  into the headless projections (the "web side" of the original
  phrasing is retired with the workbench in
  `docs/design/web-retirement.md`; headless stays), retries with
  backoff, timeouts, per-model context budgets. Manual-key first,
  catalog-driven right after.
- **EVE-54: provider matrix.** OpenAI-compatible base + Anthropic,
  DeepSeek, xAI (Grok), Gemini mappings. Take: Codex's provider
  table approach — one auth shape, per-provider request shaping.
  **Shipped, past the table:** a provider that wants its own request
  shape is now a **plugin**, not a release — the session's turn path
  asks a `TurnSource` for a stream, so an endpoint pushes and a
  contributed provider is pulled
  (`docs/design/provider-subprocess-v0.md`). What is left is the
  catalog's own breadth: the endpoint table still lists fewer
  providers than the shop has.
- **EVE-55: cost/latency ledger.** Per-call usage records in the
  session journal; `eve usage` summary. Needed before agents can
  spend money unattended.

## Phase 2 — Chat parity with Codex (EVE-56–EVE-62)

- Slash commands (`/model`, `/compact`, `/resume`, `/diff`,
  `/undo`), `@`-file mentions, `!` shell escapes.
- Streaming markdown cells, diff view for edits, approval prompts
  wired to the existing Allow/Ask/Deny policy (the policy exists —
  take Codex's *presentation*, keep Eve's *semantics*).
- Model switcher fed by the EVE-52 catalog, project docs
  (`AGENTS.md`-style context files), checkpoint/restore of session
  state, non-interactive `exec` mode for CI (take: `codex exec`).
- Optional future containment work may explore Linux namespaces or
  containers; no shipped subprocess tool is sandboxed.

## Phase 3 — Orchestration depth vs Pi (EVE-63–EVE-70)

- Subagents with bounded handoffs and fresh-context review, and the
  session-driven fan-out on top of them (see
  `docs/design/subagent-fanout-v0.md`): `eve-fanout` starts one
  supervised worker process per brief through the existing supervision
  layer, journals one spawn fact and exactly one terminal per worker in
  the session's own handoff journal, and the CLI/terminal surface
  carries each outcome (the retired workbench's
  `GET /api/v1/workers` route is documented in
  `docs/design/web-retirement.md`). A killed worker settles as
  `failed`; it is never left open. Depth stamping and per-worker brief
  templating have shipped; parent-ledger budget carving remains open
  (deliberately deferred: a child's spend is not carved from a parent
  quota).
- Headless queue runs over ordered work (see
  `docs/design/headless-queue-run-v0.md`): `eve queue run` drives a
  queue file through the existing headless turn — one turn per item in
  the session's own transcript — journals one start and exactly one
  terminal per attempt in the session's queue journal, and a resumed
  run continues at the first unsettled item instead of restarting. An
  interrupted attempt is settled `unknown` before its retry; a changed
  queue file is refused rather than resumed.
- Skills system (EVE-64 implemented in `eve-skills`: directory-scoped
  capabilities, bounded frontmatter manifests, local atomic install,
  and approval-catalog projection).
- EVE-65 implemented in `eve-hooks` and `eve-tasks`: session lifecycle
  hooks and a bounded, session-owned background task manager (see
  `docs/design/hooks-tasks-v0.md`). The shipped CLI does not dispatch
  them yet — a tool call is answered by the operator, not by a hook —
  and the MCP client now ships (`eve-mcp`, `eve mcp probe`).
- Session persistence + resume across restarts (EVE-67 transcript
  rebuild on reopen), session-owned goal ledger with journal import
  (R3 in `eve-goals`: open/report/complete/block over
  `eve/goal-ledger-v0`, `/goal` in the CLI — what Pi's GLLA does for
  long runs, on the journal substrate), and durable named checkpoints
  (`<root>/checkpoints/`, so `/restore` survives restarts).

## Phase 4 — Ecosystem (EVE-71–EVE-76)

- Plugin SDK polish per language, WASM tools stable, signed
  catalog sharing between operators (still no central registry).
- Headless fleet mode: many sessions, one observer.
- Evals: recorded-fixture regression per provider/model so a
  model swap can't silently regress behavior (EVE-70 loop replay
  plus the R4 committed `*.eval` corpus, corpus gate, and
  `eve eval run` operator surface).

## Phase 5 — Beta exit (EVE-77–EVE-80)

- Cross-platform runners (aarch64 Linux, macOS, Windows) with the
  same smoke contract; the 8-hour soak for real; docs site;
  `cargo install --path crates/eve-cli` from a local checkout as
  the headline channel (no crates.io publication — see
  `docs/design/beta-exit-v0.md`).

## Phase 6 — Plugin program follow-ups (EVE-81+)

Decided in the plugin-loadout program (`docs/design/plugin-loadout-v0.md`,
Units 1–11 shipped): the v0 ABI is frozen with SDK-first authoring, the
default loadout is core + fs/bash/git/provider/skills behind the
public ABI, safety is YOLO with the shell gate + project trust, and the
core is hardened (workspace lints, O_EXCL placement, bounded reads,
0600-atomic secret stores, 1.95 MSRV). Left for owners:

- **EVE-81: Eve license (done).** The tracked `LICENSE` is
  AGPL-3.0; the workspace manifest declares `AGPL-3.0-only`, every
  member crate inherits it, and `license_gate` refuses any crate
  without (or contradicting) the declaration. Four stale
  MIT/Apache scaffold lines were unified to the workspace license.
- **EVE-82: WASM authoring tier.** SDK-shaped guest authoring over
  the proven v0 semantics (fuel/memory/allowlist caps exist in
  `eve-plugin-wasm`; the minutes-to-working story does not). This is
  future work, not an available plugin-authoring workflow today.
- **EVE-83: trust for repo-local skills, templates, and community
  plugins.** Project trust currently gates foreign docs; the same
  ask/always/never decision should cover the other prompt-injection
  vectors Pi actually gates. The separate user allowlist already
  controls whether an installed local subprocess copy may start.
- **EVE-84: recursive discovery.** `AGENTS.md` per subdirectory and
  glob includes, arriving with sandbox scoping (deferred by
  `docs/design/project-docs-v0.md`).
- **EVE-85: destructive classification beyond shell (done).**
  The gate already pinned `fs/write`/`fs/edit`/`bash/run` beside
  `tool/shell`; it now classifies every catalog name by shape
  (`destructive_class` in `eve-plugin-api`): skill tools are
  execution, write-verb methods mutation, fetch-verb methods
  network, and classified names pin to Ask under the YOLO default
  alongside the static four. Command trust/destructive markers
  remain discoverability metadata; this policy is authoritative.
- **EVE-86: LSP/DAP tools.** Backlog item only — needs design +
  conformance before any implementation.
- Guardrail (standing): any hosted marketplace, registry/index/upload,
  or network-distribution work stays out of scope and needs separate
  authorization plus a provenance, revocation, licensing, and offline
  design. The shipped local plugin catalog is not a marketplace.

## Non-goals (standing)

No hosted marketplace or registry, no network distribution, no security
certification claims, no silent auto-update, and no analytics/telemetry
without explicit opt-in. Subprocess plugins retain ambient user
authority and are not sandboxed.
