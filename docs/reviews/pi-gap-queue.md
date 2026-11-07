# Pi-gap work queue (triaged 2026-11-02)

Ranked work items from [pi-gap-tasklist.md](pi-gap-tasklist.md), rechecked
against the tree at the TUI-cut landing. Status of all seventeen gaps
first, then queue items for the open ones. Each item carries the same
contract shape as the source doc: objective + what proves it shipped.

## Status of G1–G17

| Gap | Status | Evidence |
| --- | ------ | -------- |
| G1 composer is a line editor | OPEN | single-line `line()` in `plain.rs`; no multiline/Alt-Enter path |
| G2 key set is fixed | OPEN | no remapping surface; only gesture docs in `session.rs` |
| G3 masked prompt on wrong surface | MOOT | fullscreen surface retired; the masked prompt is where the operator is |
| G4 untypeable commands | DONE | 57 commands, `pi_gap_claims.rs` gate |
| G5 compaction elides history | DONE | model-written summaries (`ModelPolicy`) |
| G6 steering / follow-up / recall | DONE | `steer_running_turn`, follow-up chain, `recall_pending_messages` |
| G7 mention picker | DONE | `@` picker in `plain.rs` with refusal parity |
| G8 session branch | DONE | `BranchId` throughout loop + CLI |
| G9 transcript search | OPEN | no search path in CLI surface |
| G10 event stream | DONE | `eve events` + `session-phase-v0` facts |
| G10 host RPC | OPEN | only plugin-protocol RPC exists (`eve-plugin-sdk`, `eve-mcp`) |
| G11 images | OPEN | no vision/image input path |
| G12 thinking levels | DONE | `/thinking` + per-shape wire params + status readout |
| G13 external editor | OPEN | no `$EDITOR` support found |
| G14 export formats | OPEN | `/export` is JSONL only |
| G15 settings surface | OPEN | only `/policy` + trust/policy; no full settings |
| G16 provider without code change | DONE | contributed `PluginProvider` in the live path |
| G17 gauge colour | UNVERIFIED | gauge exists; colour-while-filling not rechecked |

## Queue (ranked)

### Q1. External editor (G13)

Objective: compose and edit prompts in `$EDITOR` from the line loop.
Proves it shipped: a fixture sets `EDITOR` to a script, invokes the
edit gesture, and asserts the composed text submits and the draft
round-trips byte-identical.

### Q2. Transcript search (G9)

Objective: search session history from the CLI surface.
Proves it shipped: a fixture with a known multi-turn journal runs the
search and asserts the matching turn's text is returned with its
position; no match reports cleanly.

### Q3. Remappable keys (G2)

Objective: operator-configurable key set for the line editor.
Proves it shipped: a fixture binds an alternate gesture, drives it,
and asserts the action fires; an unbound gesture is refused loudly.

### Q4. Multiline composer (G1)

Objective: compose multi-line prompts without leaving the loop.
Proves it shipped: a fixture submits a three-line prompt and asserts
all three lines reach the turn verbatim.

### Q5. Image input (G11)

Objective: attach images to a turn for vision-capable models.
Proves it shipped: a fixture attaches a PNG, asserts the request
carries an image part and the journal records the attachment
bounded by size caps.

### Q6. Host RPC (G10)

Objective: drive Eve over RPC the way Pi extensions do.
Proves it shipped: a client over the RPC surface runs a turn and
reads events; the contract pins methods, errors, and versioning.

### Q7. Export formats (G14)

Objective: export transcripts beyond JSONL (Markdown at least).
Proves it shipped: a fixture exports a known session and asserts
the Markdown carries every turn in order.

### Q8. Settings surface (G15)

Objective: inspect and change settings without editing files.
Proves it shipped: a fixture sets a value through the surface and
asserts it persists and takes effect; secrets never echo.

## Notes

- G17 stays out of the queue until its colour behavior is rechecked
  against `paint.rs` + `session.rs` gauge code.
- Queue order here is operator impact; the source doc's scale-first
  ranking may reorder Q6 (RPC) ahead once integration work starts.
