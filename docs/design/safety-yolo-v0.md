# Safety posture: YOLO by default, one runtime gate, loud boundary (Unit 9)

Eve is Pi-leaning YOLO: tools run without prompts under the Allow
default, and the approval seam (`ApprovalPolicy`, allow/ask/deny
plus per-tool pins) stays intact so gates turn on via config
without forking core. One built-in destructive classification gate
ships on by default, one trust interaction asks, and the container
boundary is stated in
the product, not just the docs. Command trust/destructive labels in
`docs/design/pi-command-platform-v0.md` are discoverability metadata;
this executable policy remains authoritative.

## What ships

- **Default-permissive execution.** Fresh sessions run tools
  without prompts. `/policy allow|ask|deny` switches the default
  mid-session and persists per session root.
- **Destructive-ask gate (`policy.destructive_ask`, default
  `true`).** While the default is Allow, `tool/shell`, `fs/edit`,
  `fs/write`, and `bash/run` stay Ask. `tool/shell` covers the
  arbitrary-command vector; the other three are the executable
  destructive set used by the current loadout. Since EVE-85 the
  pinned set is classified by wire-name shape
  (`eve_plugin_api::approval::destructive_class`): every skill
  tool is execution, write/edit/delete-style methods are
  mutation, fetch/post-style methods are network, and any
  catalog name in those classes pins alongside the static four —
  so dynamic catalogs (skills, local plugins, future ABI
  methods) are covered without a host list to drift. Read-only
  names never pin, and classification is a prompt, not a sandbox
  claim: a catalog entry that hides its effect behind a
  read-only verb is lying, and the gate cannot see through it.
  Grants cache per
  session and survive restarts through persisted approvals, so the
  cost is one `y` per classified operation until the session grant
  applies. `/policy allow` cannot relax this by accident — only
  the flag releases it (`destructive_gate_asks_once_then_caches` types
  `/policy allow` and requires the four tools to stay Ask).
  **Precedence, stated as the code actually implements it:** a per-tool
  rule beats the default in *both* directions, so a `Deny` default does
  **not** override a per-tool `Allow` pin
  (`a_per_tool_rule_beats_a_deny_default_in_both_directions`, which pins
  the tightening direction the older fixtures never covered). *This
  corrects an earlier draft of this document*, which said `/policy
  deny` "owns every tool, pin included" — the policy object does not
  implement that, and the two directions are easy to confuse. It is not
  reachable from the product today: there is no CLI setter for per-tool
  rules, so pins are host configuration only. Anyone adding that setter
  must decide the precedence deliberately rather than inherit this one.
  `/edit` is not one of those four names: it previews a
  diff, remains user-invoked, and model-originated `tool/edit` calls
  are forced through the explicit approval seam.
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
  it confines the session's own supported tools, never subprocess
  plugins.

## What Eve does not provide

- No sandboxing of subprocess plugins: they run with ambient
  user authority and are not sandboxed (see
  `docs/design/eve-architecture.md`, v1 enforcement posture).
  Conformance is a wire audit, not a security audit
  (`docs/community/plugin-guide.md`).
- Project trust and local-plugin allowlisting are separate decisions.
  Trust covers repository-local content; the user allowlist decides
  whether an installed subprocess copy may start. Neither contains it.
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

- Trust matrix (`ask`/`always`/`never` + forget) is pinned by
  `project_trust_matrix` and the eve-config trust fixtures; the
  destructive gate's on/off matrix and its persisted grants by
  `destructive_flag_matrix` and `destructive_gate_asks_once_then_caches`;
  the policy default's persistence by `policy_default_survives_reopen`;
  and the precedence itself by
  `a_per_tool_rule_beats_a_deny_default_in_both_directions`. A decision
  that *persists* also governs later refreshes: a foreign doc the repo
  edits afterwards stays out, one it invents afterwards never enters,
  and the first-party doc keeps reloading
  (`distrust_keeps_edited_and_new_foreign_docs_out_across_refreshes`).
  A decision that *cannot be written* — a full disk, a read-only home —
  is not a contract failure: it is the undecided answer, and the session
  must say `project trust unchecked` rather than pretend. That fixture
  therefore requires either a persisted `never` with the foreign docs
  out, or an announced undecided — never a grant.
- A torn trust store or user config fails closed (undecided /
  prompts on) with a one-line notice — **never a refusal to start,
  never a silent grant**
  (`a_torn_trust_store_fails_closed_without_refusing_to_start`, driven by
  the real shape an interrupted write leaves: a complete line plus a final
  one cut mid-key). All three halves are asserted, and the two failure
  directions are opposite: treating the unreadable store as an error
  would refuse to start, and treating it as "no distrust recorded" is
  how a repo ends up trusted by accident. The store crate's own fixtures
  cover a malformed value and a missing `=`
  (`trust_rejects_malformed_lines`); the session-level fail-closed
  behaviour had none.
  The store itself is owner-only and written atomically
  (`trust_store_is_owner_only_and_atomic`), decisions round-trip and
  forget (`trust_round_trips_and_forgets`), keys are canonical paths
  (`trust_keys_canonicalize`), and the file location has an env
  override (`trust_path_env_override`).
