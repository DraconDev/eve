//! Thin, pixels-only terminal surface for Eve.
//!
//! The crate owns layout, rendering and terminal lifecycle, and nothing
//! else. Every durable fact — journal, segments, quota, provider,
//! dispatch — stays behind the frontend host contract, so this crate
//! cannot become a second source of truth for anything. It renders the
//! same `eve_web::view::SessionView` the RPC surface projects, which is
//! why parity between the two is a test rather than a hope.
//!
//! Contract: `docs/design/tui-chat-v0.md`, `docs/design/tui-read-v0.md`.

pub mod layout;
pub mod markdown;
pub mod render;
pub mod term;
