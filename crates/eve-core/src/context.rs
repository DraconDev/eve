//! Bounded model-context budgeting (EVE-36).
//!
//! See `docs/design/context-budget-v0.md`. Selection is pure: hosts
//! feed replayed fact metadata oldest-first, core returns which facts
//! fit the byte budget. Reduction here never touches the journal —
//! the journal only grows, and compaction summaries are appended
//! entries, not edits.

use crate::ids::BranchId;
use crate::versioning::Sequence;

/// Byte budget for one model-context view. Zero is degenerate but
/// total: only protected entries are admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextBudget {
    pub max_bytes: u64,
}

/// One journaled fact as context-selection metadata. Hosts map real
/// events to these: turn markers, compaction summaries and the
/// session root are `protected`; foreign custom entries are never
/// eligible for summary coverage (a loop concern, not selection's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextEvent {
    pub sequence: Sequence,
    pub branch: BranchId,
    pub bytes: u64,
    pub protected: bool,
}

/// The selected view: admitted facts in original oldest-first order,
// plus exact counts of what the view leaves out. `dropped_events > 0`
/// is the one signal that compaction is due.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContextWindow {
    pub included: Vec<ContextEvent>,
    pub dropped_events: u64,
    pub dropped_bytes: u64,
}

impl ContextBudget {
    /// Admits the most-recent fitting suffix plus every protected
    /// entry. An oversized input is never force-fit and never an
    /// error: the view degrades to protected-only rather than lying
    /// about coverage.
    pub fn select(&self, events: &[ContextEvent]) -> ContextWindow {
        let mut admitted = vec![false; events.len()];
        let mut used = 0u64;
        for (index, event) in events.iter().enumerate().rev() {
            if event.protected || used.saturating_add(event.bytes) <= self.max_bytes {
                admitted[index] = true;
                used = used.saturating_add(event.bytes);
            }
        }
        let mut window = ContextWindow::default();
        for (event, keep) in events.iter().cloned().zip(admitted) {
            if keep {
                window.included.push(event);
            } else {
                window.dropped_events += 1;
                window.dropped_bytes = window.dropped_bytes.saturating_add(event.bytes);
            }
        }
        window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: u64, bytes: u64, protected: bool) -> ContextEvent {
        ContextEvent {
            sequence: Sequence::new(seq).expect("valid"),
            branch: BranchId::new("b").expect("valid"),
            bytes,
            protected,
        }
    }

    fn seqs(window: &ContextWindow) -> Vec<u64> {
        window.included.iter().map(|e| e.sequence.get()).collect()
    }

    #[test]
    fn selects_most_recent_fitting_suffix() {
        let budget = ContextBudget { max_bytes: 10 };
        let events = vec![event(1, 4, false), event(2, 4, false), event(3, 4, false)];
        let window = budget.select(&events);
        assert_eq!(seqs(&window), vec![2, 3]);
        assert_eq!(window.dropped_events, 1);
        assert_eq!(window.dropped_bytes, 4);
    }

    #[test]
    fn protected_entries_always_admit_even_past_budget() {
        let budget = ContextBudget { max_bytes: 3 };
        let events = vec![
            event(1, 100, false),
            event(2, 2, true),
            event(3, 100, false),
        ];
        let window = budget.select(&events);
        assert_eq!(seqs(&window), vec![2], "view degrades, never lies");
        assert_eq!(window.dropped_events, 2);
    }

    #[test]
    fn zero_budget_admits_only_protected() {
        let budget = ContextBudget { max_bytes: 0 };
        let events = vec![event(1, 1, false), event(2, 1, true)];
        let window = budget.select(&events);
        assert_eq!(seqs(&window), vec![2]);
        assert_eq!(window.dropped_events, 1);
    }
}
