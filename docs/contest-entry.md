# EVE × Contextmaxxing — entry status (2026-12-18, deadline tonight 11:59pm PT)

Supersedes the 2026-12-12 plan. The deadline is **Friday 2026-12-18,
11:59 p.m. PT**; the earlier note said 12-15 and was wrong.

## The entry, in one line

`/recall` sends **the entire session journal** — every operator note,
assistant reply and tool output, in sequence order — to SubQ Savant in
**one request**, and answers one cross-cutting question about all of it.
Over budget it **refuses** instead of silently chunking.

Measured tonight, offline, zero tokens (`docs/reviews/contest/recall-demo-offline.txt`):

```
would send 240 frame(s), 3599 KB, in one request to subq/subq-savant-latest
```

3.6 MB of session, one request, no retrieval, no summary, no chunking.

## Why it scores on their criterion 1

"If your project would work just as well on a small context model, it
won't win." This one cannot: the question spans 240 frames of history
and the answer is the *cross-cutting* finding. The alternatives are the
ones Eve already ships, and both lose information — compaction summary
(a model's account of the turns it replaced) and `/find` (matched lines,
never an answer). The refusal line is in the product, so a small model
gets a clear "does not fit" rather than a quiet, confident, wrong answer.

## Built tonight (in this tree)

| thing | where |
|---|---|
| The command | `crates/eve-cli/src/recall.rs`; `/recall` in `session.rs`, `eve recall` in `main.rs`; registry + argv spec entries |
| Integrated call | `/recall <question>` runs inside the session on the session's own provider — Savant is one provider in the matrix (`eve login subq`), not a script |
| One-request proof | `crates/eve-cli/tests/recall.rs` — mock provider counts requests and reads the body |
| Refusal proof | same file: over budget exits 3, prints no answer |
| Reproduction | `scripts/recall-demo.sh` (offline) and `--live` |
| Entry README | `docs/contest/entry-readme.md` |
| X post drafts | `docs/contest/x-post.md` |
| Measured evidence | `docs/reviews/contest/recall-demo-offline.txt` |

Gates: `cargo fmt --check`, clippy and the targeted suites pass; the
full `scripts/verify.sh` test gate intermittently hits its 600 s budget
on this loaded host and the direct workspace run then passes except for
the known `python_template` cancel-race flake, which passes on rerun.

## What is blocked, and on whom

1. **A SubQ key** — needed for the live beat (the answer + `1 request`
   receipt from a real Savant call). Nothing else in the demo needs it;
   the offline measurement is real today. `eve login subq` stores it at
   `~/.config/eve/credentials.env`, mode 0600.
2. **A public repo** — the rules require the entry code to be public
   until winners are announced. This project's own hard rule says *no
   registry, remote, publish, or network distribution, ever*, and
   `DraconDev/eve` is private. Publishing is an operator decision I will
   not take: either flip the repo public, or push an entry subset
   (this feature + the demo + README) to a fresh public repo.
3. **The X post and the entry form** — both are required, both are the
   operator's account. Post first, then the form.

## Category

Best Coding Application is the honest lane (a harness that answers
whole-session debugging questions); Best Agent Workflow also fits the
harness framing but oversells the multi-agent side. Grand Prize is a
stretch: originality is moderate — "ask the whole session" is a known
idea; what is new here is the refusal contract and the citation
discipline, and the demo is a real harness rather than a notebook.
