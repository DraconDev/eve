//! What each Claude generation accepts on the Messages API.
//!
//! The request shape changed inside the family: 4.6 and later take an
//! effort name and decide themselves how long to think, and most of them
//! refuse the older token budget. Everything here reads the model's own
//! version, so a newer model gets the newer rules without a table row.

use crate::ThinkingLevel;

/// A Claude id split into its family name and version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClaudeModel {
    major: u32,
    minor: u32,
}

impl ClaudeModel {
    /// Reads `claude-<family>-<major>[-<minor>]` and the older
    /// `claude-<major>[-<minor>]-<family>`. `None` for any other id.
    pub(crate) fn parse(model: &str) -> Option<Self> {
        let lower = model.to_ascii_lowercase();
        let mut numbers = lower
            .strip_prefix("claude-")?
            .split(['-', '.'])
            .skip_while(|part| part.parse::<u32>().is_err())
            // A release date is not a version number.
            .map_while(|part| part.parse::<u32>().ok().filter(|number| *number < 100));
        Some(Self {
            major: numbers.next()?,
            minor: numbers.next().unwrap_or(0),
        })
    }

    /// Whether the model takes `thinking: {type: "adaptive"}` plus an
    /// effort name instead of a token budget.
    pub(crate) fn adaptive(self) -> bool {
        (self.major, self.minor) >= (4, 6)
    }

    /// Whether the model reads images.
    pub(crate) fn sees(self) -> bool {
        self.major >= 3
    }

    /// Whether the model can think before it answers.
    pub(crate) fn thinks(self) -> bool {
        (self.major, self.minor) >= (3, 7)
    }

    /// Reply cap to ask for. A whole source file has to fit in one tool
    /// call; Claude 3.5 and earlier refuse more than a short reply.
    pub(crate) fn max_tokens(self) -> u32 {
        if self.thinks() {
            32_000
        } else {
            super::ANTHROPIC_DEFAULT_MAX_TOKENS
        }
    }

    /// The effort name for a level, for models that take one.
    pub(crate) fn effort(self, level: ThinkingLevel) -> Option<&'static str> {
        Some(match level {
            ThinkingLevel::Off => return None,
            ThinkingLevel::Minimal | ThinkingLevel::Low => "low",
            ThinkingLevel::Medium => "medium",
            ThinkingLevel::High => "high",
            // `xhigh` arrived with 4.7.
            ThinkingLevel::XHigh if (self.major, self.minor) == (4, 6) => "high",
            ThinkingLevel::XHigh => "xhigh",
            ThinkingLevel::Max => "max",
        })
    }

    /// The token budget for a level, for models that take one. It leaves
    /// room for the answer below [`Self::max_tokens`].
    pub(crate) fn budget(level: ThinkingLevel) -> Option<u32> {
        Some(match level {
            ThinkingLevel::Off => return None,
            ThinkingLevel::Minimal => 1_024,
            ThinkingLevel::Low => 4_096,
            ThinkingLevel::Medium => 8_192,
            ThinkingLevel::High => 16_384,
            ThinkingLevel::XHigh => 20_480,
            ThinkingLevel::Max => 24_576,
        })
    }
}

/// Whether a model checks that replayed thinking still sits behind the
/// conversation that produced it.
///
/// A host that edits earlier messages has to drop the stored thinking for
/// such a model, because the API refuses the request otherwise.
pub fn thinking_is_tied_to_history(model: &str) -> bool {
    ClaudeModel::parse(model).is_some_and(ClaudeModel::adaptive)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_both_id_styles_and_dates_are_not_versions() {
        let version = |id: &str| ClaudeModel::parse(id).map(|model| (model.major, model.minor));
        assert_eq!(version("claude-opus-5-6"), Some((5, 6)));
        assert_eq!(version("claude-sonnet-5"), Some((5, 0)));
        assert_eq!(version("claude-sonnet-4.6"), Some((4, 6)));
        assert_eq!(version("claude-sonnet-4-20250514"), Some((4, 0)));
        assert_eq!(version("claude-3-7-sonnet-20250219"), Some((3, 7)));
        assert_eq!(version("claude-x"), None);
        assert_eq!(version("gpt-5"), None);
    }

    #[test]
    fn effort_names_follow_what_each_generation_accepts() {
        let effort = |id: &str, level| ClaudeModel::parse(id).expect("a Claude id").effort(level);
        assert_eq!(
            effort("claude-opus-4-6", ThinkingLevel::XHigh),
            Some("high")
        );
        assert_eq!(
            effort("claude-opus-4-7", ThinkingLevel::XHigh),
            Some("xhigh")
        );
        assert_eq!(
            effort("claude-opus-5-6", ThinkingLevel::Minimal),
            Some("low")
        );
        assert_eq!(effort("claude-opus-5-6", ThinkingLevel::Off), None);
        assert!(!thinking_is_tied_to_history("claude-haiku-4-5"));
        assert!(thinking_is_tied_to_history("claude-haiku-5-5"));
    }
}
