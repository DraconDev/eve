# Safety posture: YOLO by default, one gate, loud boundary (Unit 9)

Eve is Pi-leaning YOLO: tools run without prompts under the Allow
default, and the approval seam (`ApprovalPolicy`, allow/ask/deny
plus per-tool pins) stays intact so gates turn on via config
without forking core. Exactly one gate ships on by default, one
trust interaction asks, and the container boundary is stated in
the product, not just the docs.

## What ships

- **Default-permissive execution.** Fresh sessions run tools
  without prompts. `/policy allow|ask|deny` switches the default
  mid-session and persists per session root.
- **Destructive-ask gate (`policy.destructive_ask`, default
  `true`).** `tool/shell` stays Ask while the default is Allow:
  arbitrary commands are the destructive vector no static list
  can enumerate. The grant caches per session (and survives
  restarts via persisted session approvals), so the cost is one
  `y` per session. `/policy allow` cannot relax it by accident —
  only the flag releases it; `/policy deny` owns every tool, pin
  included. `/edit` is not pinned: it already previews a diff
  before dispatch and runs inside the sandbox ladder.
- **Project trust (`ask`/`always`/`never`).** The first open of a
  project is undecided: foreign docs (`AGENTS.md`, `CLAUDE.md`)
  still load, and the session says so with a `/trust` hint.
  `/trust always` records comfort, `/trust never` drops foreign
  docs immediately and keeps them out of refreshes, `/trust
  forget` restores the undecided load. Decisions persist per
  canonical project path in `$HOME/.config/eve/trust`
  (`EVE_TRUST_FILE` override), a decisions-only file created
  0600 and written atomically — aligned with
  `docs/design/config-secrets-v0.md` (no secrets in it, same
  file discipline as credentials).
- **Startup posture line.** Every open prints one system line:
  what prompts, the project's trust standing, and the boundary:
  `Eve is not a sandbox — run untrusted repos in a container`.
- **Sandbox ladder unchanged.** `--sandbox off|workspace|read-only`
  keeps its fail-closed semantics (`docs/design/exec-sandbox-v0.md`);
  it confines the session's own tools, never plugins.

## What Eve does not provide

- No sandboxing of subprocess plugins: they run with ambient
  user authority (see `docs/design/eve-architecture.md`, v1
  enforcement posture). Conformance is a wire audit, not a
  security audit (`docs/community/plugin-guide.md`).
- An Ask-ruled tool with no approver (model-initiated calls in a
  live session) denies instead of prompting (`DeniedHeadless`):
  the prompt UI serves typed commands; background calls fail
  closed until one typed `!` grants the session.
- `eve exec` releases the shell pin for the run: the invoking
  command line authorizes what no human is present to approve,
  and sandbox scoping still refuses first (read-only stays
  refused, workspace stays contained).
- Trust is a prompt-injection speed bump, not containment: a
  trusted project's docs still become context, and context can
  still mislead. Untrusted repos belong in a container or VM.

## Negative fixtures

- Trust matrix (`ask`/`always`/`never` + forget) and the
  destructive on/off/persisted-grant behavior are pinned in
  `crates/eve-cli/src/session.rs` tests and
  `crates/eve-config/tests/trust.rs`.
- A torn trust store or user config fails closed (undecided /
  prompts on) with a one-line notice — never a refusal to start,
  never a silent grant.
