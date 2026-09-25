# Usage ledger (EVE-55)

Every live provider call journals one usage record; `eve usage`
reads them back. Tokens are exact provider-reported facts; dollars
are labeled estimates, never quotes.

## Record

`EventKind::Usage` frames carry [`CallUsage`][cu] JSON, one object
per line: schema `v`, model id, prompt/completion/total tokens,
`cost_usd_micro` (number or null), turn wall `latency_ms`
(including retry backoff), `attempts`, and the pricing table
version behind the estimate. The loop journals the frame inside
the turn's commit, so a crash before commit loses at most the
in-flight turn — usage is never journaled without its text.

[cu]: ../../../crates/eve-loop/src/lib.rs

## Capture path

`stream_turn` sums `Chunk::Usage` across all attempts (failed
attempts still consumed tokens: they bill too) and times the whole
turn. The active frontend driver pushes one `ProviderEvent::Usage` per
submitted line between the text chunk and `TurnEnd`; the echo
fallback pushes none (no provider call, nothing to bill), and a
failed turn journals nothing (no facts to record). The parser
refuses version drift, truncation, and overflowing counters —
a corrupt usage line is skipped and counted by the summary, never
fatal.

## Pricing

`cost_estimate_usd_micro` prices the v1 table
(`PRICING_VERSION = 1`): well-known families as micro-USD per
million tokens, first substring match wins (specific ids precede
family prefixes). Unknown models yield `None` — the record still
journals tokens and latency with cost null — rather than a
fabricated number. Arithmetic saturates instead of wrapping.

## `eve usage [session-root]`

Read-only replay of the `chat` session (default `.eve-chat`):
billed turns, token totals, estimated cost in dollars, summed
latency, a per-model turn/token breakdown, the unpriced-turn
count, and the skipped-corrupt count. An empty session reports
zeros.

## Boundaries

- `eve models` catalog fetches are not session calls: they journal
  nothing.
- Poll-based providers (scripted M1 queues, the subprocess
  provider-host driver) journal usage only if they yield
  `ProviderEvent::Usage`. The driver accumulates plugin-reported
  counters but does not synthesize ledger facts from them: its
  wire carries no model id or pricing version, so it cannot build
  a `CallUsage` — extending the poll wire is EVE-68 SDK scope.
