# Eve external CLI adapter design v0

The Linux inert fixture is available for local testing. Controlling external coding CLIs (Pi, Codex CLI,
Claude Code, OpenCode, Agy) is excluded from local `eve web` v0
(`docs/design/web-companion-v0.md`) and requires all contracts below before any
provider CLI can ship.

## Core rule

**External CLI adapters are strictly opt-in and can never silently gain
authority.**

Eve's native runtime (`ChatSession`, `AgentLoop`, ABI-v0 plugins) records every
prompt, tool call, approval, spend figure, and edit recovery receipt in its
durable journal. External agent CLIs have their own tool loops, permission
models, config files, and terminal UIs. Wrapping one inside `eve web` without an
explicit adapter boundary would turn an interactive child process into an
unbounded privilege-escalation and terminal-injection path.

## 1. Explicit opt-in and registration

- **No silent discovery:** `eve web` never probes `$PATH` to expose external
  CLIs automatically, and never falls back to another agent CLI when a native
  provider is unconfigured.
- **Declared adapter manifest:** each adapter must be explicitly registered by
  the operator with its exact executable path, supported version range, declared
  capabilities, and non-Eve authority warnings.
- **Clear UI separation:** sessions backed by an external CLI adapter are
  visibly labeled with the adapter name (e.g. `Adapter · codex`) and never
  masquerade as native Eve `ChatSession` journals with `/recover` or spend
  admission guarantees.

## 2. PTY ownership and lifecycle

- **Dedicated PTY pair:** the host allocates one isolated PTY (`openpty` /
  process group) owned by a bounded supervisor task — never sharing `eve web`'s
  controlling terminal.
- **Bounded capture:** raw PTY output is drained into bounded ring buffers
  (never unbounded memory growth), with explicit resize (`TIOCSWINSZ`)
  handling and idle/wall-clock limits.
- **Clean teardown:** closing a session or stopping the server reaps the adapter
  process group so orphaned background agent processes cannot outlive the run.

## 3. Output normalization and DOM safety

- **No raw terminal escape pass-through:** ANSI cursor control, OSC sequences,
  and raw terminal frames are stripped or parsed server-side into structured,
  plain-text transcript chunks.
- **Projection over `eve/session-events-v0`:** normalized adapter output,
  prompts sent to the PTY, exit statuses, and explicit adapter warnings are
  recorded as typed, bounded events rather than arbitrary HTML or raw ANSI blobs.
- **Honest fidelity:** when an external CLI renders a full-screen TUI or
  unparseable progress animation, the normalizer emits plain bounded snapshots
  or status updates instead of claiming structured tool-call parity.

## 4. Cancellation

- **Process-group interrupt:** clicking Stop sends `SIGINT` to the adapter's
  process group, waits a bounded grace period, and escalates to `SIGTERM` /
  `SIGKILL` if the child does not exit.
- **Durable cancellation record:** cancellation records an explicit interrupted
  status with unknown side-effects warning, matching Eve's native shell
  cancellation honesty (`docs/design/plain-cli-v0.md`).

## 5. Authority boundaries and capability warnings

Before launching an external CLI adapter — and persistently in the session
header — the browser MUST display a clear capability warning stating which Eve
guarantees do **not** apply:

- **Tool policy & deny-list:** Eve's `/policy ask`, `policy.deny_tools`, and
  `--sandbox read-only|workspace` do NOT govern tools executed internally by
  Pi, Codex CLI, Claude Code, OpenCode, or Agy unless that CLI natively enforces
  its own equivalent and the adapter configures it explicitly.
- **No implicit credential sharing:** Eve does not export its own `credentials.env`
  entries into an external CLI's environment unless explicitly configured by the
  operator for that adapter.
- **No selective `/recover` or spend caps:** edits performed inside an
  external CLI bypass Eve's `fs/edit` recovery receipts and `--max-budget-usd`
  admission accounting.
- **Approval separation:** if an external CLI prompts on its PTY for permission,
  that prompt is surfaced only as an explicit adapter PTY interaction — never
  confused with Eve's native `eve/run-fact-v0` approval gate.


## Linux inert fixture

To opt in for one web host, set `EVE_INERT_ADAPTER_MANIFEST` to the absolute
path of [the fixture manifest](../../dist/web/inert-pty-v0.json). The file
must match the embedded bytes. Leave the variable unset for ordinary use.
Open Settings → Extensions to see the profile, working directory and
authority warning. Registration alone never starts a process.

Start runs only the current executable through `/proc/self/exe` with a
fixed internal argument, empty environment, dedicated PTY and process
group. The fixture prints a fixed ASCII test pattern and waits for the
terminal to close. No provider, arbitrary program, prompt input or shell
is available. The host keeps the first 4096 printable bytes and line feeds,
marks truncation, and continues draining. Resize and Stop require the
current run identity. Stop signals the group, escalates if necessary and
waits for the child. A run times out at 30 seconds idle or 60 seconds
elapsed. Closing the tab leaves the host to enforce those limits.

The latest intent and terminal snapshot live in the per-project web
state directory. Unfinished intent without the original live handle is
reported as unknown. A new host never recovers a PID or assumes authority
over that process. The fixture has no descendants and exits on PTY loss.
These snapshots are separate from native chat events. General terminal
normalization, external approval protocols and durable provider transcripts
remain requirements before any provider CLI integration.
