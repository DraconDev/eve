//! Provider contracts and the OpenAI-compatible streaming adapter.

mod cost;
mod json;
mod openai;
mod provider;
mod shapes;

pub use cost::{
    cost_estimate_usd_micro, overlay_price, overlay_window, parse_overlay, OverlayRate,
    OverlayWindow, PricingOverlay, PRICING_OVERLAY_VERSION, PRICING_VERSION,
};
pub use json::{esc, parse as parse_json, parse_floats as parse_json_floats, JVal, JsonError};
pub use openai::{
    http_get, http_post_form, parse_models, HttpResponse, ModelInfo, OpenAiAdapter, SseParser,
    MAX_HEADER_BYTES, MAX_HTTP_BODY_BYTES, MAX_LINE_BYTES, MAX_MODELS_BODY_BYTES,
    MAX_MODELS_LISTED, MAX_RESPONSE_BYTES,
};
pub use provider::{
    CancelFlag, ChatMessage, ChatRequest, ChatRole, Chunk, FinishReason, ProviderConfig,
    ProviderError, ProviderEvent, ToolDef, Usage, WireToolCall, DEFAULT_CONNECT_TIMEOUT,
    DEFAULT_IDLE_TIMEOUT, DEFAULT_POLL_INTERVAL, MAX_IDLE_TIMEOUT, MAX_WIRE_TOOL_ARGUMENT_BYTES,
    MAX_WIRE_TOOL_ID_BYTES, MAX_WIRE_TOOL_NAME_BYTES,
};
pub use shapes::{
    default_base_url, key_optional, known_providers, shape_for_provider, ApiShape, SseStreamState,
    ANTHROPIC_DEFAULT_MAX_TOKENS,
};
