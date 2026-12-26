# Provider matrix + TLS (EVE-54)

One transport, one auth shape, per-vendor wire shaping. Every
provider rides the same TCP+TLS socket and the same credential
plumbing (one key per provider from the 0600 store, touching only
header bytes at send time, redacted everywhere else). What differs
is the wire shape, selected by provider name at `login`/`models`/
chat time (`eve_provider::shape_for_provider`).

## Shapes

| Provider | Shape | Auth | Chat | Models |
| --- | --- | --- | --- | --- |
| OpenAI | OpenAi | `Authorization: Bearer` | `POST {p}/chat/completions`, `stream:true` | `GET {p}/models`, `data[].id` |
| DeepSeek | OpenAi | Bearer | same (`{p}` = `/v1`) | same |
| xAI Grok (`xai`, `grok`) | OpenAi | Bearer | same (`{p}` = `/v1`) | same |
| Groq, Mistral, Cerebras, Fireworks, Together, OpenRouter, Moonshot/Kimi, MiniMax, Qwen, ZAI, NVIDIA NIM | OpenAi | Bearer | same (each vendor's `{p}`, see Default endpoints) | same |
| Ollama, LM Studio, llama.cpp | OpenAi | Bearer (dummy key accepted) | same (loopback `{p}`) | same |
| Anthropic | Anthropic | `x-api-key` + `anthropic-version: 2023-06-01` | `POST {p}/v1/messages`, `max_tokens` (see below), `stream:true` | `GET {p}/v1/models`, `data[].id` |
| MiniMax Token Plan (`minimax-coding-plan`) | Anthropic | `x-api-key` (key bridged read-only from the local harness auth file) | `POST {p}/v1/messages` (`{p}` = `/anthropic`), `stream:true` | `GET {p}/v1/models`, `data[].id` |
| Gemini (`gemini`, `google`) | Gemini | `x-goog-api-key` | `POST {p}/v1beta/models/{model}:streamGenerateContent?alt=sse` | `GET {p}/v1beta/models`, `models[].name` (`models/` stripped) |
| anything else | OpenAi | Bearer | OpenAI-compatible custom endpoint | `data[].id` |

Unknown names fall back to the OpenAI-compatible shape (custom
endpoints and proxies), never an error — the wire disagrees
loudly if the guess is wrong.

## Request shaping notes

- Anthropic: `system` role messages fold into the top-level
  `system` string; `user`/`assistant` roles pass through; at
  least one non-system message is required. `max_tokens` is
  32000 for Claude 3.7 and later, 4096 for earlier Claude models, and
  16384 for other models that speak this shape, or the model's own
  published cap when Eve ships one. Claude 4.6 and later get
  `thinking: {type: "adaptive"}` with `output_config: {effort}` for a
  thinking level, since most of them refuse a token budget; earlier ones
  get `budget_tokens`. Claude requests also carry a top-level
  `cache_control`, so each round of a task reuses what the last one
  already sent
  (`current_claude_models_get_effort_long_replies_and_caching`).
  A reply that reasoned and then called a tool is sent back word for
  word, because its reasoning is signed
  (`claude_reasoning_is_sent_back_unchanged_with_the_tool_result`).
- OpenAI shape: an endpoint that streams reasoning beside the answer
  (`reasoning_content`, `reasoning` or `reasoning_text`) gets it back in
  the same field with the tool results of the same task, up to 256 KiB a
  round. It is never shown or journaled, a new message starts without
  it, and a task that runs out of room loses old reasoning before any
  tool output
  (`chat_completions_reasoning_goes_back_with_the_tool_result`).
- **Tool messages are not mapped to plain `user` text.** Correlated
  tool history renders as native blocks: assistant calls become
  `tool_use`, tool results become `tool_result`. `validate_tool_history`
  runs before the message loop and refuses any tool message whose
  call no immediately preceding assistant turn announced, so an
  orphan result never reaches the model as if the user had typed
  it (`anthropic_tool_history_is_correlated_not_mapped_to_user`,
  `non_openai_shapes_render_correlated_tool_history`). Gemini
  shares the guard and renders `functionCall`/`functionResponse`.
  The same fixture pins that a system-only request is refused: a
  request with zero messages is the degenerate case and cannot
  tell "at least one non-system message" apart from "at least
  one message".
- Image parts ride user messages only, in each shape's own
  vocabulary: OpenAI `{"type":"image_url","image_url":{"url":
  "data:<mime>;base64,<data>"}}`, Anthropic `{"type":"image",
  "source":{"type":"base64","media_type":…,"data":…}}`, Gemini
  `{"inline_data":{"mime_type":…,"data":…}}`. Media allowlist is
  `png`/`jpeg`/`gif`/`webp`, matched by extension at the mention
  and re-checked at the wire; payloads must be base64 text. A
  model outside the `image_supported` family table that Pi's
  `models.json` does not list as taking images — or an unknown
  id — refuses before any byte is sent, and a request
  without images renders byte-identical bodies to before
  (`image_parts_render_per_shape_and_incapable_models_refuse`).
- Gemini: roles map `user`→`user`, `assistant`→`model`;
  `system` messages become `system_instruction`. The model id is
  path-embedded and validated to `[A-Za-z0-9._-]` (≤128 chars)
  so it can never escape the path
  (`gemini_model_id_is_validated_to_the_documented_charset_and_cap`).
  Both ends of that cap are inclusive and the whole class is
  measured: 128 bytes is accepted, 129 is a `Protocol` refusal, an
  empty id is refused, and every character outside the class is
  refused — not just `/` and `.`. The class is a *character* filter,
  not a traversal filter: `.` is in it, so `..` is a legal id. What
  makes that safe is the suffix, not the class — the interpolated
  segment is `..:streamGenerateContent?alt=sse`, never a bare `..`,
  so it cannot name the parent directory. Reading "can never escape
  the path" as "dots are rejected" is wrong about the first half.
- Tool calling is live on all three shapes. Anthropic
  `input_json` deltas and Gemini `functionCall` parts are parsed
  into tool-call deltas, the schemas are rendered in the request,
  and the streamed calls are executed — the request-shaping notes
  below describe the native blocks each shape gets.

## SSE dialects and terminal conditions

`ProviderError::Refused` is the shipped answer to "the provider
blocked this, the wire is fine": every documented safety,
recitation, or content-filter finish reason maps to it, with the
provider's own token carried along, and it renders as
`provider refused or filtered the answer: <token>` rather than
`provider protocol: …`. An *undocumented* finish reason stays
`Protocol` — a peer that sends a reason no vendor documents is a
protocol violation, not a safety verdict. `retryable` declines to
retry a `Refused` exactly as it declines a `Protocol` (repeating
a blocked request gets the same verdict), so the retry loop is
unchanged; what the operator and the journal see is not. Pinned
by `documented_blocked_finish_reasons_are_refused_not_protocol`,
`undocumented_finish_reasons_stay_protocol`,
`refused_displays_as_a_content_verdict_not_wire_corruption`, and
`a_filtered_finish_reason_is_refused_not_protocol_and_is_not_retried`.

- OpenAI-family: `data:` JSON (`delta.content`,
  `finish_reason`, `usage`), `data: [DONE]` ends the turn;
  `event:`/`id:`/`retry:` lines ignored. `finish_reason`:
  `stop`→`Stop`, `length`→`Length`, `tool_calls`→`ToolCalls`,
  `content_filter`→`Refused`, anything *undocumented*
  →`Protocol`. `prompt_tokens` counts cached input, so
  `prompt_tokens_details.cached_tokens` (or DeepSeek's
  `prompt_cache_hit_tokens`) moves out of it into
  `Usage::cache_read_tokens`, held to the prompt it belongs to
  (`chat_completions_cached_tokens_leave_the_fresh_count`).
- Anthropic: typed events dispatched on the last `event:`
  value — `message_start` (carries `message.usage.input_tokens`
  and the prompt-cache fields `cache_creation_input_tokens` /
  `cache_read_input_tokens`; `input_tokens` alone is
  `Usage::prompt_tokens`, and the cache fields land in
  `Usage::cache_read_tokens` / `Usage::cache_write_tokens` —
  a cache read is reported as cache, not as fresh prompt input;
  Claude's cache is billed at its own published rates, see
  `docs/design/usage-ledger-v0.md`),
  `content_block_delta` (`text_delta.text` → text),
  `message_delta` (`stop_reason`: `end_turn`/`stop_sequence`→
  `Stop`, `max_tokens`/`model_context_window_exceeded`→`Length`, `tool_use`→`ToolCalls`;
  `refusal`/`pause_turn`→`Refused`; anything *undocumented*
  →`Protocol`; `usage.output_tokens` → `Usage::completion_tokens`),
  `message_stop` ends the turn (cancel wins ties, matching
  `[DONE]`). `Usage::total_tokens` stays 0, never recomputed
  (`anthropic_usage_total_stays_zero_and_is_never_recomputed`):
  the Messages API reports no total, and synthesizing
  `prompt + completion` would double-count when the turn loop
  sums `total_tokens` into session totals.

  The Anthropic wire splits the prompt/completion counters
  across two events: `input_tokens` (plus cache fields) on
  `message_start.message.usage`, and `output_tokens` on
  `message_delta.usage`. Reading `input_tokens` only from
  `message_start` and `output_tokens` only from `message_delta`
  matches the real wire; reading `input_tokens` from
  `message_delta` would either decode as 0 (the live API never
  puts it there) or double-count the prompt side. The contrast
  with OpenAI is the same per-dialect decision:
  `input_tokens: 3, output_tokens: 5` from the Anthropic
  `message_start` + `message_delta` pair yields
  `prompt_tokens: 3, completion_tokens: 5, total_tokens: 0`,
  and the same 3/5 on the OpenAI wire with a reported total
  yields `prompt_tokens: 3, completion_tokens: 5,
  total_tokens: 8`; both are asserted side by side in
  `anthropic_usage_total_stays_zero_and_is_never_recomputed`.
  That matters because turn accounting sums `total_tokens`
  into session totals, so a dialect that reports no total must
  not be silently summed. `Usage::total_tokens` is the
  *provider-reported* total by contract, never a derived one.
- Gemini: `data:` JSON (`candidates[0].content.parts[].text`;
  `finishReason`: `STOP`→`Stop`, `MAX_TOKENS`→`Length`,
  `SAFETY`/`RECITATION`/`MALFORMED_FUNCTION_CALL`/
  `TOO_MANY_TOOL_CALLS`/`IMAGE_SAFETY`→`Refused`, anything
  *undocumented* →`Protocol`; `usageMetadata` maps directly). No
  terminal marker: close after the finish reason ends the turn
  (exact-length and close-delimited tails both honor this);
  close without a finish reason is `Transport` truncation.

## Default endpoints

`eve login <provider>` without a base URL stores no URL; `eve
models` and chat fall back to the table below
(`eve_provider::default_base_url`, pinned by
`default_base_urls_are_documented_https`). Fixtures and custom
endpoints override with an explicit `http(s)://` URL. Vendors
with no single default (Azure OpenAI is resource-specific,
GitHub Copilot needs OAuth) stay `None`: login requires the
URL and says so.

| Provider login name(s) | Default endpoint | Env key |
| --- | --- | --- |
| `openai` | `https://api.openai.com/v1` | `EVE_PROVIDER_OPENAI_API_KEY` |
| `anthropic` | `https://api.anthropic.com` | `EVE_PROVIDER_ANTHROPIC_API_KEY` |
| `deepseek` | `https://api.deepseek.com/v1` | `EVE_PROVIDER_DEEPSEEK_API_KEY` |
| `xai`, `grok` | `https://api.x.ai/v1` | `EVE_PROVIDER_XAI_API_KEY` |
| `gemini`, `google` | `https://generativelanguage.googleapis.com` | `EVE_PROVIDER_GEMINI_API_KEY` |
| `groq` | `https://api.groq.com/openai/v1` | `EVE_PROVIDER_GROQ_API_KEY` |
| `mistral` | `https://api.mistral.ai/v1` | `EVE_PROVIDER_MISTRAL_API_KEY` |
| `cerebras` | `https://api.cerebras.ai/v1` | `EVE_PROVIDER_CEREBRAS_API_KEY` |
| `fireworks` | `https://api.fireworks.ai/inference/v1` | `EVE_PROVIDER_FIREWORKS_API_KEY` |
| `together`, `togetherai` | `https://api.together.xyz/v1` | `EVE_PROVIDER_TOGETHER_API_KEY` |
| `openrouter` | `https://openrouter.ai/api/v1` | `EVE_PROVIDER_OPENROUTER_API_KEY` |
| `opencode-go` | `https://opencode.ai/inference/go/openai/v1` | read-only from `~/.local/share/opencode/auth.json`, overridable with `EVE_PROVIDER_OPENCODE_GO_API_KEY` |
| `minimax-coding-plan` | `https://api.minimax.io/anthropic` (Anthropic shape) | read-only from the OpenCode `minimax-coding-plan.key`, overridable with `EVE_PROVIDER_MINIMAX_CODING_PLAN_API_KEY` |
| `moonshot`, `kimi` | `https://api.moonshot.ai/v1` | `EVE_PROVIDER_MOONSHOT_API_KEY` |
| `minimax` | `https://api.minimax.io/v1` | `EVE_PROVIDER_MINIMAX_API_KEY` |
| `qwen` (+ `alibaba`, `dashscope`) | `https://dashscope-intl.aliyuncs.com/compatible-mode/v1` | `EVE_PROVIDER_QWEN_API_KEY` |
| `zai` (+ `zhipu`, `bigmodel`) | `https://api.z.ai/api/paas/v4` | `EVE_PROVIDER_ZAI_API_KEY` |
| `nvidia`, `nim` | `https://integrate.api.nvidia.com/v1` | `EVE_PROVIDER_NVIDIA_API_KEY` |
| `ollama` | `http://localhost:11434/v1` (loopback) | `EVE_PROVIDER_OLLAMA_API_KEY` (dummy accepted) |
| `lmstudio` (`lm-studio`) | `http://localhost:1234/v1` (loopback) | `EVE_PROVIDER_LM_STUDIO_API_KEY` (dummy accepted) |
| `llamacpp` (`llama`, `llama-server`) | `http://localhost:8080/v1` (loopback) | `EVE_PROVIDER_LLAMACPP_API_KEY` (dummy accepted) |

Names normalize before matching (case, `-`/`_` ignored), and the
same normalization names credential keys and catalog files, so
dashed vendors (`lm-studio` → `lm_studio`) resolve to one identity
at login, fetch, and picker time.

`opencode-go` and `minimax-coding-plan` support borrowing an OpenCode
API key when the operator explicitly sets `EVE_OPENCODE_AUTH_FILE`.
Eve accepts a regular auth file up to 1 MiB and reads the matching API
entry. Borrowed credentials use the provider's canonical HTTPS
endpoint. Endpoint overrides apply to Eve's own credentials.
Eve credentials take precedence and an expired Eve OAuth grant retains
its refresh path. The bridge leaves the source file and Eve's store
untouched. `eve logout` removes Eve's stored credential. Unset
`EVE_OPENCODE_AUTH_FILE` to disconnect the bridge. The MiniMax plan
ships one first-class model, `MiniMax-M3.1-Flash`: zero published cost,
1,000,000 context tokens, 524,288 output tokens, text+image input,
tool calls, and `low`/`medium`/`high`/`xhigh`/`max` reasoning on the
Anthropic wire. Other MiniMax plan models are not registered.

## Login → models → picker flow

1. `eve login <provider>` stores the key (0600 file) with no URL
   for tabled vendors — pinned per vendor by
   `login_matrix_covers_tabled_vendors_without_base_url`.
2. `eve models <provider>` fetches the vendor's list through its
   shape and caches ids (offline after that; `--refresh` forces).
   A provider that was logged in and never asked for its list is asked once,
   by the first chat or run that needs a model.
3. `/model` lists every authed provider's cached catalog with the
   provider per row (`model_picker_lists_every_authed_provider_and_switches_between_them`);
   selecting a foreign row switches provider and model together and
   journals both sides; `/model <provider> <id>` does the same
   without the picker.

## TLS story

- `https://` (default port 443) upgrades the connected socket
  with rustls 0.23: Mozilla roots via `webpki-roots`, SNI from
  the host, hostname/IP verification enforced. The handshake
  runs through the socket's configured timeouts, so no separate
  deadline is needed; handshake failure is `Transport`.
- `EVE_TLS_EXTRA_ROOTS` (PEM file path) adds trust roots for
  loopback fixtures and operator MITM proxies; unparsable
  entries are ignored, never fatal.
- Offline builds: rustls + roots are vendored (`vendor/`, 21
  new crates). The crypto provider needs a C toolchain at build
  time (documented constraint, same class as the MSRV floor).
- Test proof: `crates/eve-provider/tests/data/loopback-cert.pem`
  (self-signed end-entity, `CA:FALSE`, SAN `IP:127.0.0.1` +
  `DNS:localhost`) with its key; the `https_loopback` test
  streams SSE over the encrypted socket, and
  `https_against_plain_mock` proves a plaintext peer fails
  closed as `Transport`.
  `CA:FALSE` is load-bearing rather than decorative: a fixture
  regenerated as `CA:TRUE` no longer verifies as its own
  end-entity and the handshake fails. Only the *other* SAN was
  unasserted — every TLS fixture ran against `127.0.0.1`, so
  `DNS:localhost` was never shown to the verifier and a cert
  regenerated without it passed every test; nothing asked
  whether a wrong name is refused either, so a build that had
  stopped verifying entirely would have looked identical
  (`the_test_root_verifies_localhost_and_127_0_0_1_and_nothing_else`:
  one trusted root, `127.0.0.1` and `localhost` both served,
  `127.0.0.2` refused as `Transport`).
  "Trusting only that root" is not quite right either:
  `tls_roots` loads the Mozilla bundle *and* the extras, so a
  loopback peer is trusted because no public root signs it, not
  because the public roots were excluded from the store.

## v0 limits (unchanged or new)

- No client certs, no custom cipher policy, no proxy
  (`CONNECT`) support, no IPv6 literals.
- Anthropic/Gemini tool calling is live (the native blocks, not a
  refusal).
- Per-model chat input budgets still follow the EVE-53 table;
  server-side context windows are not modeled.

## What Eve tells a provider about itself

Each model request carries `User-Agent: eve/<version>` and nothing about
the machine or the operator. OpenCode's gateway also asks for a stable id
per conversation, so requests to `opencode.ai` carry `x-opencode-session`:
a digest of the session's folder and id, the same each time that session is
opened. No other provider receives it.

When a provider refuses a request, Eve shows the status and the provider's
own reason from `message` in the body: one line, at most 160 characters,
ending before any link. The whole body stays in the journal and behind the
expand chord.

## Logins other tools keep

Eve needs no other tool. When Pi (`~/.pi/agent/auth.json`), OpenCode
(`~/.local/share/opencode/auth.json`, or under `XDG_DATA_HOME`) or SubQ
(`~/.config/subq/key`) already holds a login on this machine, Eve offers
it and uses it only after a yes:

- `eve login --reuse` lists what was found, by provider and tool.
- `eve login --reuse <provider>` allows one. When two tools have it,
  `eve login --reuse opencode/openrouter` picks the tool. The browser's
  Connect dialog offers the same choice.
- `eve logout <provider>` stops using it, as does **Stop using** in
  Models & providers.

The yes is a line in `shared-logins`, beside `credentials.env`, naming the
provider and the tool. It covers that tool's login only. From OpenCode, Eve
offers API keys for services it knows the address of, and leaves
subscription sign-ins alone.
The key is not copied: Eve reads it from the other tool's file when it
needs it, so a login refreshed there stays current here. To make the
offer, Eve reads those files locally; it sends nothing. An expired login
is not offered. A provider set up in Pi's `models.json` with an `apiKey` is
offered too, at the address written there. Where that `apiKey` is a command,
Eve does not run it: it reads the file or variable named by a plain
`cat <file>` or `printenv <NAME>`, and offers nothing for any other command. A key stored in Eve wins over a borrowed one.
`EVE_PI_AUTH_FILE` and `EVE_SUBQ_KEY_FILE` name a source file directly,
which counts as the yes; setting either to an empty value turns that
source off. Setting `EVE_OPENCODE_AUTH_FILE`, even to an empty value,
replaces the OpenCode lookup with the narrower bridge described above.

### How long a reply may be

Some gateways end a reply after 4,096 tokens when the request names no
limit, which is less than one source file. For an OpenAI-shaped model that
Pi's `models.json` describes, Eve sends its `maxTokens`, held to a quarter
of its `contextWindow`, as `max_completion_tokens` (or `max_tokens` where
`compat.maxTokensField` or the host asks for it). A model with no
`maxTokens` gets no field, as before. One reply may hold up to 128 tool
calls of up to 256 KiB each.
