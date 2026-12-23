# Eve web polish tasklist · 23 December 2026

Source: a live audit of the browser companion against a local streaming mock
model. Each row names its check. Browser checks live in
`scripts/web-smoke.cjs` and `scripts/web-smoke-reading.cjs`; server checks in
`crates/eve-cli/tests/web.rs`.

Kept on purpose: chat stays full width and square-edged.

## A · Bugs

- [x] **POL-01** Retry as a new turn is enabled when the chat is idle.
- [x] **POL-02** The live status label no longer overlaps its text.
- [x] **POL-03** Open policy lands on the populated Tools & approvals page.
- [x] **POL-04** Notices raised while a dialog is open are visible in it, and
  an oversized insert says so.
- [x] **POL-05** The live turn updates in place instead of being rebuilt per poll.
- [x] **POL-06** Every Profiles field has an accessible name.
- [x] **POL-07** A malformed goal record reports the goal journal unavailable.
- [x] **POL-08** A failed accept does not end the server.
- [x] **POL-09** A completed run is not called failed when its result takes
  more than 100 ms to read. Found while testing POL-30.
- [x] **POL-15** A worker paused before its first record can be resumed.
  Found by repeating the web suite in parallel.

## B · Reading a reply

- [x] **POL-10** Tables, nested lists, continued numbering, wrapped
  paragraphs and task lists render as structure.
- [x] **POL-11** Links render as links to http and https targets only.
- [x] **POL-12** Code blocks are highlighted locally, with no dependency.
- [x] **POL-13** Reply text appears while the model is still writing.
- [x] **POL-14** A running turn shows elapsed time.

## C · Layout

- [x] **POL-20** The composer says where to type.
- [x] **POL-21** Timeline markers open Activity beside the chat, not over it.
- [x] **POL-22** Activity uses plain labels, with bookkeeping records folded.
- [x] **POL-23** Workers & tasks shows work first and folds the create form.
- [x] **POL-24** One corner style across surfaces, and a small type scale.

## D · Limits and catalog

- [x] **POL-30** Longer prompts are accepted end to end.
- [x] **POL-32** Agent transcripts at the repo root are ignored.

## E · Visual finish

- [x] **POL-40** Space separates turns; rows inside a turn stay close.
- [x] **POL-41** A turn's tool records read as one quiet list with plain labels.
- [x] **POL-42** One filled teal button style commits a form everywhere.
- [x] **POL-43** The welcome glow fades out inside its box, and the composer
  has a visible edge.
- [x] **POL-44** Agents Eve has not looked for say "Not checked", in one list.
- [x] **POL-45** Code headers, section carets, profile cards, the settings
  footer and the narrow-screen placeholder line up.

## Later, not in this pass

- Image upload from the composer. It needs a bounded upload route and a
  storage decision.
- Claude 5 presets. Current Opus, Sonnet and Fable models always think, and
  reject the `budget_tokens` request Eve sends; Eve also caps replies at 4,096
  tokens, which thinking shares. The Anthropic wire shape needs adaptive
  thinking, effort and a larger cap before these are offered.
- Refreshing the OpenAI and Gemini presets, once their ids are verified.
- Splitting `session.rs`, one behaviour-preserving slice at a time.
