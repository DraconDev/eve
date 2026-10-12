//! Provider matrix: one auth shape, per-vendor request shaping.
//!
//! Every vendor rides the same TCP+TLS transport and the same
//! credential plumbing (one key per provider, touching only header
//! bytes at send time). What differs is the wire shape: auth
//! header, chat path/body, models path/document, and SSE
//! line/terminal semantics.
//!
//! Shapes: `OpenAi` (OpenAI, DeepSeek, xAI Grok, Groq, Mistral,
//! Cerebras, Fireworks, Together, OpenRouter, Moonshot/Kimi, MiniMax,
//! Qwen, ZAI, NVIDIA NIM, Ollama, LM Studio, and any other
//! OpenAI-compatible endpoint), `Anthropic` (Messages API),
//! `Gemini` (`streamGenerateContent` with `alt=sse`).
//!
//! v0 text-turn scope: Anthropic `input_json` deltas and Gemini
//! `functionCall` parts are ignored — the adapter surfaces text,
//! usage, and finish reasons. Advertising tools to those shapes is
//! a loud `Protocol` error, never a silent drop.

use crate::json::{self, JVal};
use crate::provider::{
    CancelFlag, ChatRequest, ChatRole, Chunk, FinishReason, ProviderError, Usage, WireToolCall,
    MAX_WIRE_TOOL_ARGUMENT_BYTES, MAX_WIRE_TOOL_ID_BYTES, MAX_WIRE_TOOL_NAME_BYTES,
};

/// Default cap for Anthropic turns: the Messages API requires an
/// explicit `max_tokens`, so v0 sends this documented constant.
pub const ANTHROPIC_DEFAULT_MAX_TOKENS: u32 = 4096;
/// Cap on listed model ids (shared with the OpenAI parser).
pub const MAX_MODELS_LISTED: u32 = 1024;

/// Wire shape for one vendor family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiShape {
    /// OpenAI-compatible: OpenAI, DeepSeek, xAI Grok, and custom
    /// endpoints. `Authorization: Bearer`, `POST
    /// {prefix}/chat/completions`, `data:` SSE with `[DONE]`.
    OpenAi,
    /// Anthropic Messages API: `x-api-key` plus version header,
    /// `POST {prefix}/v1/messages`, typed SSE events ending in
    /// `message_stop`.
    Anthropic,
    /// Gemini `streamGenerateContent` (`alt=sse`):
    /// `x-goog-api-key`, model in the path, stream ends by close
    /// after a `finishReason` (no `[DONE]` marker).
    Gemini,
}

/// Canonical provider name → wire shape. Names are lowercased with
/// `-`/`_` removed before matching; anything unrecognized is an
/// OpenAI-compatible endpoint (the documented custom-shape
/// fallback), never an error.
pub fn shape_for_provider(name: &str) -> ApiShape {
    let flat: String = name
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .flat_map(|c| c.to_lowercase())
        .collect();
    match flat.as_str() {
        "anthropic" => ApiShape::Anthropic,
        "gemini" | "google" => ApiShape::Gemini,
        _ => ApiShape::OpenAi,
    }
}

/// Default base URL per known provider (`None` = custom endpoint,
/// operator must supply the URL at login). Hosted defaults are
/// `https://` and need the vendored TLS stack, not a proxy; the two
/// local defaults are plain-`http` loopback, which the transport
/// allows only for loopback hosts (see `ProviderConfig`).
pub fn default_base_url(provider: &str) -> Option<&'static str> {
    let flat: String = provider
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .flat_map(|c| c.to_lowercase())
        .collect();
    match flat.as_str() {
        "openai" => Some("https://api.openai.com/v1"),
        "anthropic" => Some("https://api.anthropic.com"),
        "deepseek" => Some("https://api.deepseek.com/v1"),
        "xai" | "grok" => Some("https://api.x.ai/v1"),
        "gemini" | "google" => Some("https://generativelanguage.googleapis.com"),
        "groq" => Some("https://api.groq.com/openai/v1"),
        "mistral" => Some("https://api.mistral.ai/v1"),
        "cerebras" => Some("https://api.cerebras.ai/v1"),
        "fireworks" => Some("https://api.fireworks.ai/inference/v1"),
        "together" | "togetherai" => Some("https://api.together.xyz/v1"),
        "openrouter" => Some("https://openrouter.ai/api/v1"),
        "moonshot" | "kimi" => Some("https://api.moonshot.ai/v1"),
        "minimax" => Some("https://api.minimax.io/v1"),
        "qwen" | "alibaba" | "dashscope" => {
            Some("https://dashscope-intl.aliyuncs.com/compatible-mode/v1")
        }
        "zai" | "zhipu" | "bigmodel" => Some("https://api.z.ai/api/paas/v4"),
        "nvidia" | "nim" => Some("https://integrate.api.nvidia.com/v1"),
        "ollama" => Some("http://localhost:11434/v1"),
        "lmstudio" => Some("http://localhost:1234/v1"),
        _ => None,
    }
}

/// Every provider the picker can offer, in display order: canonical
/// name plus default endpoint (`None` = custom endpoint, the operator
/// supplies the URL at login). Single source of truth — the match arms
/// above own the URLs; this table only names which arms the surface
/// advertises, so a new provider is one arm plus one row here.
/// `loopback` is the local smoke provider eve itself documents for
/// offline use; it has no default because its port is the operator's.
pub fn known_providers() -> Vec<(&'static str, Option<&'static str>)> {
    vec![
        ("openai", Some("https://api.openai.com/v1")),
        ("anthropic", Some("https://api.anthropic.com")),
        ("gemini", Some("https://generativelanguage.googleapis.com")),
        ("deepseek", Some("https://api.deepseek.com/v1")),
        ("xai", Some("https://api.x.ai/v1")),
        ("groq", Some("https://api.groq.com/openai/v1")),
        ("mistral", Some("https://api.mistral.ai/v1")),
        ("openrouter", Some("https://openrouter.ai/api/v1")),
        ("together", Some("https://api.together.xyz/v1")),
        ("fireworks", Some("https://api.fireworks.ai/inference/v1")),
        ("cerebras", Some("https://api.cerebras.ai/v1")),
        ("moonshot", Some("https://api.moonshot.ai/v1")),
        ("minimax", Some("https://api.minimax.io/v1")),
        (
            "qwen",
            Some("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
        ),
        ("zai", Some("https://api.z.ai/api/paas/v4")),
        ("nvidia", Some("https://integrate.api.nvidia.com/v1")),
        ("ollama", Some("http://localhost:11434/v1")),
        ("lmstudio", Some("http://localhost:1234/v1")),
        ("loopback", None),
    ]
}

/// Per-event state for typed SSE streams (Anthropic): the most
/// recent `event:` field value, empty when none seen yet.
#[derive(Debug, Default)]
pub struct SseStreamState {
    /// Last `event:` value (`""` = bare `data:` stream).
    pub last_event: String,
}

impl ApiShape {
    /// Auth header lines for one request (the key is embedded here
    /// and nowhere else; no logging path may print the result).
    pub fn auth_headers(&self, api_key: &str, host: &str) -> String {
        let _ = host;
        match self {
            ApiShape::OpenAi => format!("Authorization: Bearer {api_key}"),
            ApiShape::Anthropic => {
                format!("x-api-key: {api_key}\r\nanthropic-version: 2023-06-01")
            }
            ApiShape::Gemini => format!("x-goog-api-key: {api_key}"),
        }
    }

    /// Chat request path (prefix + endpoint; Gemini embeds the
    /// model, validated to alphanumerics plus `.-_` so it can never
    /// escape the path).
    pub fn chat_path(&self, prefix: &str, model: &str) -> Result<String, ProviderError> {
        match self {
            ApiShape::OpenAi => Ok(format!("{prefix}/chat/completions")),
            ApiShape::Anthropic => Ok(format!("{prefix}/v1/messages")),
            ApiShape::Gemini => {
                if model.is_empty() || model.len() > 128 {
                    return Err(ProviderError::Protocol(
                        "gemini model id out of range".to_string(),
                    ));
                }
                if !model
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
                {
                    return Err(ProviderError::Protocol(format!(
                        "gemini model id rejected: {:?}",
                        sanitize(model)
                    )));
                }
                Ok(format!(
                    "{prefix}/v1beta/models/{model}:streamGenerateContent?alt=sse"
                ))
            }
        }
    }

    /// Chat request body for one shape. Tool schemas are validated
    /// as JSON before embedding (OpenAI shape); Anthropic and
    /// Gemini shapes reject advertised tools loudly — v0 speaks
    /// text turns to them, never a silent tool drop.
    pub fn chat_body(&self, model: &str, request: &ChatRequest) -> Result<String, ProviderError> {
        match self {
            ApiShape::OpenAi => openai_body(model, request),
            ApiShape::Anthropic => {
                if !request.tools.is_empty() {
                    return Err(ProviderError::Protocol(
                        "anthropic tool_use is out of scope in v0".to_string(),
                    ));
                }
                reject_tool_history(request, "anthropic")?;
                let mut system = String::new();
                let mut messages = String::from("[");
                let mut first = true;
                let mut turns = 0;
                for message in &request.messages {
                    match message.role {
                        crate::provider::ChatRole::System => {
                            if !system.is_empty() {
                                system.push('\n');
                            }
                            system.push_str(&message.content);
                        }
                        crate::provider::ChatRole::User
                        | crate::provider::ChatRole::Assistant
                        | crate::provider::ChatRole::Tool => {
                            if !first {
                                messages.push(',');
                            }
                            first = false;
                            turns += 1;
                            let role = match message.role {
                                crate::provider::ChatRole::Assistant => "assistant",
                                _ => "user",
                            };
                            messages.push_str("{\"role\":");
                            messages.push_str(&json::esc(role));
                            messages.push_str(",\"content\":");
                            messages.push_str(&json::esc(&message.content));
                            messages.push('}');
                        }
                    }
                }
                messages.push(']');
                if turns == 0 {
                    return Err(ProviderError::Protocol(
                        "anthropic needs at least one user/assistant message".to_string(),
                    ));
                }
                let mut out = String::from("{\"model\":");
                out.push_str(&json::esc(model));
                out.push_str(",\"max_tokens\":");
                out.push_str(&ANTHROPIC_DEFAULT_MAX_TOKENS.to_string());
                out.push_str(",\"stream\":true,\"system\":");
                out.push_str(&json::esc(&system));
                out.push_str(",\"messages\":");
                out.push_str(&messages);
                out.push('}');
                Ok(out)
            }
            ApiShape::Gemini => {
                if !request.tools.is_empty() {
                    return Err(ProviderError::Protocol(
                        "gemini function calling is out of scope in v0".to_string(),
                    ));
                }
                reject_tool_history(request, "gemini")?;
                let mut system = String::new();
                let mut contents = String::from("[");
                let mut first = true;
                let mut turns = 0;
                for message in &request.messages {
                    match message.role {
                        crate::provider::ChatRole::System => {
                            if !system.is_empty() {
                                system.push('\n');
                            }
                            system.push_str(&message.content);
                        }
                        crate::provider::ChatRole::User
                        | crate::provider::ChatRole::Assistant
                        | crate::provider::ChatRole::Tool => {
                            if !first {
                                contents.push(',');
                            }
                            first = false;
                            turns += 1;
                            let role = match message.role {
                                crate::provider::ChatRole::Assistant => "model",
                                _ => "user",
                            };
                            contents.push_str("{\"role\":");
                            contents.push_str(&json::esc(role));
                            contents.push_str(",\"parts\":[{\"text\":");
                            contents.push_str(&json::esc(&message.content));
                            contents.push_str("}]}");
                        }
                    }
                }
                contents.push(']');
                if turns == 0 {
                    return Err(ProviderError::Protocol(
                        "gemini needs at least one user/model content".to_string(),
                    ));
                }
                let mut out = String::from("{\"contents\":");
                out.push_str(&contents);
                if !system.is_empty() {
                    out.push_str(",\"system_instruction\":{\"parts\":[{\"text\":");
                    out.push_str(&json::esc(&system));
                    out.push_str("}]}");
                }
                out.push('}');
                Ok(out)
            }
        }
    }

    /// Models-list path per shape.
    pub fn models_path(&self, prefix: &str) -> String {
        match self {
            ApiShape::OpenAi => format!("{prefix}/models"),
            ApiShape::Anthropic => format!("{prefix}/v1/models"),
            ApiShape::Gemini => format!("{prefix}/v1beta/models"),
        }
    }

    /// Models document → ids. OpenAI and Anthropic share the
    /// `{"data": [{"id": …}]}` envelope; Gemini uses
    /// `{"models": [{"name": "models/…"}]}` with the `models/`
    /// prefix stripped. Empty or over-long ids are skipped; the
    /// list is truncated at 1024.
    pub fn parse_models(&self, body: &[u8]) -> Result<Vec<crate::ModelInfo>, ProviderError> {
        let doc = json::parse(body).map_err(|e| ProviderError::Protocol(e.to_string()))?;
        let (key, strip_prefix) = match self {
            ApiShape::OpenAi | ApiShape::Anthropic => ("data", ""),
            ApiShape::Gemini => ("models", "models/"),
        };
        let Some(list) = doc.get(key) else {
            return Err(ProviderError::Protocol(format!(
                "models document lacks {key:?}"
            )));
        };
        let id_key = match self {
            ApiShape::Gemini => "name",
            _ => "id",
        };
        let mut out = Vec::new();
        let mut index = 0;
        while let Some(entry) = list.nth(index) {
            index += 1;
            let Some(mut id) = entry.get(id_key).and_then(|id| id.as_str()) else {
                continue;
            };
            if !strip_prefix.is_empty() {
                id = id.strip_prefix(strip_prefix).unwrap_or(id);
            }
            if id.is_empty() || id.len() > 256 {
                continue;
            }
            out.push(crate::ModelInfo { id: id.to_string() });
            if out.len() >= MAX_MODELS_LISTED as usize {
                break;
            }
        }
        Ok(out)
    }

    /// True when the line terminates the stream (cancel wins ties,
    /// matching the OpenAI `[DONE]` path). OpenAI: `data: [DONE]`.
    /// Anthropic: `event: message_stop`. Gemini: never marker-ended
    /// (close after `finishReason` ends the turn).
    pub fn is_terminal_line(
        &self,
        state: &mut SseStreamState,
        line: &[u8],
        cancel: &CancelFlag,
    ) -> Result<bool, ProviderError> {
        match self {
            ApiShape::OpenAi => {
                if !is_data(line, "[DONE]") {
                    return Ok(false);
                }
                if cancel.is_cancelled() {
                    return Err(ProviderError::Cancelled);
                }
                Ok(true)
            }
            ApiShape::Anthropic => {
                if let Some(field) = sse_field(line, "event") {
                    state.last_event = field.to_string();
                    if field == "message_stop" {
                        if cancel.is_cancelled() {
                            return Err(ProviderError::Cancelled);
                        }
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            ApiShape::Gemini => Ok(false),
        }
    }

    /// True when EOF may end the turn cleanly once a finish reason
    /// arrived (Gemini only: the server closes after
    /// `finishReason`, with no terminal marker).
    pub fn finish_then_close(&self) -> bool {
        matches!(self, ApiShape::Gemini)
    }

    /// One SSE line → chunks. Blank/comment/unknown-field lines map
    /// to none; `data:` payloads must be exactly one JSON document.
    /// Anthropic dispatches on the last `event:` value and ignores
    /// non-text deltas (`input_json` tool deltas are v0-out-of-scope,
    /// documented, never surfaced as text).
    pub fn line_chunks(
        &self,
        state: &SseStreamState,
        line: &[u8],
    ) -> Result<Vec<Chunk>, ProviderError> {
        match self {
            ApiShape::OpenAi => openai_chunks(line),
            ApiShape::Anthropic => {
                if state.last_event != "content_block_delta" && state.last_event != "message_delta"
                {
                    return Ok(Vec::new());
                }
                let Some(payload) = sse_data(line) else {
                    return Ok(Vec::new());
                };
                if payload.is_empty() {
                    return Ok(Vec::new());
                }
                let text = std::str::from_utf8(payload)
                    .map_err(|_| ProviderError::Protocol("non-UTF8 SSE payload".to_string()))?;
                let value = json::parse(text.as_bytes())
                    .map_err(|e| ProviderError::Protocol(format!("bad SSE JSON: {e}")))?;
                let mut chunks = Vec::new();
                if state.last_event == "content_block_delta" {
                    if let Some(delta) = value.get("delta") {
                        if delta.get("type").and_then(|t| t.as_str()) == Some("text_delta") {
                            if let Some(fragment) = delta.get("text").and_then(|t| t.as_str()) {
                                if !fragment.is_empty() {
                                    chunks.push(Chunk::Text(fragment.to_string()));
                                }
                            }
                        }
                    }
                } else if let Some(delta) = value.get("delta") {
                    if let Some(reason) = delta.get("stop_reason") {
                        if !matches!(reason, JVal::Null) {
                            let reason = reason.as_str().ok_or_else(|| {
                                ProviderError::Protocol("bad stop_reason".to_string())
                            })?;
                            chunks.push(Chunk::Finish(match reason {
                                "end_turn" | "stop_sequence" => FinishReason::Stop,
                                "max_tokens" => FinishReason::Length,
                                "tool_use" => FinishReason::ToolCalls,
                                other => {
                                    return Err(ProviderError::Protocol(format!(
                                        "unknown stop_reason: {}",
                                        sanitize(other)
                                    )));
                                }
                            }));
                        }
                    }
                    // Usage arrives on message_delta; Anthropic
                    // reports no total, so total stays 0 (never
                    // recomputed — see the Usage contract).
                    if let Some(usage) = value.get("usage") {
                        if !matches!(usage, JVal::Null) {
                            chunks.push(Chunk::Usage(Usage {
                                prompt_tokens: usage
                                    .get("input_tokens")
                                    .and_then(|n| n.as_u64())
                                    .unwrap_or(0),
                                completion_tokens: usage
                                    .get("output_tokens")
                                    .and_then(|n| n.as_u64())
                                    .unwrap_or(0),
                                total_tokens: 0,
                            }));
                        }
                    }
                }
                Ok(chunks)
            }
            ApiShape::Gemini => {
                let Some(payload) = sse_data(line) else {
                    return Ok(Vec::new());
                };
                if payload.is_empty() {
                    return Ok(Vec::new());
                }
                let text = std::str::from_utf8(payload)
                    .map_err(|_| ProviderError::Protocol("non-UTF8 SSE payload".to_string()))?;
                let value = json::parse(text.as_bytes())
                    .map_err(|e| ProviderError::Protocol(format!("bad SSE JSON: {e}")))?;
                let mut chunks = Vec::new();
                if let Some(candidate) = value.get("candidates").and_then(|c| c.nth(0)) {
                    if let Some(content) = candidate.get("content") {
                        if let Some(parts) = content.get("parts") {
                            let mut index = 0;
                            while let Some(part) = parts.nth(index) {
                                index += 1;
                                if let Some(fragment) = part.get("text").and_then(|t| t.as_str()) {
                                    if !fragment.is_empty() {
                                        chunks.push(Chunk::Text(fragment.to_string()));
                                    }
                                }
                            }
                        }
                    }
                    if let Some(reason) = candidate.get("finishReason") {
                        if !matches!(reason, JVal::Null) {
                            let reason = reason.as_str().ok_or_else(|| {
                                ProviderError::Protocol("bad finishReason".to_string())
                            })?;
                            chunks.push(Chunk::Finish(match reason {
                                "STOP" => FinishReason::Stop,
                                "MAX_TOKENS" => FinishReason::Length,
                                other => {
                                    return Err(ProviderError::Protocol(format!(
                                        "gemini finish: {}",
                                        sanitize(other)
                                    )));
                                }
                            }));
                        }
                    }
                }
                if let Some(usage) = value.get("usageMetadata") {
                    if !matches!(usage, JVal::Null) {
                        chunks.push(Chunk::Usage(Usage {
                            prompt_tokens: usage
                                .get("promptTokenCount")
                                .and_then(|n| n.as_u64())
                                .unwrap_or(0),
                            completion_tokens: usage
                                .get("candidatesTokenCount")
                                .and_then(|n| n.as_u64())
                                .unwrap_or(0),
                            total_tokens: usage
                                .get("totalTokenCount")
                                .and_then(|n| n.as_u64())
                                .unwrap_or(0),
                        }));
                    }
                }
                Ok(chunks)
            }
        }
    }
}

/// Rejects tool history on shapes that never see it: a
/// follow-up carrying tool messages, correlation ids, or echoed
/// calls to Anthropic/Gemini fails loudly, never as a silent text
/// downgrade (which would drop results the model must observe).
fn reject_tool_history(request: &ChatRequest, shape: &str) -> Result<(), ProviderError> {
    for message in &request.messages {
        if message.role == ChatRole::Tool
            || message.tool_call_id.is_some()
            || !message.tool_calls.is_empty()
        {
            return Err(ProviderError::Protocol(format!(
                "{shape} tool history is out of scope in v0"
            )));
        }
    }
    Ok(())
}

/// Re-validates one echoed id at render time: non-empty,
/// bounded, no control bytes.
fn check_wire_id(id: &str) -> Result<(), ProviderError> {
    if id.is_empty() || id.len() > MAX_WIRE_TOOL_ID_BYTES || id.chars().any(|c| c.is_control()) {
        return Err(ProviderError::Protocol(
            "openai tool history carries an invalid call id".to_string(),
        ));
    }
    Ok(())
}

/// Re-validates one echoed call at render time. Ids and names
/// are non-empty, bounded, control-free; arguments stay bounded
/// (they render as an escaped string, never verbatim JSON).
fn check_wire_call(call: &WireToolCall) -> Result<(), ProviderError> {
    check_wire_id(&call.id)?;
    if call.name.is_empty()
        || call.name.len() > MAX_WIRE_TOOL_NAME_BYTES
        || call.name.chars().any(|c| c.is_control())
    {
        return Err(ProviderError::Protocol(
            "openai tool history carries an invalid call name".to_string(),
        ));
    }
    if call.arguments.len() > MAX_WIRE_TOOL_ARGUMENT_BYTES {
        return Err(ProviderError::Protocol(
            "openai tool history carries over-long call arguments".to_string(),
        ));
    }
    Ok(())
}

/// Builds the OpenAI `chat/completions` body. `stream: true` and
/// `stream_options.include_usage` are always on; caller-supplied
/// tool schemas are validated as JSON before embedding.
fn openai_body(model: &str, request: &ChatRequest) -> Result<String, ProviderError> {
    let mut out = String::from("{\"model\":");
    out.push_str(&json::esc(model));
    out.push_str(",\"stream\":true,\"stream_options\":{\"include_usage\":true},\"messages\":[");
    // Per-message placement checks cannot see a tool result whose id no
    // assistant turn announced, so the exact corruption that a second line
    // spliced into a paused chain produced (a `tool` message for a call the
    // model never saw) rendered successfully and was only rejected by the
    // remote provider. Correlation is checked here, before any byte is sent:
    // a tool message must answer a call in the assistant turn immediately
    // before it.
    let mut announced: Vec<&str> = Vec::new();
    for (i, message) in request.messages.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        // Follow-up history is placement-strict: correlation ids
        // ride tool messages only, echoed calls ride assistant
        // messages only. Anything else is a caller bug, loud
        // before any byte is sent.
        match message.role {
            ChatRole::Tool => {
                let Some(call_id) = message.tool_call_id.as_deref() else {
                    return Err(ProviderError::Protocol(
                        "openai tool message lacks tool_call_id".to_string(),
                    ));
                };
                check_wire_id(call_id)?;
                if !message.tool_calls.is_empty() {
                    return Err(ProviderError::Protocol(
                        "openai tool message must not carry tool_calls".to_string(),
                    ));
                }
                if !announced.contains(&call_id) {
                    return Err(ProviderError::Protocol(format!(
                        "openai tool message answers call {call_id:?}, which no assistant turn announced"
                    )));
                }
            }
            ChatRole::Assistant => {
                if message.tool_call_id.is_some() {
                    return Err(ProviderError::Protocol(
                        "openai assistant message must not carry tool_call_id".to_string(),
                    ));
                }
                announced.clear();
                for call in &message.tool_calls {
                    check_wire_call(call)?;
                    announced.push(call.id.as_str());
                }
            }
            ChatRole::System | ChatRole::User => {
                if message.tool_call_id.is_some() || !message.tool_calls.is_empty() {
                    return Err(ProviderError::Protocol(
                        "openai system/user message must not carry tool history".to_string(),
                    ));
                }
            }
        }
        out.push_str("{\"role\":");
        out.push_str(&json::esc(message.role.as_str()));
        out.push_str(",\"content\":");
        out.push_str(&json::esc(&message.content));
        if let Some(call_id) = message.tool_call_id.as_deref() {
            out.push_str(",\"tool_call_id\":");
            out.push_str(&json::esc(call_id));
        }
        if !message.tool_calls.is_empty() {
            out.push_str(",\"tool_calls\":[");
            for (j, call) in message.tool_calls.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                out.push_str("{\"id\":");
                out.push_str(&json::esc(&call.id));
                out.push_str(",\"type\":\"function\",\"function\":{\"name\":");
                out.push_str(&json::esc(&call.name));
                out.push_str(",\"arguments\":");
                out.push_str(&json::esc(&call.arguments));
                out.push_str("}}");
            }
            out.push(']');
        }
        out.push('}');
    }
    out.push_str("],\"tools\":[");
    for (i, tool) in request.tools.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        // Validate before embedding verbatim: a broken schema is a
        // caller bug, reported before any byte is sent.
        json::parse(tool.parameters_json.as_bytes()).map_err(|e| {
            ProviderError::Protocol(format!("bad tool schema for {:?}: {e}", tool.name))
        })?;
        out.push_str("{\"type\":\"function\",\"function\":{\"name\":");
        out.push_str(&json::esc(&tool.name));
        out.push_str(",\"description\":");
        out.push_str(&json::esc(&tool.description));
        out.push_str(",\"parameters\":");
        out.push_str(&tool.parameters_json);
        out.push_str("}}");
    }
    out.push_str("]}");
    Ok(out)
}

/// OpenAI `data:` line → chunks (delta content, tool deltas,
/// finish reasons, usage). Shared with the adapter's old path.
fn openai_chunks(line: &[u8]) -> Result<Vec<Chunk>, ProviderError> {
    if line.is_empty() || line[0] == b':' {
        return Ok(Vec::new());
    }
    let colon = match line.iter().position(|b| *b == b':') {
        Some(i) => i,
        None => return Ok(Vec::new()), // continuation/garbage: ignore
    };
    if &line[..colon] != b"data" {
        return Ok(Vec::new()); // event:/id:/retry:: forward-compat ignore
    }
    let payload = trim_sse(&line[colon + 1..]);
    if payload.is_empty() || payload == b"[DONE]" {
        return Ok(Vec::new()); // heartbeat / terminator handled upstream
    }
    let text = std::str::from_utf8(payload)
        .map_err(|_| ProviderError::Protocol("non-UTF8 SSE payload".to_string()))?;
    let value = json::parse(text.as_bytes())
        .map_err(|e| ProviderError::Protocol(format!("bad SSE JSON: {e}")))?;
    let mut chunks = Vec::new();
    if let Some(choice) = value.get("choices").and_then(|c| c.nth(0)) {
        if let Some(delta) = choice.get("delta") {
            if let Some(content) = delta.get("content").and_then(|c| c.as_str()) {
                if !content.is_empty() {
                    chunks.push(Chunk::Text(content.to_string()));
                }
            }
            if let Some(raw_calls) = delta.get("tool_calls") {
                let calls = match raw_calls {
                    JVal::Null => &[][..],
                    JVal::Arr(calls) => calls.as_slice(),
                    _ => {
                        return Err(ProviderError::Protocol(
                            "openai tool_calls must be an array".to_string(),
                        ));
                    }
                };
                for call in calls {
                    if !matches!(call, JVal::Obj(_)) {
                        return Err(ProviderError::Protocol(
                            "openai tool-call delta must be an object".to_string(),
                        ));
                    }
                    let index = call.get("index").and_then(JVal::as_u64).ok_or_else(|| {
                        ProviderError::Protocol(
                            "openai tool-call delta requires a non-negative integer index"
                                .to_string(),
                        )
                    })?;
                    let index = u32::try_from(index).map_err(|_| {
                        ProviderError::Protocol("openai tool-call index exceeds u32".to_string())
                    })?;
                    let id = match call.get("id") {
                        None | Some(JVal::Null) => "",
                        Some(JVal::Str(value)) => value.as_str(),
                        Some(_) => {
                            return Err(ProviderError::Protocol(
                                "openai tool-call id must be a string".to_string(),
                            ));
                        }
                    };
                    let function = match call.get("function") {
                        None | Some(JVal::Null) => None,
                        Some(value @ JVal::Obj(_)) => Some(value),
                        Some(_) => {
                            return Err(ProviderError::Protocol(
                                "openai tool-call function must be an object".to_string(),
                            ));
                        }
                    };
                    let name = match function.and_then(|value| value.get("name")) {
                        None | Some(JVal::Null) => "",
                        Some(JVal::Str(value)) => value.as_str(),
                        Some(_) => {
                            return Err(ProviderError::Protocol(
                                "openai tool-call function name must be a string".to_string(),
                            ));
                        }
                    };
                    let arguments = match function.and_then(|value| value.get("arguments")) {
                        None | Some(JVal::Null) => "",
                        Some(JVal::Str(value)) => value.as_str(),
                        Some(_) => {
                            return Err(ProviderError::Protocol(
                                "openai tool-call function arguments must be a string".to_string(),
                            ));
                        }
                    };
                    chunks.push(Chunk::ToolCallDelta {
                        index,
                        id: id.to_string(),
                        name: name.to_string(),
                        arguments: arguments.to_string(),
                    });
                }
            }
        }
        if let Some(reason) = choice.get("finish_reason") {
            if !matches!(reason, JVal::Null) {
                let reason = reason
                    .as_str()
                    .ok_or_else(|| ProviderError::Protocol("bad finish_reason".to_string()))?;
                chunks.push(Chunk::Finish(match reason {
                    "stop" => FinishReason::Stop,
                    "length" => FinishReason::Length,
                    "tool_calls" => FinishReason::ToolCalls,
                    other => {
                        return Err(ProviderError::Protocol(format!(
                            "unknown finish_reason: {}",
                            sanitize(other)
                        )));
                    }
                }));
            }
        }
    }
    if let Some(usage) = value.get("usage") {
        if !matches!(usage, JVal::Null) {
            chunks.push(Chunk::Usage(Usage {
                prompt_tokens: usage
                    .get("prompt_tokens")
                    .and_then(|n| n.as_u64())
                    .unwrap_or(0),
                completion_tokens: usage
                    .get("completion_tokens")
                    .and_then(|n| n.as_u64())
                    .unwrap_or(0),
                total_tokens: usage
                    .get("total_tokens")
                    .and_then(|n| n.as_u64())
                    .unwrap_or(0),
            }));
        }
    }
    Ok(chunks)
}

/// SSE field value for `name:` lines (`event: message_stop` →
/// `"message_stop"`), trimmed; `None` for other lines.
fn sse_field<'a>(line: &'a [u8], name: &str) -> Option<&'a str> {
    let colon = line.iter().position(|b| *b == b':')?;
    if &line[..colon] != name.as_bytes() {
        return None;
    }
    std::str::from_utf8(trim_sse(&line[colon + 1..])).ok()
}

/// Raw payload of `data:` lines; `None` for other fields.
fn sse_data(line: &[u8]) -> Option<&[u8]> {
    let colon = line.iter().position(|b| *b == b':')?;
    if &line[..colon] != b"data" {
        return None;
    }
    Some(trim_sse(&line[colon + 1..]))
}

fn is_data(line: &[u8], payload: &str) -> bool {
    matches!(sse_data(line), Some(data) if data == payload.as_bytes())
}

/// Trims SSE field whitespace (space/tab) from both ends.
fn trim_sse(mut bytes: &[u8]) -> &[u8] {
    while matches!(bytes.first(), Some(b' ' | b'\t')) {
        bytes = &bytes[1..];
    }
    while matches!(bytes.last(), Some(b' ' | b'\t')) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

/// Token-safe diagnostic fragment for error strings: printable
/// ASCII kept, `"`/`\` neutralized, everything else a space.
fn sanitize(head: &str) -> String {
    let mut out = String::new();
    for ch in head.chars().take(64) {
        match ch {
            '"' => out.push('\''),
            '\\' => out.push('/'),
            c if c.is_ascii_graphic() || c == ' ' => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}
