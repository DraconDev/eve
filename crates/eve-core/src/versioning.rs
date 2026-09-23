//! Sequence numbers, schema versions and compatibility rules.
//!
//! Field semantics (normative, see `docs/design/core-contracts.md`):
//!
//! * [`Sequence`] orders facts across ALL branches of one session, starting
//!   at 1. Allocation/gap enforcement belongs to the single journal writer.
//! * [`SchemaVersion`] identifies a record's semantics. V0 accepts only an
//!   exact version match: future versions require an explicit migration or
//!   reader update, never silently incomplete replay.

/// Durable-fact sequence number within a session, across all branches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sequence(u64);

/// Reserved value that is never assigned to a durable fact.
pub const SEQUENCE_RESERVED: u64 = 0;

impl Sequence {
    /// The first valid sequence number.
    pub const FIRST: Sequence = Sequence(1);

    /// Validates a raw value read from a journal or the wire.
    pub const fn new(raw: u64) -> Result<Self, SequenceError> {
        if raw == 0 {
            Err(SequenceError::Reserved)
        } else {
            Ok(Sequence(raw))
        }
    }

    /// Raw numeric form for serialization.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Advances without wrapping or repeating the terminal value.
    pub const fn next(self) -> Result<Sequence, SequenceError> {
        match self.0.checked_add(1) {
            Some(value) => Ok(Sequence(value)),
            None => Err(SequenceError::Exhausted),
        }
    }

    /// True when the journal has reached the terminal sequence value.
    pub const fn is_terminal(self) -> bool {
        self.0 == u64::MAX
    }
}

/// Error for sequence values that violate the contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceError {
    /// Zero is reserved for "no fact" sentinels and is never durable.
    Reserved,
    /// No further unique session sequence can be assigned.
    Exhausted,
}

impl core::fmt::Display for SequenceError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SequenceError::Exhausted => write!(f, "session sequence exhausted"),
            SequenceError::Reserved => {
                write!(f, "sequence 0 is reserved and never assigned")
            }
        }
    }
}

/// Wire/journal schema version with explicit compatibility policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SchemaVersion {
    /// Bump on any breaking change to record shape or semantics.
    pub major: u16,
    /// Backward-compatible revision: a reader accepts the same major
    /// at its own minor or below (plus the v0 previous-version rule).
    pub minor: u16,
}

impl SchemaVersion {
    /// The v0 contract version of the core record surface.
    pub const V0: SchemaVersion = SchemaVersion { major: 0, minor: 1 };

    /// The v1 contract version: same record shape as v0, declared
    /// stable (see `docs/design/compat-matrix-v0.md`). A v1 reader
    /// accepts v0 records under the previous-version rule, so v0
    /// journals replay untouched; a v0 reader accepts v0 only.
    pub const V1: SchemaVersion = SchemaVersion { major: 1, minor: 0 };

    /// Accepts a record version under this reader's version: the
    /// previous-version exception (V1 reads V0), otherwise the same
    /// major at this minor or below. Anything else is refused —
    /// never silently incomplete replay.
    pub fn accepts(&self, candidate: SchemaVersion) -> bool {
        if *self == Self::V1 && candidate == Self::V0 {
            return true;
        }
        self.major == candidate.major && candidate.minor <= self.minor
    }
}

impl core::fmt::Display for SchemaVersion {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_rules() {
        assert_eq!(Sequence::new(0), Err(SequenceError::Reserved));
        assert_eq!(Sequence::FIRST.get(), 1);
        assert_eq!(Sequence::FIRST.next().expect("next").get(), 2);
        let max = Sequence::new(u64::MAX).expect("max is valid");
        assert!(max.is_terminal());
        assert_eq!(max.next(), Err(SequenceError::Exhausted));
    }

    #[test]
    fn ordering_and_equality_are_numeric() {
        let a = Sequence::new(3).expect("valid");
        let b = Sequence::new(4).expect("valid");
        assert!(a < b);
        assert_eq!(a, Sequence::new(3).expect("valid"));
    }

    #[test]
    fn schema_version_compatibility_matrix() {
        // (reader, record, accepted): the v0/v1 matrix from
        // `docs/design/compat-matrix-v0.md`, plus the same-major
        // minor rule. v0 keeps its exact-match behavior; v1 reads
        // the previous version.
        let matrix = [
            (SchemaVersion::V0, SchemaVersion::V0, true),
            (SchemaVersion::V0, SchemaVersion::V1, false),
            (SchemaVersion::V1, SchemaVersion::V0, true),
            (SchemaVersion::V1, SchemaVersion::V1, true),
            (
                SchemaVersion::V1,
                SchemaVersion { major: 2, minor: 0 },
                false,
            ),
            (
                SchemaVersion::V1,
                SchemaVersion { major: 0, minor: 2 },
                false,
            ),
            (
                SchemaVersion { major: 1, minor: 2 },
                SchemaVersion { major: 1, minor: 2 },
                true,
            ),
            (
                SchemaVersion { major: 1, minor: 2 },
                SchemaVersion { major: 1, minor: 1 },
                true,
            ),
            (
                SchemaVersion { major: 1, minor: 1 },
                SchemaVersion { major: 1, minor: 2 },
                false,
            ),
        ];
        for (reader, record, accepted) in matrix {
            assert_eq!(
                reader.accepts(record),
                accepted,
                "reader {reader} vs record {record}"
            );
        }
    }

    #[test]
    fn version_displays_as_major_dot_minor() {
        assert_eq!(SchemaVersion::V0.to_string(), "0.1");
    }
}
