# Eve local-core premium audit · 22 December 2026

## Scope

This audit measures the product Eve ships today. The quality bar is the local
browser companion, terminal surface, durable journal, provider routing, and
worker supervision. Hosted, IDE, cloud, and extension ecosystems remain
deferred until this path is excellent.

## Competitive reference points

Claude Code currently spans terminal, IDE, desktop, web, and mobile surfaces,
and documents subagents, background agents, teams, hooks, permissions, and MCP
as first-class capabilities.

- https://code.claude.com/docs/en/overview
- https://code.claude.com/docs/en/sub-agents
- https://code.claude.com/docs/en/settings

Codex currently emphasizes approvals paired with filesystem and network
sandboxing, worktrees, multi-agent tools, and agent views across CLI, IDE,
desktop, and cloud surfaces.

- https://openai.com/index/running-codex-safely/
- https://openai.com/index/inside-the-codex-sandbox/
- https://developers.openai.com/blog/codex-as-a-platform

Those surfaces are useful comparison points. They are not near-term scope for
Eve.

## Eve strengths today

- Durable journal is the source for replay, recovery, receipts, export, and
  usage accounting.
- Browser and terminal use the same session facts and approval semantics.
- Provider routing is multi-provider and local-first.
- Fan-out, fleet runs, worktrees, worker supervision, pause, stop, and review
  are present with bounded tests.
- Plugin and MCP contracts have explicit protocol and negative-gate coverage.
- Offline locked builds and local package smoke tests are part of the product
  contract.

The current baseline is verified by the focused web suite, which passes 31
tests covering provider setup, approvals, replay, worker control, recovery,
trace inspection, policy changes, and visual transcript behavior. The full
repository gates were green before this audit, and the browser smoke suite
remains the visual regression gate.

## Visual facts from current captures

- Desktop and mobile chat now use the available width, keep the composer on the
  sidebar footer line, and keep the numbered timeline anchored at the top.
- Prompt metadata controls no longer reserve a hidden row between turns, and
  tool receipts use a tighter rhythm so long runs remain scannable.
- The rail is intentionally quiet. Projects and recent chats fold, the new-chat
  action is a plus icon, and the settings control uses a gear.
- The empty screen now gives the welcome message a tighter vertical position and
  reduces the model/status control to supporting text.
- The Eve hub is now a full workspace screen with room for the project list,
  recent chats, and shortcut actions instead of a constrained centered dialog.
- When the mobile rail is closed, the menu control carries the active project
  name so the user can recover context without opening navigation.
- Remaining visual opportunities are secondary. The welcome artwork is still
  decorative, and the compact mobile menu has limited room for long project
  names, so both use truncation rather than adding another persistent header.

## Premium-core worklist

### P0 · Make the everyday path effortless

- [x] First-run provider setup explains the selected route, credential state,
  model choice, and next action in one place.
- [x] A running turn always exposes live phase, elapsed time, cancellation, and
  the draft that will be preserved.
- [x] Approval cards make scope, working directory, policy, and one-time versus
  persistent effects immediately legible.
- [x] Transcript spacing, message width, timeline navigation, and composer
  alignment remain consistent at desktop and mobile sizes.

### P1 · Make failure and recovery trustworthy

- [x] Every interrupted, cancelled, partial, failed, or unknown run shows the
  durable evidence it has and the evidence it lacks.
- [x] Retry and resume preserve the correct draft, branch, policy, and journal
  cursor without duplicate effects.
- [ ] Compaction preserves goal, decisions, open questions, and next actions,
  then records exactly what was elided.
- [x] Provider loss, server restart, torn tails, and worker loss converge to a
  readable state in both browser and terminal.

### P1 · Make supervision scale locally

- [x] Worker board supports search, keyboard navigation, evidence review,
  approval ownership, pause, stop, resume, and retry without losing identity.
- [x] Fleet and fan-out keep bounded memory, bounded output, and useful per
  worker receipts as concurrency increases.
- [x] Resource views expose resident memory, storage, output caps, and active
  worker counts without inventing unavailable metrics.

### P2 · Prove the quality bar

- [ ] Add repeatable local evals for first-run setup, streaming cancellation,
  approval correctness, recovery, compaction meaning, and 30+ worker runs.
- [x] Keep a competitor matrix focused on local workflow outcomes rather than
  feature count.
- [x] Capture desktop and mobile visual regressions for welcome, chat, approval,
  worker board, timeline, settings, and recovery states.

## Decision rule

Every proposed feature should improve local setup, execution, approval,
recovery, supervision, or resource clarity. Features that primarily add a new
surface or distribution channel wait until the P0 and P1 rows are green.
