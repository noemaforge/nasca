use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::core::gap_summary::{Status, Tally, summarize};

use super::CAPABILITY_LIVE_VERIFICATION;
use super::probe::normalize_grade;

/// Completeness status of one contract element.
///
/// `documented` is accepted as a deserialization alias of [`Self::Known`]
/// (the spelling used by the issue).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletenessStatus {
    /// Evidence exists for the element.
    #[serde(alias = "documented")]
    Known,
    /// Positively established that the element is not there.
    Absent,
    /// Cannot be determined from stored state.
    Unknown,
    /// The capability cannot apply.
    NotApplicable,
}

impl CompletenessStatus {
    /// Stable JSON spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Known => "known",
            Self::Absent => "absent",
            Self::Unknown => "unknown",
            Self::NotApplicable => "not_applicable",
        }
    }
}

impl std::fmt::Display for CompletenessStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One classified contract element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletenessRow {
    /// Owning task id (`route:...`, `schema:...`, `exclude:...`) or
    /// [`WORKSPACE_SUBJECT`].
    pub subject: String,
    /// Capability name (see the `CAPABILITY_*` constants).
    pub capability: String,
    /// Honest classification of the element.
    pub status: CompletenessStatus,
    /// Stable reason/detail, omitted for ordinary documented rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// RFC 6901 pointer of the element, when the location is known: the one
    /// that `openapi.yaml` and `evidence.json` use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<String>,
    /// The pointer that the workspace stores, when it is another one
    /// (`/paths/GET ~1items~1:id` for the emitted `/paths/GET ~1items~1{id}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_pointer: Option<String>,
}

impl CompletenessRow {
    /// The pointer to look up in stored fragments, evidence and drops.
    #[must_use]
    pub fn workspace_pointer(&self) -> Option<&str> {
        self.stored_pointer.as_deref().or(self.pointer.as_deref())
    }
}

/// Per-capability (or overall) completeness counts.
///
/// `denominator = known + unknown`; `absent` and `not_applicable` are
/// excluded. `documented_basis_points` is `known / denominator` rounded
/// half-up, or `0` when the denominator is zero. `by_grade` counts `known`
/// rows by their evidence grade (`static`, `cited`, `inferred`, `observed`,
/// `unspecified`), and `by_reason` counts `absent`/`unknown` rows by reason.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompletenessTally {
    /// Rows with evidence.
    #[serde(default)]
    pub known: usize,
    /// Rows positively established as not there.
    #[serde(default)]
    pub absent: usize,
    /// Rows that cannot be determined.
    #[serde(default)]
    pub unknown: usize,
    /// Rows whose capability cannot apply.
    #[serde(default)]
    pub not_applicable: usize,
    /// `known + unknown` (the documented/missing denominator).
    #[serde(default)]
    pub denominator: usize,
    /// `known / denominator` in basis points, rounded half-up.
    #[serde(default)]
    pub documented_basis_points: u32,
    /// Known rows counted by evidence grade.
    #[serde(default)]
    pub by_grade: BTreeMap<String, usize>,
    /// Absent/unknown rows counted by reason.
    #[serde(default)]
    pub by_reason: BTreeMap<String, usize>,
}

impl CompletenessTally {
    pub(super) fn record(
        &mut self,
        status: CompletenessStatus,
        grade: Option<&str>,
        reason: Option<&str>,
    ) {
        match status {
            CompletenessStatus::Known => {
                self.known += 1;
                let grade = grade.map_or("unspecified", normalize_grade).to_owned();
                *self.by_grade.entry(grade).or_default() += 1;
            }
            CompletenessStatus::Absent => self.absent += 1,
            CompletenessStatus::Unknown => self.unknown += 1,
            CompletenessStatus::NotApplicable => self.not_applicable += 1,
        }
        if matches!(
            status,
            CompletenessStatus::Absent | CompletenessStatus::Unknown
        ) && let Some(reason) = reason
        {
            *self.by_reason.entry(reason.to_owned()).or_default() += 1;
        }
    }

    pub(super) fn finish(&mut self) {
        self.denominator = self.known + self.unknown;
        // One rounding rule for every rate in the workspace report.
        self.documented_basis_points =
            crate::app::Rate::from_counts(self.known, self.denominator).basis_points;
    }
}

/// Status histogram with all four statuses present at zero.
pub(super) fn status_counts() -> BTreeMap<String, usize> {
    BTreeMap::from([
        ("absent".to_owned(), 0usize),
        ("known".to_owned(), 0),
        ("not_applicable".to_owned(), 0),
        ("unknown".to_owned(), 0),
    ])
}

/// Completeness section of [`crate::app::Report`] (issue #102).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletenessReport {
    /// Every classified element, sorted by `(subject, capability)`.
    #[serde(default)]
    pub rows: Vec<CompletenessRow>,
    /// Row counts keyed by status spelling (all four keys are always
    /// present).
    #[serde(default = "status_counts")]
    pub by_status: BTreeMap<String, usize>,
    /// Counts per capability, sorted by capability name.
    #[serde(default)]
    pub by_capability: BTreeMap<String, CompletenessTally>,
    /// Overall counts (equal to the sum of `by_capability`).
    #[serde(default)]
    pub totals: CompletenessTally,
}

impl Default for CompletenessReport {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            by_status: status_counts(),
            by_capability: BTreeMap::new(),
            totals: CompletenessTally::default(),
        }
    }
}

/// Known and unknown elements of one part of a [`CompletenessSummary`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompletenessCount {
    /// Elements with evidence.
    pub known: usize,
    /// Elements that cannot be determined.
    pub unknown: usize,
    /// `known + unknown`.
    pub denominator: usize,
    /// `known / denominator` in basis points, rounded half-up.
    pub documented_basis_points: u32,
}

impl From<Tally> for CompletenessCount {
    fn from(tally: Tally) -> Self {
        let denominator = tally.known + tally.unknown;
        Self {
            known: tally.known,
            unknown: tally.unknown,
            denominator,
            documented_basis_points: crate::app::Rate::from_counts(tally.known, denominator)
                .basis_points,
        }
    }
}

/// A capability with unknown elements.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletenessGap {
    /// Capability name (see the `CAPABILITY_*` constants).
    pub capability: String,
    /// Number of elements that cannot be determined.
    pub unknown: usize,
}

/// The short form of a [`CompletenessReport`], for `assemble` and `verify`
/// (issue #163). `documented` and `live_verification` add up to
/// [`CompletenessReport::totals`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompletenessSummary {
    /// Everything that the source can show.
    pub documented: CompletenessCount,
    /// Operations that a live probe has confirmed, counted apart: before the
    /// first probe run they are all unknown, however complete the contract is.
    pub live_verification: CompletenessCount,
    /// The capabilities behind `documented.unknown`, most unknowns first.
    pub gaps: Vec<CompletenessGap>,
}

impl CompletenessReport {
    /// The short form of this report.
    #[must_use]
    pub fn summary(&self) -> CompletenessSummary {
        let rows = self.rows.iter().map(|row| {
            let status = match row.status {
                CompletenessStatus::Known => Status::Known,
                CompletenessStatus::Absent => Status::Absent,
                CompletenessStatus::Unknown => Status::Unknown,
                CompletenessStatus::NotApplicable => Status::NotApplicable,
            };
            (row.capability.as_str(), status)
        });
        let summary = summarize(rows, &CAPABILITY_LIVE_VERIFICATION);
        CompletenessSummary {
            documented: summary.documented.into(),
            live_verification: summary.probed.into(),
            gaps: summary
                .gaps
                .into_iter()
                .map(|(capability, unknown)| CompletenessGap {
                    capability: capability.to_owned(),
                    unknown,
                })
                .collect(),
        }
    }
}
