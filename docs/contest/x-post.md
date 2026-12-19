# X post drafts

Rules: tag `@subquadratic`, include `#BuiltWithSavant` and `#contest`,
link the public repo, be true. Post first, then fill the entry form.

## A — the measured line (main)

> Asked SubQ Savant to read an entire 3.6 MB coding session — every tool
> output, every retry, 240 journal frames — in ONE request and tell me which
> file was implicated in the most distinct failures.
>
> No chunking. No RAG. No summary.
>
> `eve recall` refuses rather than degrade: over budget it says so and exits.
>
> 3.6 MB · 1 request
>
> repo: https://github.com/DraconDev/eve
> @subquadratic #BuiltWithSavant #contest

## A2 — delete the layer (the sharpest version of the angle)

> Every coding agent ships a memory machine: compact, summarise, retrieve.
> It exists because windows were small. It is lossy by construction.
>
> With Savant I deleted it. `eve recall` sends the whole session — 3.6 MB,
> 240 frames, every tool output — in ONE request. Over budget it refuses;
> it never silently falls back to the lossy machine.
>
> So I built the comparison into the harness: `--baseline summary` compresses
> the same session, answers from the compression, then answers from the whole
> thing. Baseline kept 1.4%. The recall answer cites `#412`; the compressed one
> cites nothing it can't see.
>
> 3 requests, both answers side by side, one command
> repo: https://github.com/DraconDev/eve
> @subquadratic #BuiltWithSavant #contest

## B — the refusal angle (shorter, sharper)

> Every other long-session harness trades history for context window:
> summarize the old turns, retrieve the chunks, hope.
>
> EVE doesn't. `eve recall` sends the whole journal in one request — 3.6 MB,
> 240 frames — and *refuses* when it doesn't fit instead of silently chunking.
>
> That refusal is why I trust the answer.
>
> 1 request · no retrieval · no summary
> repo: https://github.com/DraconDev/eve
> @subquadratic #BuiltWithSavant #contest

## C — the harness angle (thread-starter)

> Coding agents forget on purpose. Context compaction summaries your older
> turns so the next one fits — and the summary is a lossy model account of
> what actually happened.
>
> EVE keeps the journal append-only, so with Savant the whole session can go
> back in: 3.6 MB, one request, 240 frames, cited by sequence number.
>
> repo: https://github.com/DraconDev/eve
> @subquadratic #BuiltWithSavant #contest

## Reply to your own post (pin it)

> The honest details:
>
> · `scripts/recall-demo.sh` builds a 3.6 MB session by running EVE 120 times
>   over this repo's own git history — real journal frames, real sequence ids
> · offline measurement, zero tokens: `would send 240 frame(s), 3599 KB, in one request`
> · over budget → exit 3, no answer, no silent chunking
> · `cargo test -p eve-cli --test recall` asserts exactly ONE provider request

## Media checklist

- Terminal capture of `scripts/recall-demo.sh` (the measured line) — 15s
- Terminal capture of `scripts/recall-demo.sh --live` (answer + receipt) — 30s
- Optional: the refusal line as a still image (`--budget-kb 1`)
