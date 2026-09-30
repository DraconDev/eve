# Pi-like coding harness v0

## Scope and architecture

Eve's first coding-harness slice joins existing seams instead of
introducing a second agent runtime:

```text
argv / interactive command registry
              │
              ▼
       ChatSession / exec_turn
              │  OpenAI-compatible SSE + indexed tool deltas
              ▼
  complete ToolCallPlan + text/usage
              │
              ▼
 AgentLoop → approval policy → journal/replay → usage
              │
              ▼
 Registry → ToolCatalog → Supervisor → ToolExecutor
```

The durable `AgentLoop` remains authoritative for turn admission, tool
approval, journaling, replay, and usage. The local web/RPC and headless
`exec` surfaces both submit through `ChatSession`; the web adapter
projects plain view-model data and performs no independent runtime I/O.

## The `coding` loadout

`coding` is a named compatibility profile over the existing ABI-v0
bundle at `dist/loadout/default.json`; it is not a second manifest and
does not change the frozen protocol. Startup preflights the complete
bundle before spawning anything:

- bundle name and ABI are exact (`default`, `v0`);
- all six expected members are present exactly once, with pinned
  versions and matching linked crate names;
- library members are linked first-party crates and have no subprocess
  descriptors;
- subprocess descriptors match their ABI manifests;
- placeholders and plain executable names are validated before lookup;
- sibling binaries are absolute and executable, while git is resolved
  from `EVE_GIT_BINARY` or `PATH`.

The executable half of that was enforced but never asserted. The preflight
refuses a path-shaped name such as `../eve-fs` before any lookup, and that
was covered; the executable bit itself was not, in any fixture anywhere. It
is a quiet failure rather than a loud one — relax the check and a
non-executable file beside the binary passes preflight, the plugin is
registered, and the failure surfaces much later as a supervisor spawn error
with nothing tying it back to the manifest that should never have been
accepted. The two conditions are also independent rather than one check
twice: a directory can carry the executable bit, and a file can lack it, so
both are pinned separately
(`a_sibling_binary_must_be_a_file_with_the_executable_bit`).

Activation is transactional. A registry or supervisor failure removes
already committed plugin IDs in reverse order and shuts down children.
The active catalog is merged with the host shell/edit catalog and is
then used by both the provider schema adapter and the durable executor.
A loadout is authorization, not containment: subprocess tools run with
ambient user authority and are not sandboxed.

## Commands and terminal shell

The canonical taxonomy, palette state model, help metadata, cross-surface
errors, and headless/CLI/web evidence are specified in
`docs/design/pi-command-platform-v0.md`. One typed registry resolves both
`eve` argv and interactive slash input while established leaf parsers keep
ownership of argument tails. The web/RPC and headless projections share
that registry; neither becomes a second dispatcher or I/O path.

`/loadout`, `/tools`, and `/status` sit alongside the established model,
policy, trust, edit, checkpoint, restore, compact, diff, undo, resume, and
help commands. Optional local plugins are inert until explicit lifecycle,
user-allowlist, and startup preconditions pass; enable/disable changes take
effect in the next session because hot reload is not part of v0.

## Provider and tool protocol

The OpenAI-compatible adapter streams text, usage, and tool-call deltas.
Tool deltas are assembled per provider attempt in an indexed map. A
successful attempt is published only when the finish reason is
`tool_calls`, indexes are contiguous, IDs and names are valid, arguments
are bounded JSON objects, and IDs are unique. Partial state is discarded
on every retry. Model-originated calls retain provider call IDs and enter
the same approval gate, supervisor, executor, journal, replay, and usage
paths as user-initiated calls. Destructive loadout operations ask by
default, and `exec` fails rather than hanging on an unresolved `Ask`.
The host `tool/edit` exception used by `/edit` is not inherited by a
model-originated edit: provider-authored `tool/edit` calls are prompted
even when the ordinary policy is `Allow`. Other destructive loadout
operations follow the configured policy, so an explicit headless
`policy.destructive_ask = false` remains an operator choice; an `Ask`
still reaches the interactive seam.

A deliberately unresolved follow-up model turn is outside this first
slice: provider response text and usage are journaled before dispatch,
and each admitted call is represented by the existing durable call
frames. A complete plan still waiting in memory when the process exits
is not recovered in v0; future work can add a pending-plan/follow-up
contract without changing the existing loop or journal ABI.

## Safety boundary

Ordinary tools are YOLO-by-default in a trusted project. Project trust
is an explicit seam for repository-local docs/assets. The executable
default loadout policy pins `tool/shell` to Ask while the ordinary policy
is Allow; configured destructive policy can also cover filesystem and
other classified operations. Command trust/destructive markers explain
that path but never replace it. Subprocess plugins retain ambient user
authority and are not sandboxed. Users should run untrusted plugins or
repositories in a separate container, VM, or equivalent environment.

## Verification and rollout

Offline gates use deterministic loopback OpenAI-compatible fixtures. A
credential-gated, ignored live smoke performs exactly one real request
when explicitly enabled; ordinary CI and credential-free gates never
need network access. The phased roadmap in `docs/roadmap.md` tracks
follow-up model turns, richer provider strategy, recursive project
resources, and broader orchestration while LSP/DAP, remote execution,
hosted distribution, and multi-user fleet operation remain out of scope.
