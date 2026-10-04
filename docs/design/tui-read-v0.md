# TUI read path v0 — accepted contract, not yet implemented

> **Status:** the read path returns to the TUI with the chat surface
> (`tui-chat-v0.md`), under the same pivot and the same honesty: the
> `eve-tui` crate is not in the tree, so what follows is the contract
> to build and assert, not a description of what runs today. The
> web/RPC projection and headless replay are the shipped read path in
> the meantime, and they stay the parity reference this surface must
> match.

Readable sessions: bounded markdown, windowed transcript, keyboard/mouse
navigation, copy-friendly export, explicit permission/error states. Pixels
only — no journal, lock, quota, provider, or dispatch state, per
`tui-chat-v0.md`. Headless parity is projection parity: the same event
stream projected into `ChatView` must carry the same facts, in order, as
the headless `TranscriptReducer` consumes — asserted, not folklore.

## Markdown subset (assistant lines only)

Single pass, O(chars), no nesting, no allocation beyond the cleaned
string plus style runs. Markers inside `` `code` `` are literal; an
unclosed marker renders literally (never swallows the line). `_` is
always literal (snake_case stays intact); only `*` italicizes.

| Syntax | Renders as |
|---|---|
| `# text`, `## text` (line start) | bold heading line, markers stripped |
| `**bold**` | bold run |
| `*italic*` | italic run |
| `` `code` `` | code run (distinct color), contents literal |
| ` ``` ` fence lines | fence markers hidden; fenced rows literal |
| `- item` (line start) | bullet row, marker kept |
| `> quote` (line start) | dimmed prefix run |

Bounds: fences pair **within one `ChatLine`** — an unclosed fence is
literal text, so windowed rendering never needs cross-line fence state.
User/system lines render plain (never interpreted).

## Windowed transcript (never materializes)

`render` must not build styled rows for the whole transcript. A
width-keyed wrap-count cache (`Vec<u32>` per line + total, interior
mutable, reconciled in `render`) locates the visible window with integer
math; only intersecting lines are wrapped into styled rows and the loop
breaks once the viewport is full. Allocation per frame is O(viewport),
never O(transcript). `transcript_rows(width)` exposes the cached total
for gates. Lines are append-only, so the cache only ever extends —
except on width change, which rebuilds once per resize.

## Navigation (pure event mapping, no I/O)

`handle_event(&Event, view_height) -> bool` maps input to view actions
and reports whether a redraw is needed. Shipped as
`SessionView::handle_key(InputKey) -> bool`: the view is
transport-neutral and holds no crossterm type, the driver translates a
keystroke into the same `InputKey` every other surface sends, and the
viewport height a page is measured in is set from the last frame's
transcript region (`set_viewport_height`).

- `Up` / `k` → 1 row up; `Down` / `j` → 1 row down
- `PageUp` / `PageDown` → `view_height` rows
- `Home` / `g` → top (`scroll_up(u16::MAX)`); `End` / `G` → re-stick
- Mouse wheel up/down → 3 rows; all else → no-op (`false`)
- Any `push_*` / `append_chunk` / `apply_event` re-sticks (unchanged)

Two deviations from the list above, both because the surface is a
composer and not a pager:

- The letter gestures need to be **repeated** (`kk`, `jj`, `gg`, `GG`).
  `k`, `j`, `g` and `G` are the first letters of ordinary words, and a
  TUI that swallows the `g` of "git status" cannot type. vim separates
  gesture from text with modes; this surface has one keyboard, so the
  first press is typed — the operator sees it — and the repeat takes the
  letter back and scrolls. Every word stays typable
  (`a_navigation_letter_is_typed_when_the_word_turns_out_to_need_it`).
- Mouse capture is **not** enabled yet, so wheel scrolling is not
  mapped. Capturing the mouse costs the operator native scrollback
  selection, which is a terminal-level trade-off this surface has not
  settled; the keys above are unaffected.

## Copy-friendly export

`copy_text()` returns the whole transcript as plain `tag + raw source
text` lines (markdown source, never styles or borders), then a `tools:`
section of `name status` rows, then any banner/permission line. What the
operator copies is what the model said — no wrap artifacts, no ANSI.

## Permission and error states

Errors and cancels keep their banner line (`error: …`, `cancelled …`).
Tool permission is a distinct owned region above the banner:

```text
y allow / n deny: allow shell rm -rf /tmp/x?
```

The hint leads so narrow widths clip detail, never the actionable
words. `show_permission(tool, detail)` / `clear_permission()`; only one prompt
at a time (a second replaces the first — the driver serializes
approvals). Priority under pressure: input > permission > banner >
tools > transcript.

## Gates (no TTY anywhere)

Long-transcript render (tens of thousands of lines: latest pinned,
scrolled window exact, top reachable), resize matrix incl. degenerate,
Unicode widths/cursor, headless projection parity (same events → same
ordered facts in `copy_text`), guard restoration, `clippy`/`fmt`, and
repeated default-parallel runs.

**Where the gates stand today.** Asserted, with no TTY involved: terminal
restoration on every exit path (`teardown_runs_once_on_drop`,
`a_panic_unwinds_back_to_a_restored_terminal` and the rest of that group
in `tui-chat-v0.md`), region geometry including degenerate areas
(`degenerate_areas_never_panic_or_oversubscribe`), display widths in
columns rather than bytes (`display_width_is_columns_not_bytes_or_chars`),
word wrap as the renderer draws it
(`wrapped_lines_keep_their_words_and_their_width`), and the frame at
80x24 with its regions, tool rows, banner and approval wording
(`a_frame_at_80x24_shows_the_four_regions_with_their_tags`,
`tool_status_banner_and_approval_render_where_the_layout_put_them`).

**Not yet gated, so not claimed:** the resize *matrix* (layout is
degenerate-safe; a matrix of named terminal sizes is not written), the
windowed transcript and its wrap-count cache, `copy_text` export, the
markdown subset, mouse capture and wheel mapping, the palette in this
surface, the projection-parity gate, and golden snapshots. `copy_text`
and `CommandPalette` already exist in the shared view model; what is
missing is the TUI-side assertion that the pixels agree with them.

Navigation *is* gated now, at both ends: the key mapping, its redraw
answers and the untyped-key no-op in the shared view model
(`every_contract_key_maps_to_a_view_action_and_a_redraw_answer`,
`an_unmapped_key_changes_nothing_and_says_so`), the same keys driven as
real crossterm events through the TUI driver
(`the_tui_key_path_scrolls_the_transcript_and_reports_the_redraw`), and
the pixels that follow, including the clamped top
(`scrolling_moves_the_window_over_the_same_history`).
