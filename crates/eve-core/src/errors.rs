//! Structured error categories shared by the core, plugins and frontends.
//!
//! Category semantics (normative, see `docs/design/core-contracts.md`):
//!
//! * [`ErrorCategory`] classifies *what kind* of failure occurred so frontends
//!   and policy can react without parsing message strings.
//! * `Outcome` is the representable result space for an admitted call,
//!   including the explicit outcome-unknown state required after crashes or
//!   forced termination.
//! * Every error carries a stable machine `code` and a human-readable detail
//!   string; the category, not the text, is the contract.

/// Coarse, stable failure categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCategory {
    /// Input failed validation before any side effect.
    InvalidInput,
    /// A configured finite capacity (bytes, records, quota Q) was exceeded.
    CapacityExceeded,
    /// The durable store could not confirm the requested persistence level.
    StorageFailure,
    /// A participant did not answer within its declared bound.
    Timeout,
    /// The operation was cancelled before completion.
    Cancelled,
    /// The peer speaks an incompatible protocol or schema version.
    VersionMismatch,
    /// Admission or execution refused by policy (approval, allow/deny).
    PolicyDenied,
    /// Anything not covered by a stable category above; never swallow details.
    Internal,
}

impl ErrorCategory {
    /// Stable machine tag used in serialized records and logs.
    pub const fn tag(self) -> &'static str {
        match self {
            ErrorCategory::InvalidInput => "invalid_input",
            ErrorCategory::CapacityExceeded => "capacity_exceeded",
            ErrorCategory::StorageFailure => "storage_failure",
            ErrorCategory::Timeout => "timeout",
            ErrorCategory::Cancelled => "cancelled",
            ErrorCategory::VersionMismatch => "version_mismatch",
            ErrorCategory::PolicyDenied => "policy_refused",
            ErrorCategory::Internal => "internal",
        }
    }

    /// Parses the canonical tag; unknown tags return `None`.
    pub fn from_tag(tag: &str) -> Option<Self> {
        Some(match tag {
            "invalid_input" => ErrorCategory::InvalidInput,
            "capacity_exceeded" => ErrorCategory::CapacityExceeded,
            "storage_failure" => ErrorCategory::StorageFailure,
            "timeout" => ErrorCategory::Timeout,
            "cancelled" => ErrorCategory::Cancelled,
            "version_mismatch" => ErrorCategory::VersionMismatch,
            "policy_refused" => ErrorCategory::PolicyDenied,
            "internal" => ErrorCategory::Internal,
            _ => return None,
        })
    }
}

/// Terminal outcome of an admitted call or settlement attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    /// The operation reports success; this value alone proves no durability.
    Succeeded,
    /// The operation failed; partial effects are possible. No automatic retry.
    Failed,
    /// The operation confirmed cancellation; partial effects remain possible.
    Cancelled,
    /// The effect may or may not have happened (crash, kill, lost ack);
    /// never automatically retried. Durability is a journal responsibility.
    OutcomeUnknown,
}

impl Outcome {
    /// Stable machine tag for journal records.
    pub const fn tag(self) -> &'static str {
        match self {
            Outcome::Succeeded => "succeeded",
            Outcome::Failed => "failed",
            Outcome::Cancelled => "cancelled",
            Outcome::OutcomeUnknown => "outcome_unknown",
        }
    }

    /// Parses the canonical tag; unknown tags yield `None`.
    pub fn from_tag(tag: &str) -> Option<Self> {
        Some(match tag {
            "succeeded" => Outcome::Succeeded,
            "failed" => Outcome::Failed,
            "cancelled" => Outcome::Cancelled,
            "outcome_unknown" => Outcome::OutcomeUnknown,
            _ => return None,
        })
    }
}

/// A structured error carrying its category and a bounded detail string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreError {
    /// What kind of failure this is.
    category: ErrorCategory,
    /// Stable machine code refining the category (e.g.
    /// `storage_quota_exceeded`); non-empty lowercase ASCII token, <=64 bytes.
    code: String,
    /// Human-readable detail, bounded to keep journal records bounded.
    detail: String,
}

/// Maximum UTF-8 bytes for the human-readable detail.
pub const MAX_ERROR_FIELD_LEN: usize = 1024;

/// The one refined code defined by core itself in v0.
pub const CODE_STORAGE_QUOTA_EXCEEDED: &str = "storage_quota_exceeded";

impl CoreError {
    /// Stable category for machine handling.
    pub fn category(&self) -> ErrorCategory {
        self.category
    }
    /// Stable bounded refinement code.
    pub fn code(&self) -> &str {
        &self.code
    }
    /// Bounded human-readable diagnostic (not a policy input).
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Validates and constructs an error; invalid input is a caller bug, so
    /// this returns a typed error rather than panicking.
    pub fn new(
        category: ErrorCategory,
        code: impl Into<String>,
        detail: impl Into<String>,
    ) -> Result<Self, ErrorCategory> {
        let code = code.into();
        let detail = detail.into();
        let fields_ok = !code.is_empty()
            && code.len() <= 64
            && code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && detail.len() <= MAX_ERROR_FIELD_LEN;
        if !fields_ok {
            return Err(ErrorCategory::InvalidInput);
        }
        Ok(Self {
            category,
            code,
            detail,
        })
    }
}

impl core::fmt::Display for CoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "[{}/{}] {}", self.category.tag(), self.code, self.detail)
    }
}

impl std::error::Error for CoreError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_round_trip() {
        for category in [
            ErrorCategory::InvalidInput,
            ErrorCategory::CapacityExceeded,
            ErrorCategory::StorageFailure,
            ErrorCategory::Timeout,
            ErrorCategory::Cancelled,
            ErrorCategory::VersionMismatch,
            ErrorCategory::PolicyDenied,
            ErrorCategory::Internal,
        ] {
            assert_eq!(ErrorCategory::from_tag(category.tag()), Some(category));
        }
        for outcome in [
            Outcome::Succeeded,
            Outcome::Failed,
            Outcome::Cancelled,
            Outcome::OutcomeUnknown,
        ] {
            assert_eq!(Outcome::from_tag(outcome.tag()), Some(outcome));
        }
    }

    #[test]
    fn unknown_tags_are_explicit_none() {
        assert_eq!(ErrorCategory::from_tag("totally_new"), None);
        assert_eq!(Outcome::from_tag("maybe"), None);
    }

    #[test]
    fn error_fields_are_validated() {
        assert_eq!(
            CoreError::new(ErrorCategory::InvalidInput, "", "x"),
            Err(ErrorCategory::InvalidInput)
        );
        let long = "x".repeat(MAX_ERROR_FIELD_LEN + 1);
        assert_eq!(
            CoreError::new(ErrorCategory::Internal, "code", long),
            Err(ErrorCategory::InvalidInput)
        );
        let quota = CoreError::new(
            ErrorCategory::CapacityExceeded,
            CODE_STORAGE_QUOTA_EXCEEDED,
            "session budget exhausted",
        )
        .expect("valid");
        assert_eq!(quota.code, CODE_STORAGE_QUOTA_EXCEEDED);
        assert!(quota.to_string().starts_with("[capacity_exceeded/"));
    }
}
