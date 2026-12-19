# Reviewable increment gates

This map keeps the pending feature work reviewable by fixture ownership.
Each row is a separately runnable Cargo target or test filter. The full
workspace gate remains the integration check after the focused rows pass.

| Increment | Source boundary | Focused gate |
| --- | --- | --- |
| Terminal input and editor | `crates/eve-cli/src/tui.rs`, `plain.rs`, `keybindings.rs` | `cargo test --locked --offline -p eve-cli --test pty_surface` |
| Images and clipboard | `crates/eve-cli/src/session.rs`, `tui.rs`, `eve-loop` image facts | `cargo test --locked --offline -p eve-cli clipboard_image` and `cargo test --locked --offline -p eve-cli --test exec exec_format_json` |
| Auth and model routing | `external_auth.rs`, `eve-config`, `eve-provider` shapes | `cargo test --locked --offline -p eve-cli --test auth` and `cargo test --locked --offline -p eve-provider --test matrix minimax` |
| Receipts and spend | `events.rs`, `main.rs`, `session.rs` spend paths | `cargo test --locked --offline -p eve-cli --test exec budget` and `cargo test --locked --offline -p eve-cli strict_spend` |
| Agents and fresh review | `agents.rs`, `fanout.rs`, `eve-subagents` | `cargo test --locked --offline -p eve-cli --test fanout` and the named session review tests |
| Project memory and trust | `memory.rs`, session trust/resource gates | `cargo test --locked --offline -p eve-cli memory_` and `cargo test --locked --offline -p eve-cli trust_` |
| Fleet and cancellation | `eve-fleet`, CLI fleet surface, stop handling | `cargo test --locked --offline -p eve-fleet --test fleet` and `cargo test --locked --offline -p eve-cli --test fleet` |

The session module intentionally hosts several seams, so this map does not
claim that the current uncommitted tree is already split into independently
cherry-pickable commits. It records the executable review boundary and keeps
that remaining source-level isolation item visible in the audit ledger.

On 2026-11-27 the auth, CLI fleet, library fleet, fan-out, budget, and
MiniMax provider rows were run independently with locked offline Cargo.
All passed. The provider model-routing slice also passed its MiniMax test
from a clean detached worktree after copying only the provider boundary
files. The full workspace gate remains the proof that their shared
dependencies compose. The headless CLI auth slice also passed in a clean
detached worktree. It includes the shared editor utility because the plain
surface uses it even when the TUI feature is disabled. The session module
remains a shared source boundary for the full feature set. Both default and
no-default-features `cargo check` passed for that clean slice.
