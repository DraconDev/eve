# TUI chat v0 — superseded historical design

> **Superseded:** the TUI crate and supported TUI surface were retired.
> This file preserves the former contract for historical reference only;
> current frontend gates are the CLI/web projection tests in
> `crates/eve-web` and `crates/eve-frontend`.

## Role (historical)

`eve-tui` was the default frontend over the EVE-20 host contract
(`FrontendKind::Tui`, name `eve-tui`). It owns pixels only: layout,
input editing, streaming display, tool/cancel/error presentation.
All durable truth stays behind `eve_frontend::Session`; the crate
holds no journal, lock, quota, provider, or dispatch state, and no
business logic may bypass core contracts to reach the screen faster.

## Layout (historical 80x24 contract)

Top to bottom, recomputed every frame from the live area:

1. Transcript (flex): role-tagged lines (`you:` / `eve:` / `sys:`),
   oldest-first, pinned to the latest line unless the user scrolled.
   Wrapped continuation rows render bare text at column 0 — only the
   first row of a line carries its tag.
2. Tool strip (auto, hidden when empty): one row per tool call,
   `name status` with `pending|running|done|failed`.
3. Banner (1 line, hidden when empty): `error: …` or `cancelled …`.
4. Input (3 minimum, bordered): current prompt draft with a visible
   cursor; the box grows with a wrapped draft — input is never
   truncated while the transcript still has rows to yield.

Below ~8 rows the transcript may hit zero height; input and banner
keep theirs. Every region is a pure function of view state + area.

## State transitions (view model, no I/O)

`ChatView` exposes push-only mutation, each O(chars) or O(1):

- `push_user(text)` appends one user line; `begin_assistant()` opens
  the current streaming line; `append_chunk(text)` extends it
  (streamed output never rewrites earlier lines).
- `set_tool(name, status)` upserts one tool row by name.
- `show_error(text)` / `show_cancelled()` / `clear_banner()`.
- Input: `insert_char(c)`, `backspace()`, `move_left/right/home/end`,
  `take_input()` drains the draft. The cursor is a char index, never
  a byte index.
- `scroll_up(n)` / `scroll_down(n)` / `stick_to_bottom()`; any
  `push_*`/`append_chunk` re-sticks (new output wins over scrollback).

## Rendering (historical)

The retired production backend was ratatui `Terminal<CrosstermBackend<Stdout>>`;
tests drive the same `render` through `TestBackend` and assert on
cell contents — no live TTY in gates. Wrapping is owned by the view
(`visual_rows`: word-aware, wide-safe, `\n`-splitting), shared by
the height count, the renderer, the input box, and the cursor, so
counting and drawing agree by construction instead of tracking the
widget's internal wrapper. Unicode flows through `unicode-width`
display widths for cursor placement; the view never byte-slices.

## Terminal lifecycle (historical)

`TerminalGuard::enter(setup, teardown)` runs setup, hands back a
guard whose `Drop` runs teardown exactly once — restoration holds on
clean exit, early error return, and unwind. The real setup enables
raw mode and enters the alternate screen; the real teardown leaves
the alternate screen and disables raw mode, idempotently. A failed
setup returns the error with no half-state (no guard, no teardown).
Init/restore are the only crossterm calls outside event polling.

## Compatibility (historical)

- ratatui 0.29 via the vendored tree; MSRV-pinned transitive crates
  per `docs/development.md` (instability, unicode-segmentation).
- `cargo test` exercises resize (re-layout at several areas incl.
  degenerate), Unicode widths, empty transcript, error/cancel
  banners, and guard restoration via injectable setup/teardown —
  restoration is proven without a TTY.
- Authorization ≠ containment: the TUI never claims keystroke or
  output isolation beyond what the host terminal provides.
