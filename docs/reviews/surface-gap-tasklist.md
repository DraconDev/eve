# The surface gap — a tasklist for the returned TUI

**Status:** 2026-11-13, against Eve revision `91c2e8ee` (the
fullscreen-surface-return increment). The observation that opened this
record is the operator's screenshot of a resumed session,
`~/Pictures/Screenshots/Screenshot_20261113_201250.png`: a transcript of
raw `call:` / `sys:` tagged lines, an approval line per auto-allowed
call, a provider 429 dumped as raw JSON twice, and `name done` tool
rows. The operator's words: *"realistically we are still faily behind
… like this is how we look like curr"*.

The substrate is ahead of the field — the journal, the conformance
gates, the approval model — and this record does not re-argue that
(see [`cli-capability-comparison.md`](../research/cli-capability-comparison.md)).
What it ranks is the gap between what the returned fullscreen surface
*draws* and what the field's surfaces draw, because that is the axis
the operator meets first. Every gap below is wiring or taste against
machinery that already exists in this tree; none is a new engine.

Execution is a `/list` queue of eight short items: this record first,
then one item per gap, each its own commit and audit. The queue order
is the ranking below.

## The method

- **Eve's side is this tree at `91c2e8ee`.** Every "Eve does X" cites a
  file and line a reader can open. The screenshot is named where it is
  the evidence; code is named where code decides.
- **The field's side is not re-read here.** The reference columns are
  the dated ones in
  [`cli-capability-comparison.md`](../research/cli-capability-comparison.md)
  (Pi 1.4.0 exact, OpenCode from its docs, 2026-10-20). This record
  adds no competitor claims of its own.
- **Pins are named, not weakened.** Where a fix touches an existing
  assertion, the assertion's intent is stated here so the repair makes
  the claim true instead of deleting the check.

## The verdict, by region

| Region | Where the surface stands |
|---|---|
| Resume | **Behind.** A resumed session replays raw journal lines; a live turn renders structured rows. The field re-renders a resume identically to live. |
| Transcript noise | **Behind.** Every policy-allowed approval and every internal protocol event prints a transcript line. The field prints nothing for a decision nobody made. |
| Errors | **Behind.** A provider failure dumps raw JSON as a sys line and again as the error bar. The hint is already appended; the JSON is the noise. |
| Tool rows | **Partly behind.** Live rows carry name/subject/status; the elapsed fact exists in the view but is not drawn, and replayed rows have no elapsed because the journal does not carry one. |
| Search | **Built, undrawn.** `find.rs` is implemented and handled; the fullscreen surface has no chord and no UI. |
| Palette | **Built, disabled.** The view and renderer carry `CommandPalette`; the driver switches it off because nothing draws it. |
| Shell completion | **Shipped, misrecorded.** The command works; the comparison record still says "no". |

## The ranked gaps

### S1 — Resume replays the wire format, not the view

**What the operator sees:** the whole upper transcript of the
screenshot — `call: fs/read path=docs/roadmap.md` followed by
`sys: [approval fs/read: AllowedByPolicy — policy allow]`, once per
call, for fifty restored turns.

**Evidence:** `replay_current_journal`
(`crates/eve-cli/src/session.rs:14191`) pushes plain `Role::Call` /
`Role::System` chat lines; the role tags are drawn verbatim
(`crates/eve-frontend/src/view.rs:952-953`). The live path instead
builds `ToolRow`, settle and result facts
(`crates/eve-frontend/src/view.rs:1187`, `:3031`), which the renderer
draws as rows (`crates/eve-tui/src/render.rs:1168`). Two sources, two
shapes — the journal has the facts; the replay throws away their
structure.

**Fix:** replay reconstructs the same view facts the live turn
produces — tool rows with name/subject/status, settle records, result
facts, approval facts — from the journal entries. One view, two
sources; the renderer is unchanged.

**Cost:** the replay function and a resume-fixture test. The view API
already exists; this is a projection, not a model change.

**Proof it shipped:** a test resumes a journal fixture and asserts the
replayed view's tool-row names/subjects/statuses equal the live-turn
projection of the same facts; a render-level test asserts no raw
`call:` / `sys:` tagged transcript lines for replayed tool calls.

### S2 — Approval and internal-event noise

**What the operator sees:** one `sys: [approval …: AllowedByPolicy —
policy allow]` line per auto-allowed call, and
`sys: custom: eve/session-phase-v0 {"v":1,"phase":"FAILED"}` —
machinery talking to itself in the transcript.

**Evidence:** every approval decision becomes a system chat line
(`crates/eve-frontend/src/view.rs:3157`,
`push_system("[approval {tool}: {decision} — {detail}]")`), including
`AllowedByPolicy` (`crates/eve-cli/src/session.rs:14799`). Custom
plugin events are dumped verbatim
(`crates/eve-cli/src/session.rs:14855`, `push_system("custom: {text}")`).

**Fix:** the transcript filters policy-allowed approvals and internal
`eve/*` protocol events; human-decided approvals still render. The
journal keeps every fact — the filter is a view rule, never a journal
deletion. The journal is the audit substrate; the transcript is a view
over it, and a view may choose what to draw.

**Cost:** a view-level filter and tests.

**Pins to repair, not delete:** `crates/eve-cli/src/session.rs:31714-31745`
asserts the approval line *names the authority* (`AllowedByPolicy`
present in the view). The intent — an approval that rendered names who
allowed it — survives for human-decided approvals; the pin is repaired
to assert that intent on the lines that still render, not deleted.
`crates/eve-frontend/src/view.rs:3493` and `:3509` skip `"[approval "`
lines when reading system text; their intent (approval lines are not
prose) is unchanged by the filter.

**Proof it shipped:** a test asserts an `AllowedByPolicy` fact and an
`eve/session-phase-v0` event are present in the journal but absent from
the view's chat lines, while a human-decided approval still renders.

### S3 — Provider errors dump raw JSON, twice

**What the operator sees:** the 429 in the screenshot — the full
provider JSON as a `sys:` line *and* again as the red error bar.

**Evidence:** the sys line is built at
`crates/eve-cli/src/session.rs:6164`
(`"provider {} {} ({}) — /model switches · eve login {} to fix"`), where
the third slot is the raw provider payload; the error bar repeats it
(`crates/eve-cli/src/session.rs:7977` and `:9256`,
`show_error("provider turn failed: {error}")`). The actionable hint is
already there; the JSON blob is the noise, and it is printed twice.

**Fix:** one human line — provider, status class, the existing hint —
with the raw payload kept in the journal and behind the result-expand
path, not in the transcript. The status classification already exists
(`crates/eve-cli/src/session.rs:4134-4150`).

**Cost:** one formatting function and a fixture test.

**Proof it shipped:** a test feeds a 429 rate-limit fixture and asserts
exactly one human-readable error line naming the provider and the
switch/login hint, with no raw JSON blob in the transcript text.

### S4 — Tool rows: elapsed exists but is not drawn; replay has none

**What the operator sees:** `fs/list done`, `git/status done` — no
subject on the strip rows, no elapsed, no result preview in the frame.

**Evidence:** `draw_tools` (`crates/eve-tui/src/render.rs:1168-1200`)
draws name, subject, status/reason — but not `took`, the settled-call
duration the view already carries
(`crates/eve-frontend/src/view.rs:1206`, `pub took: Option<Duration>`).
The view's own comment says why replayed rows have none: *"a replayed
row has none because the journal does not carry one"*
(`crates/eve-frontend/src/view.rs:1200-1205`). The result-preview seam
exists and is unused by the strip: `RESULT_PREVIEW_LINES = 10`,
`RESULT_CHORD = "Ctrl+T"` (`crates/eve-frontend/src/view.rs:988-1023`).

**Fix:** draw `took` on settled rows; carry the duration in the settle
record so replay matches live (an added field on new journal records;
old records read as `None` — the append-only journal stays backward
compatible); surface the collapsed result preview through the existing
expand seam.

**Cost:** a journal settle-field, a renderer span, tests. The journal
schema is internal — this is not the frozen plugin ABI.

**Proof it shipped:** render tests assert a settled `fs/read` row shows
its path subject and elapsed, the preview is collapsed by default
within `RESULT_PREVIEW_LINES`, and the expand chord reveals the full
result.

### S5 — Transcript search is built and undrawn

**What the operator sees:** no way to search the fullscreen
transcript; Pi binds `ctrl+shift+f`.

**Evidence:** `crates/eve-cli/src/find.rs` (682 lines: compile, match,
collect, excerpt) is wired to a session handler
(`crates/eve-cli/src/session.rs:14306`, `cmd_find`); the fullscreen
driver names neither find nor search
(`crates/eve-cli/src/tui.rs` — zero matches). The capability exists;
nothing draws it.

**Fix:** a chord and a match/excerpt UI in `eve-tui`, Pi's
`ctrl+shift+f` as the reference. The line CLI's `/find` is unchanged.
Amend [`tui-return-v0.md`](../design/tui-return-v0.md)'s planned-absence
list in the same commit.

**Cost:** a chord, a small UI region, a TUI test.

**Proof it shipped:** a TUI test drives the chord, asserts the search
UI opens, a query produces matches, and navigation moves the transcript
to a match; the design doc no longer lists the chord as absent.

### S6 — The palette is built and switched off

**What the operator sees:** no command palette; the field's surfaces
open one on a chord.

**Evidence:** the driver disables it explicitly —
`crates/eve-cli/src/tui.rs:181-182`,
`chat.set_palette_on_slash(false)`, with the comment *"because it draws
no palette at all"*. The view carries `CommandPalette` and the renderer
imports it (`crates/eve-tui/src/render.rs:15`); the machinery survived
the retirement.

**Fix:** draw the palette and wire an opener chord; selection executes
the registry command — one registry, no second command list. Amend
`tui-return-v0.md`'s planned-absence list in the same commit.

**Cost:** an opener, the draw path re-enabled, a TUI test.

**Proof it shipped:** a TUI test opens the palette, asserts fuzzy
filtering over registry command names, and asserts selecting an entry
dispatches that registry command; the design doc no longer lists the
palette as absent.

### S7 — Shell completion ships; the record says "no"

**What the operator sees:** nothing — this gap is in the record, not
the binary. `eve completion zsh` prints a working script today.

**Evidence:** the registry entry exists
(`crates/eve-cli/src/command_registry.rs:312`, `:1072`), the dispatch
exists (`crates/eve-cli/src/main.rs:167`), and the renderers exist
(`crates/eve-cli/src/argv_spec.rs`, `render_bash` at 675, `render_zsh`
at 867, `render_fish` at 1061). Observed on the built binary:
`eve completion zsh` exits 0 with a `#compdef eve` script;
`eve completion bash` prints 119 lines. Yet
[`cli-capability-comparison.md`](../research/cli-capability-comparison.md)
still carries "Shell completion script | no", and the roadmap lists it
missing — the same built-but-unrecorded pattern `tui-return-v0.md`
names for search.

**Fix:** correct the record — the comparison cell becomes "yes" with
the command named, the roadmap entry closes. No code change is needed;
the command count does not move, so the gate-pinned counts stay as
they are.

**Cost:** prose, in the gate-pinned docs, with the pins re-run.

**Proof it shipped:** `cargo test --offline -p eve-cli comparison_claims
pi_gap_claims` passes; `eve completion zsh` prints a non-empty script
mentioning `eve`; the comparison cell reads "yes".

## Boundaries

- The journal remains the append-only audit substrate. Every filter
  here is a view rule; no journal fact is deleted or rewritten.
- The line CLI's byte contract
  ([`plain-cli-v0.md`](../design/plain-cli-v0.md)) is unchanged: pipes,
  redirects, scripts, `eve chat`, `eve exec` keep exactly their bytes.
- No protocol v0 changes, no network or registry additions, no new
  engines: every fix wires machinery already in this tree.
- Images, the `@`-path picker, and the queue-row increment remain the
  documented planned absence in `tui-return-v0.md` unless a later item
  takes them; S5 and S6 amend that list only for what they ship.
- Existing pins are repaired by making the claim true, never by
  deleting the check; the return-contract gate
  (`crates/eve-community/tests/claim_loop.rs`) stays green throughout.

## Queue mapping

| Item | Gap | One-line contract |
|---|---|---|
| 1 | this record | the doc exists, every Eve claim cites a real file:line, gates green, no code changes |
| 2 | S1 | replayed view equals the live projection; no raw tagged lines |
| 3 | S2 | policy-allowed approvals and internal events out of the transcript, kept in the journal |
| 4 | S3 | one human error line; raw JSON in the journal, not the transcript |
| 5 | S4 | elapsed drawn and journaled; collapsed preview expandable |
| 6 | S5 | search chord + UI; design doc amended |
| 7 | S6 | palette drawn + wired; design doc amended |
| 8 | S7 | the record says what ships; pins pass |