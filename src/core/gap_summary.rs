//! What a contract still leaves open, and where (issues #158 and #163).
//!
//! Mirrors `formal/NascaProofs/GapSummary.lean`. Classifying an element
//! ([`crate::completeness`]) is outside the model.

use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Completeness status of one contract element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Evidence exists for the element.
    Known,
    /// Positively established that the element is not there.
    Absent,
    /// Cannot be determined.
    Unknown,
    /// The capability cannot apply.
    NotApplicable,
}

/// How many elements are known, and how many are not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    /// Elements with evidence.
    pub known: usize,
    /// Elements that cannot be determined.
    pub unknown: usize,
}

impl Tally {
    fn record(&mut self, status: Status) {
        match status {
            Status::Known => self.known += 1,
            Status::Unknown => self.unknown += 1,
            Status::Absent | Status::NotApplicable => {}
        }
    }
}

/// The short form of a completeness report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary<C> {
    /// What the source can show.
    pub documented: Tally,
    /// What only a probe of the running service can show.
    pub probed: Tally,
    /// The capabilities with unknown elements and the number of them, most
    /// first, without probing.
    pub gaps: Vec<(C, usize)>,
}

/// Summarize completeness rows. Everything unknown is in the summary: `probed`
/// and `documented` add up to the rows, and the gaps to `documented.unknown`.
#[must_use]
pub fn summarize<C: Ord>(rows: impl IntoIterator<Item = (C, Status)>, probe: &C) -> Summary<C> {
    let mut documented = Tally::default();
    let mut probed = Tally::default();
    let mut unknowns: BTreeMap<C, usize> = BTreeMap::new();
    for (capability, status) in rows {
        if capability == *probe {
            probed.record(status);
            continue;
        }
        documented.record(status);
        if status == Status::Unknown {
            *unknowns.entry(capability).or_default() += 1;
        }
    }
    let mut gaps: Vec<(C, usize)> = unknowns.into_iter().collect();
    // Stable, so equal numbers stay in the order of their capabilities.
    gaps.sort_by_key(|(_, unknown)| Reverse(*unknown));
    Summary {
        documented,
        probed,
        gaps,
    }
}

/// `pointer` below `new` where it was below `old`, or `None` when it was not.
/// Only whole tokens match: `/a/b` is not below `/a/bc`.
#[must_use]
pub fn rebase(old: &str, new: &str, pointer: &str) -> Option<String> {
    let suffix = pointer.strip_prefix(old)?;
    (suffix.is_empty() || suffix.starts_with('/')).then(|| format!("{new}{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_tokens_are_rebased() {
        assert_eq!(rebase("/a/b", "/x", "/a/b/c").as_deref(), Some("/x/c"));
        assert_eq!(rebase("/a/b", "/x", "/a/b").as_deref(), Some("/x"));
        assert_eq!(rebase("/a/b", "/x", "/a/bc"), None);
        assert_eq!(rebase("/a/b", "/x", "/a"), None);
        // The base `/a/` ends in an empty token.
        assert_eq!(rebase("/a/", "/x", "/a/b"), None);
        assert_eq!(rebase("/a/", "/x", "/a//b").as_deref(), Some("/x/b"));
    }
}
