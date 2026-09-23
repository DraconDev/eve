//! Eve default TUI. Frontend host; consumes only the public frontend contract.
//! Pixels live here: [`chat::ChatView`] (view model) and [`term::TerminalGuard`]
//! (terminal lifecycle). No journal, lock, quota, provider, or dispatch state.

pub mod chat;
pub mod term;

/// Identifies this frontend during capability negotiation.
pub const FRONTEND_NAME: &str = "eve-tui";

#[cfg(test)]
mod tests {
    #[test]
    fn frontend_name_is_stable() {
        assert_eq!(super::FRONTEND_NAME, "eve-tui");
    }
}
