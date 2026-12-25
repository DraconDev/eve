# MCP adapter v0 (`eve-mcp`)

MCP *client* (never a server) mapping negotiated stdio and
streamable-HTTP tools/resources/prompts into Eve's general plugin
contract: registry `Contribution`s, approval `ToolDescriptor`s,
and a host-driven `call_tool` executor. The adapter holds no
provider and no loop: server→client requests that would reach
provider/loop authority are refused by construction.

## Transports

- **Stdio**: `McpClient::spawn_stdio(absolute_binary, args)`.
  The binary path must be absolute (never resolved via `PATH`);
  spawn is direct (`std::process::Command`, piped stdio, like
  `eve-git`-style not-a-sandbox direct spawn). Unix children start as
  group leaders; shutdown/timeout kills the negative pgid (the
  `eve-bash` pattern), so descendant servers die too.
- **Streamable HTTP**: `McpClient::connect_http(http://…)` over a
  minimal `http://`-only POST client (`https://`, empty hosts and
  IPv6 literals refused, mirroring `eve-provider`). Each request
  is one POST with `Content-Type: application/json`; the reply is
  either a single JSON-RPC message or an SSE stream parsed with
  `eve-provider`'s `SseParser`. A stateful server's
  `Mcp-Session-Id` response header is captured and resent
  verbatim on later requests; nothing else is retained.

Messages are newline-delimited JSON-RPC 2.0 on stdio.
`MAX_MCP_LINE_BYTES = 256 * 1024` per inbound line;
`MAX_RESULT_BYTES = 65536` per call result (call-output budget
parity). The two caps fail differently, and the difference is
observable: past the **line** cap the transport dies, and the client
is poisoned for every later op, because the bytes can no longer be
framed (`stdio_oversize_line_is_protocol_death`); past the **result**
cap only that one call is refused, as `Protocol` naming the actual
size and the limit, and the next call on the same connection is
answered normally — a result too big to pass is a bad result, not a
dead session
(`an_oversize_call_result_is_refused_and_the_session_survives`,
which also pins the accepted side: a result of exactly
`MAX_RESULT_BYTES` is delivered whole, and the refusal is never a
silent truncation).
**HTTP adds a whole-reply cap** of `MAX_MCP_LINE_BYTES + 65536`
bytes, refused as `Protocol` "reply past byte cap". That total is the
bound that keeps the pending-refusal queue finite — the read loop
turns each server→client request in the stream into one queued
refusal line, so an uncapped reply would grow host memory with
request-shaped events. Its own SSE lines cap at 64 KiB
`MAX_SSE_LINE_BYTES`, tighter than the stdio line cap above, so the two
refusals carry different messages
(`an_oversize_http_reply_is_refused_before_any_refusal_queue_grows`,
`an_oversize_http_sse_line_is_protocol_rather_than_a_read_failure`).

## Negotiation

`negotiate(deadline)` sends `initialize` offering protocol
version `2025-03-26` plus a `notifications/initialized`
notification. The server's version must match exactly or
negotiation fails closed with `Negotiate` (naming both
versions). Capabilities are recorded (which of tools/resources/
prompts the server lists) but never broaden the client: calling
an unlisted family is a client-side `Protocol` error before any
bytes move.

## Operations (each takes its own deadline)

`list_tools/list_resources/list_prompts` (first page only: no
cursor chasing in v0; fixtures fit one page),
`call_tool(name, args_json)` (args must parse as a JSON object),
`read_resource(uri)`, `get_prompt(name, args_json)`.

## Mapping into Eve's contract

- `contribution(tool) -> Contribution{Tool, "mcp/<server>/<tool>"}`;
  `descriptor(tool) -> ToolDescriptor` with the server's
  description and a lossy scalar schema map (JSON Schema
  `string/integer/number/boolean` → Eve kinds; required stays
  required; objects/arrays/unions stay accepted-as-`String`
  pass-through because v0 cannot express them). The MCP server
  is the authoritative argument validator; Eve-side approval is
  name-level Allow/Ask/Deny over the mapped name — which is
  exactly what makes permission denial testable: a denied mapped
  tool is never serialized, let alone sent.
- `execute(name, args_json) -> Result<Vec<u8>, McpError>` is the
  host's executor body: plain data in/out, no loop/provider
  handle involved.

## No provider/loop authority through MCP

Inbound server→client requests are answered inline by the read
loop: `ping` → `{"result":{}}`; **everything else**
(`sampling/createMessage`, `roots/*`, `elicitation/*`, …) →
`-32601 method not found`, always, with no callback into the
host. Server notifications (no id) are counted and discarded
under the line cap. There is no sampling bridge, no roots
provider, no elicitation forwarder — such code does not exist
in this crate.
The refusal is escaped, because the method is server-supplied and the
line goes to the wire verbatim: a quote, backslash, or control byte in
a method name used to emit a line that was not JSON, so the peer read
a corrupt frame instead of `-32601`. The "always" above holds for
every method name, not only well-behaved ones
(`a_hostile_method_name_still_yields_a_parseable_refusal`).

## Exactly-once: no replay of non-idempotent calls

Each call's request bytes are written at most once. Any failure
after the write starts — op timeout, child death, EOF, HTTP
close mid-stream — settles the call as `Timeout`/`Transport`
with outcome *unknown* and poisons nothing else, but the call
is never retried and the client never reconnects implicitly: a
fresh `McpClient` (new handshake, new ids) is the only path
back. Timeouts kill stdio children (group kill) and close HTTP
conns; crash death names the exit status/signal when known.

Both branches are counted with the fixture's receipt file, which
records every `tools/call` the server *receives*: the timeout branch
(`stdio_timeout_settles_unknown_and_never_replays`) and the death
branch (`a_server_dying_mid_call_is_never_retried_or_reconnected`,
where the server reads the call, records it, and dies without
answering — the case where a client is most tempted to recover).
Refusals follow the same fresh-POST-each rule and are not covered by
that single-request fixture: `every_sse_server_request_gets_its_own_refusal_post`
puts three server→client requests in one SSE stream and pins one
correlated `-32601` POST per request, naming its own method, in
arrival order. Answering only the first is the regression that
matters here — a peer left waiting on the other two can stall. *What
the receipt cannot see:* a retry aimed at an already-dead pipe, because
it never reaches a server to be counted. It does guard the dangerous
direction — a client that respawned the server and re-sent would append
a second `call` line — which is the reconnect-replay counterexample
this rule exists to prevent.

## Errors

`McpError::{Transport(String), Timeout(String),
Negotiate(String), Protocol(String), Server{code: i64, message:
String}}`. Permission denial is Eve-side (the approval gate
refuses the mapped tool before `execute` runs — proved by the
receipt-file denial test: a `Deny` rule leaves zero `call` lines),
so the adapter defines no denial variant. Every variant names the
transport, the op, and the deadline/status at failure; `Server`
truncates remote messages to 1024 chars (token-cleaned heads, the
`eve-bash` pattern).

Discriminants that matter:

- Empty HTTP reply (closed without a byte) is `Transport`
  (death), never a message.
- 202 Accepted with no result body is `Protocol` (a result was
  promised by the op contract).
- Death *before* any reply is `Transport` (EOF), never a
  half-handshake; a child that dies on
  `notifications/initialized` (after a valid reply) fails
  negotiation with the stderr tail attached.
- Calling an un-offered family (`tools/*` with no `tools` cap)
is `Protocol` without touching the transport.

A tool that ran and reported a failure (`isError: true`) is
`Tool(text)`: a failed call in the tool's own words.

## Arguments the gate cannot name

Protocol v0 knows four scalar kinds, and that stays frozen. The model
reads a server's **own** schema (`render_json`), so it sees allowed words,
lists and objects. Before the gate, `gate_args` turns every list, object
and mixed-kind argument into its JSON text, which the gate checks as a
string. `server_args` turns it back just before the call, and the two are
exact inverses: text that looks like a number stays text.

## Saved servers (`crates/eve-cli/src/servers.rs`)

`tool-servers.json` sits beside `credentials.env` (0600, atomic, changed
under a lock). It holds each server's program, arguments, tool choice and
the projects it is on in.

- Only the user edits it: `eve mcp add|import|on|off|tools|remove`, or
  **Settings → Browser & tool servers**. Nothing in a project's files can
  add a server or turn one on, because starting one runs a program with
  the user's authority. There is no sandbox.
- A saved server is off everywhere until it is turned on for a project
  (exact folder). It then starts with every session there that has a model.
- A server that does not start is a notice, and a line in the model's
  instructions so it can say so. It never stops the session.
- `import` copies a command from Pi's `mcp.json`. An entry with `env` is
  refused, because it may hold passwords.
- A browser server offers its everyday tools by default; `eve mcp tools
  <name> all` offers every one. Tools whose name would pass 64 characters
  on the wire are left out.
- `--sandbox workspace` and `read-only` neither offer nor run any server's
  tools: Eve cannot promise what a separate program does.

## Fixtures & tests (`crates/eve-mcp/tests/mcp.rs`)

Stdio fixture `fixture-mcp <mode> [--receipt <path>]` (argv-driven,
std-only): `good` (echo/fail/slow tools, one resource, one prompt),
`hang`/`slow` (park; `slow` writes a receipt first),
`die-after=N` (serve N replies, read one more line, record it in the
receipt file, then die *without* answering — the next op
deterministically fails as transport
death), `die-on-init` (exit before any reply), `bad-version`,
`garbage`, `oversize` (300 KB line), `probe` (interleaves `ping` +
`sampling/createMessage` + `roots/list` before the `tools/list`
reply and logs the client's answers). HTTP fixtures are
in-process loopback servers (single-JSON, SSE, session-id,
hang, die, 500). HTTP `post()` reads and discards the reply so a
returned `post` rendezvouses with server-side receipt — no
sleep-based synchronization anywhere.
