# EVE-70 — Recorded-fixture regression evals per provider and model

## Goal

A model swap that regresses behavior fails the eval gate. Fixtures are
recorded offline (no network, no live providers); the gate replays
each fixture through the real `AgentLoop` and requires an
event-sequence match. Deviation fails the suite — `cargo test` is the
gate, so red means regressed.

## Fixture (`eve-eval`)

One fixture = one versioned file image (`EVEEVL01`, v1, 64KiB
cap): `record()` runs a provider script once through a real loop
and captures the observed sequence as `expect`; the gate later
`load()`s the image and replays the same script, requiring an
exact sequence match. Tests round-trip images through temp files,
so the file path itself is covered.

- Header: `provider` (e.g. `scripted-openai`), `model` (e.g.
  `gpt-x`) — plain labels selecting which recorded pair runs,
  envelope `EVEEVL01` version 1. No provider registry: any script
  replays through the scripted provider.
- `script`: the provider event stream (text chunks, tool calls with
  id/name/args, turn ends, run end) — the *input* the model once
  produced, recorded verbatim.
- `expect`: the normalized event sequence the loop must emit:
  tool-call admissions by `name` (`Admit`), assistant text and
  tool-output hashes (FNV-1a-64, call ids normalized by first
  appearance), settlement discriminant bytes, turn markers,
  terminal `RunOutcome` tag, and the settled / failed / denied
  call counts (`calls_unknown` excluded — it also journals a
  `CallSettled` frame, so the discriminant pins it).

Normalization is deliberate: exact text chunks hash per turn (order
matters, whitespace matters), but journal paths, timestamps, and
session ids never enter the expectation. What the model *did* must
match; where it ran must not.

## Verdicts (`EvalReport`)

`run_fixture` replays the script through a fresh `AgentLoop` (own
scratch root, echo executor, `Allow` policy — same bones as
`eve-fleet` sessions) and compares the emitted sequence to `expect`:

- `Match` — every element equal.
- `Mismatch { at, expected, observed }` — first divergence, with the
  sequence index. The gate fails the test on any mismatch.
- Fixture files that fail to parse or exceed caps (64KiB per
  file, 256 fixtures per run, decoded element counts bounded by
  remaining bytes) fail closed too — a corrupt eval is a failed
  eval, never a skipped one.

`run_suite` aggregates per-fixture verdicts into `EvalReport`,
whose `passed()` is asserted directly by the test gate.

## Regression proof

The suite ships a deliberately regressed variant: same provider,
`model: gpt-x-regressed`, whose recorded script drops a tool call the
expectation still requires. That fixture MUST fail — a test asserts
`!passed()` on the regressed pair, so a gate that silently passes
everything fails itself. Green on healthy pairs + red on the
regressed pair = the gate discriminates.

## What this does NOT do

No live providers, no network, no scoring/grading of text quality:
the gate checks behavioral regression (did the model do the same
things), not quality (did it do them well). No flake retries: replay
is deterministic, so a mismatch is signal, never retried away.
