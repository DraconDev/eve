# Eve coding harness tasklist

Active queue · 20 December 2026 · 14 completed, 1 open

**Product test.** Open a repository, describe a bug, get a verified fix,
inspect what changed and resume the work tomorrow. The operator should be
able to do this with the bundled tools and a configured model, then replace
one component without losing the workflow.

Keep Pi and DeepSeek Harness as references for modularity, omp for a ready
loadout, and OpenCode, Claude Code and Codex for everyday coding workflows.
Use agy and Vibe as prompts to test how much planning helps. The
[loadout plan](../design/plugin-loadout-v0.md) remains authoritative.
The [DeepSeek queue](deepseek-harness-tasklist.md) owns the linked DSH and
META checks. Close linked items only when their original checks pass.

## First milestone — the right work in the right repository

Evidence below uses the working tree based on `f5974305` and the loopback
fixtures in [web-smoke.cjs](../../scripts/web-smoke.cjs) and
[web.rs](../../crates/eve-cli/tests/web.rs).

**H01–H03 verification, 20 December 2026.** All 21 web integration tests
and the full Chromium smoke passed after a locked offline rebuild. Earlier
browser runs hit a provider wait timeout and exposed a delay between the
approval dock and composer state. The browser now shows the waiting state
in the composer in the same render as the approval. The workspace test step of
`scripts/verify.sh` timed out at 600 seconds in `eve-frontend`. The remaining
packages passed in a separate run starting with `eve-frontend`, as did the
earlier packages’ doc tests. Formatting, compilation, Clippy, MSRV, lint
coverage and all 26 negative gate cases passed.

- [x] **H01 · Preserve existing chats.** Profile changes leave the chat
  policy, model and unsent text alone. **Apply policy to this chat** shows
  the transition and requires an idle chat with the expected policy.
  `runApprovalSmoke` observed zero policy or model writes during profile
  operations, including creation during a held approval and on an idle
  Deny chat. Reload preserved the draft and selection. The explicit action
  made one policy write. `web_policy_route_switches_to_yolo_and_unblocks_pending_approval`
  also rejects a stale idle action while preserving deliberate approval.
  This guard covers runs owned by the current web host.
- [x] **H02 · Resolve the actual launch settings.** The picker and host use
  explicit selection, project default, profile preference, then the sole
  configured provider. Existing chats skip profile fallback.
  `runMultiProviderGeminiSmoke` matched the badge to the loopback request
  and journal after changing projects and reloading.
  `web_models_route_selection_and_multi_provider_gemini_routing` rejected
  an unconfigured provider before directory creation. Local checks cannot
  verify remote model access or credential acceptance.
- [x] **H03 · Make the destination recoverable.** The composer shows the
  folder, policy and model. The hub offers **New chat here** where supported.
  `runFolderSmoke` renamed Beta, reloaded, checked disabled input and send,
  restored Beta and retried. Both Alpha and Beta drafts survived with zero
  launches or new journals. Drafts live in the tab. Missing folders are
  detected on workspace refresh or a host refusal, without a file watcher.
- [x] **H04 · Record who ran each turn.** Snapshot the native agent, profile
  ID, project, effective model, policy, tool set and journal range. Record
  later policy changes separately. **Check** Run two turns with different
  models, reload, then switch profiles. Each turn shows its own facts.
  Legacy records with missing fields show unknown. No credentials in receipts.
- [x] **H05 · Prove the bundled coding loop.** Extend the
  [existing browser fixture](../../scripts/web-smoke.cjs) and Rust integration
  tests. A fresh profile reads two files, edits one, fails a check, takes
  a correction, fixes the second and reruns the check. **Check** Restart
  between failure and correction. Compare actual files, Git index, exit codes
  and journal evidence. Repeat the core journey in the terminal. No plugin
  installation, external agent, real credentials or paid request.

**Milestone exit.** A fresh operator can explain where the fix ran, under
which permissions, what failed, what passed and which changes remain.

## Second milestone — Draft and direct work

Draft lets the operator review and edit a proposed change before execution. Unsent composer text is a
separate draft. Tool policy is a separate setting. Keep direct coding as
the shipping default while testing Draft as the default in a trial profile.
[Antigravity CLI modes](https://antigravity.google/docs/cli/modes/) describe
optional planning. [Vibe agents](https://docs.mistral.ai/vibe/code/cli/agents)
separate agent choice from approval policy. Neither source establishes a
performance ranking or a shared Draft default.

- [x] **H06 · Draft the work.** Draft produces an editable goal, assumptions,
  likely files, ordered steps and verification commands. Enforce a host-side
  catalog of approved inspection tools only. **Check** A model requesting a
  write, shell, worker or undeclared plugin during Draft gets a recorded
  refusal, including under YOLO. Project files and Git index stay unchanged.
  Subprocesses still have ambient user authority.
  *Revised 20 December 2026: the composer no longer offers a Work/Draft
  selector. The host-side draft contract is unchanged and still asserted by
  `harness_draft_refuses_mutation_even_under_yolo`; a draft is submitted as a
  `Draft:` prompt rather than chosen from a dock control.*
- [x] **H07 · Turn a proposal into work.** Save revisions locally. Let the
  operator edit, discard, run or promote selected steps to the optional
  board (META-001). Bind execution to the reviewed revision and destination.
  **Check** Recover after restart, refuse stale or duplicate starts, and
  preserve normal tool approvals. A direct one-line fix needs no plan.
  *Revised 20 December 2026: the composer no longer shows a Review proposal
  control. Revision binding, destination checks, stale-revision and
  duplicate-claim refusal remain enforced by the harness route and covered by
  the web integration suite; the browser affordance was removed as clutter.*
- [x] **H08 · Keep typing during execution.** Bring the
  [terminal queue](pi-gap-tasklist.md) to the browser. Distinguish steer,
  queue next and stop. **Check** Enter with text never stops a run. Recall,
  edit and cancel queued text. A reload or interrupted run cannot lose a
  message or send it twice.
- [x] **H09 · Decide the default from evidence.** Compare Draft-first
  and direct work on the same small fix, ambiguous bug, multi-file refactor
  and investigation. Hold starting tree, model, tools, policy and budget
  constant. **Check** Publish per-task verified successes, unintended edits,
  corrections, time to first useful result, total time and reported tokens.
  Separate deterministic fixture results from model-quality trials. Keep the
  default unchanged unless the evidence supports a switch.

## Third milestone — review and recovery

- [x] **H10 · Attribute changes honestly** (DSH-006, DSH-008). Extend
  bounded write receipts beyond edit. Separate verified tool writes,
  operator changes and unknown effects. **Check** Concurrent changes to the
  same file never become a wholly Eve-authored diff. Reopen after restart.
- [x] **H11 · Review and safely reverse changes** (DSH-007). Show per-turn
  hunks, files and test results together. Distinguish applying a proposal
  from undoing an applied edit. **Check** Refuse stale content, preserve
  unrelated staged and unstaged work and record the result of each action.
- [x] **H12 · Resume long work with evidence** (DSH-013, DSH-014, META-002).
  Show goal, owner, outstanding approval, last successful check and next
  action. **Check** Interrupt a worker during a write, restart the supervisor
  and reconcile actual effects before retry. Never infer success from exit
  alone or resume a stale process ID.

## Fourth milestone — modular defaults and the command center

- [x] **H13 · Make the bundled loadout replaceable** (DSH-010). Show active
  tools, owner, origin, grants and unavailable reasons. **Check** Replace a
  bundled tool with an explicit local conformance fixture, repeat H05, then
  roll back. A broken optional plugin leaves the base workflow usable.
- [x] **H14 · Resolve the agent inventory contract.** The
  [inventory](../design/agent-control-plane-v0.md) describes PATH discovery and
  [the adapter contract](../design/web-external-cli-adapters-v0.md) requires
  opt-in. [The implementation](../../crates/eve-cli/src/web_state.rs) used to
  answer with file existence alone, so a detected candidate read as launchable;
  it now separates discovery from executable validation and says which it has
  ("File found without executable permission", "Detected only. No launch
  permission."). **Check** Separate discovery, executable validation,
  registration and launch permission. Test a non-executable file, a missing
  binary and a disabled profile. Inventory never runs a candidate.
- [x] **H15 · Supervise one external adapter.** Start with the inert fixture
  adapter (not a real provider CLI) behind one explicitly registered manifest.
  Display profile, working tree, native permissions and supported controls.
  **Check** Bound output, stop and reap the child, recover after host loss and
  label unverifiable effects unknown. Repeat before enabling additional CLIs.
  Browser accounts and AI Studio require a separate consent and session design.

  **21 December 2026.** [Linux inert fixture](../design/web-external-cli-adapters-v0.md#linux-inert-fixture)
  in Extensions. `web_fixture_requires_registration_caps_output_and_fences_stop_after_host_loss`
  covers the opt-in manifest, stale handles, bounded capture, resize, stop,
  reaping and unknown state after a lost host. Chromium exercised the visible
  warning and controls. No provider CLI is enabled.

**Composer simplification, 20 December 2026.** The dock is now one row:
active-folder switch, attachments, Steer, Queue next and Settings live in the
composer's plus menu, and a status line appears inside that row only when it
has something to say. The Working-folder band, the policy badge, the
Work/Draft select and the Review proposal control are gone from the composer
(the host-side contracts behind the last two are unchanged and still tested).
Every per-message action moved into a single `⋯` menu — Copy, Preview, Save
excerpt, New chat from reply, Branch here, Retry prompt and Tree to go back —
so a reply no longer costs an action row. Speaker identity is colour: the teal
square and edge mark a prompt, the blue ones a reply, and the repeated
"You"/"Eve" labels are removed while `aria-label` keeps both audible.
Evidence: `web_composer_is_one_row_and_message_actions_share_one_menu` asserts
the shipped `index.html`, `app.js` and `style.css` bytes carry no folder band,
policy badge, draft select, proposal control or action strip, and that the
status span sits inside the composer form (`crates/eve-cli/tests/web.rs`).
The layout was observed in headless Chromium against a demo workspace: the dock
held only `jump-bottom, approval, queued, composer, suggestions`, each message
rendered one `⋯`, the assistant menu listed all seven actions, an outside click
closed it, "Tree · go back" marked the parent prompt, the plus menu listed the
folder path and opened the hub, and both 1440×900 and 390×844 had no horizontal
overflow. `scripts/web-smoke.cjs` was updated to the same selectors; it was not
executed here because this host has no Playwright install.

**H04-H14 implementation evidence, 20 December 2026.** Native turn provider facts, profile, policy, tools, project and mode are journaled under `eve/harness-v0`. Draft mode refuses every tool except bundled `fs/read` and `fs/list`, including under YOLO. Reviewed proposals are revision-bound, destination-bound and single-claim. The browser queue survives reload and distinguishes steer, queue and stop. Verified `fs/write` receipts now feed the existing conditional recovery path. Board recovery exposes unknown effects before resume. The bundled loadout validates ABI, paths, executability, manifests and supervised children before activation. Agent inventory separates discovery, executable validation, registration and launch permission. Focused web tests pass 24/24, and Chromium smoke passes. H09 has a deterministic comparison fixture. Direct work remains the default because the fixture measures workflow correctness, while model-quality ranking requires controlled provider trials and was not inferred. H15 remains deliberately open because the external adapter design requires an explicit PTY, authority warning, registration and lifecycle contract before launch. Eve still does not start external CLIs.

## Completion rules

Keep protocol v0 frozen. Add conformance coverage with each behavior.
Record the revision, focused test, failure case and remaining limits beside
each completed item. Run `bash scripts/verify.sh` and
`bash scripts/test-gates.sh`. Rebuild the CLI with locked offline Cargo and
run the Chromium smoke for web changes. A timeout stays recorded as a timeout.
