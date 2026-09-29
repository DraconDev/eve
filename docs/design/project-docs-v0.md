# Project docs context (EVE-61; Unit 8 discovery)

`AGENTS.md` (Codex convention), `CLAUDE.md` (Claude Code
convention), then Eve-native `EVE.md`, resolved against the working
dir at session open — never the session root, which holds the
journal the loop writer guards against foreign files.

Discovery is read-only and zero-migration: rival files load
natively but are never executed, rewritten, or converted. The
canonical reader is `eve_config::discover::discover_project_docs`;
the session delegates to it so headless and web/RPC projections agree. Foreign
docs (`AGENTS.md`, `CLAUDE.md`) carry `foreign: true` — untrusted
input until project trust allows them (Unit 9 seam, and it holds
across refreshes as the reload rule below requires); only `EVE.md`
is first-party content.

## Contract

- All three files are optional; absence is explicit (`project docs:
  none`), never an error.
- Load order is fixed: `AGENTS.md` first, `CLAUDE.md` second,
  `EVE.md` third; each becomes one fenced `<doc name="...">` block
  inside a single `<project-docs>` prefix on every provider-bound
  turn (and the echo fallback, which quotes its context verbatim).
- Budgets: 16 KiB per file (`DOC_FILE_MAX`) with a
  `[... truncated to 16 KiB]` marker; 48 KiB total
  (`DOC_TOTAL_MAX`) — three full files fit exactly, and the
  joined prefix hard-truncates past it with its own marker
  (`project_docs_budgets_and_absence`, which also covers absence as
  an explicit "project docs: none" rather than an error). Loading into
  a provider-bound turn is `project_docs_load_into_context`.
- Directories, symlinks, unreadable files, and NUL-containing
  (binary) files skip silently: docs are ambient context, so a
  weird file must never block chat the way a bad `@mention`
  blocks its turn. Symlinks refuse because a linked doc could
  smuggle outside bytes into context.
- Reload on change is a per-submit poll, not a background watcher:
  each submit compares size + mtime against the loaded set,
  re-reads what moved, and announces `project docs reloaded:
  <names>` (vanished files named too)
  (`project_docs_reload_on_change`). **The refresh honours the trust
  decision, not just the open**: with trust `never`, a foreign doc the
  repo edits afterwards stays out, and a foreign file the repo invents
  afterwards never enters — while the first-party `EVE.md` keeps
  reloading, because the filter is "not foreign", not "nothing"
  (`distrust_keeps_edited_and_new_foreign_docs_out_across_refreshes`).
  Without that, `/trust never` would be a snapshot rather than a
  decision. No threads, no
  dependencies, exactly testable.
- Provenance: the open-time `project docs: ...` system line and
  the `/docs` command (names, byte sizes, truncation flags) always
  show the live set.

## Deferred

- Recursive discovery (`AGENTS.md` per subdirectory), glob
  includes, and watcher-based instant reload: the single-dir poll
  covers v0; deeper trees arrive with sandbox scoping.
