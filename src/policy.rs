//! Policy gates and baselines (issue #106).
//!
//! A policy is the `[policy]` table of a `nasca.toml` file at the repository
//! root (or a file passed with `--policy`). It turns the workspace scorecard
//! (`nasca report`), the read-only citation re-check (`nasca verify`), and
//! route exclusion reasons into explicit pass/fail rules with stable,
//! machine-readable reasons. A baseline recorded from an earlier workspace
//! state lets a team adopt the policy gradually: a metric that was already
//! imperfect may stay where it is, but it may not get worse.
//!
//! # Policy file
//!
//! ```toml
//! [policy]
//! fail_on_stale = true
//! fail_on_type_mismatch = true
//! fail_on_unresolved_mounts = true
//! max_drop_rate_bps = 100
//! min_route_coverage = 95
//! min_response_schema_coverage = 85
//! baseline = ".nasca/baseline.json"
//! ```
//!
//! Every key is optional. Unknown keys are rejected so a typo cannot
//! silently disable a rule; out-of-range values are rejected when the file is
//! loaded.
//!
//! # Rules
//!
//! One violation entry is emitted per failing rule. Rule names, units, and
//! directions are stable (see [`PolicyMetrics`]):
//!
//! | Rule | Unit | Direction |
//! | --- | --- | --- |
//! | `route_coverage` | basis points | at least |
//! | `drop_rate` | basis points | at most |
//! | `response_schema_coverage` | basis points | at least |
//! | `type_mismatches` | count | at most |
//! | `semantic_findings` | count | at most |
//! | `unknown_completeness` | count | at most |
//! | `hygiene_requeues` | count | at most |
//! | `probe_observed` | count | at least |
//! | `stale_citations` | count | at most |
//! | `unresolved_mounts` | count | at most |
//!
//! # Baseline
//!
//! The baseline is a JSON document with `format_version`, the git `commit` and
//! `generated_at` timestamp it was recorded at, the Nasca version, and the
//! metric snapshot. When a baseline is loaded, its value becomes the limit for
//! that metric: the absolute policy limit is not additionally enforced. A
//! metric that was already out of policy is grandfathered, and a value better
//! than the baseline may not regress past it. A baseline that is configured
//! explicitly but missing is a violation (fail closed) unless
//! `allow_regressions_vs_baseline = true`, which ignores a missing baseline
//! without failing.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::app::{Rate, Report};
use crate::completeness::CAPABILITY_RESPONSE_SCHEMA;

/// Default policy file, resolved against the repository root.
pub const DEFAULT_POLICY_FILE: &str = "nasca.toml";

/// Default baseline file, resolved against the repository root.
pub const DEFAULT_BASELINE_FILE: &str = ".nasca/baseline.json";

/// Baseline document format version written by this Nasca.
pub const BASELINE_FORMAT_VERSION: u32 = 1;

/// Adapter exclusion reasons that mean a framework mount could not be
/// resolved (Express mount composition, issue #98). They are counted by the
/// `unresolved_mounts` metric. `router_unresolved` (a Go receiver selector
/// that may be a router but cannot be resolved) is included: its routes are
/// fail-closed exactly like an unresolved mount.
pub const MOUNT_EXCLUSION_REASONS: &[&str] = &[
    "mounted_router_unresolved",
    "router_unresolved",
    "mount_prefix_too_long",
    "mount_prefix_budget_exhausted",
    "mount_prefix_limit_exceeded",
    "mounted_router_cycle",
];

/// Failure while loading or evaluating a policy or baseline.
#[derive(Debug)]
pub enum PolicyError {
    /// The policy or baseline file does not exist.
    NotFound {
        /// Resolved path that was read.
        path: PathBuf,
    },
    /// The policy or baseline file could not be read or written.
    Io {
        /// Resolved path.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The policy file is not valid TOML or does not match the schema.
    Toml(toml::de::Error),
    /// The effective policy could not be rendered as TOML for display.
    TomlSerialize(toml::ser::Error),
    /// A policy value is out of range or contradictory.
    Invalid {
        /// Config key (or field) that was rejected.
        field: &'static str,
        /// Human-readable reason.
        reason: String,
    },
    /// The baseline file is not valid JSON or does not match the schema.
    Json {
        /// Resolved path.
        path: PathBuf,
        /// Underlying JSON error.
        source: serde_json::Error,
    },
    /// The baseline was written by a newer/unknown format version.
    UnsupportedBaselineVersion {
        /// Resolved path.
        path: PathBuf,
        /// Version found in the document.
        found: u32,
    },
    /// A recorded rate is self-inconsistent: `basis_points` does not equal
    /// `Rate::from_counts(numerator, denominator).basis_points`.
    InvalidBaselineRate {
        /// Resolved path.
        path: PathBuf,
        /// Metric name (`route_coverage`, `drop_rate`, `response_schema_coverage`).
        field: &'static str,
        /// `basis_points` stored in the document.
        stored: u32,
        /// Basis points the stored counts produce.
        expected: u32,
    },
}

impl PolicyError {
    /// Stable snake_case error code for CLI `--json` error envelopes.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotFound { .. } | Self::Io { .. } => "policy_io",
            Self::Toml(_) | Self::TomlSerialize(_) | Self::Invalid { .. } => "invalid_policy",
            Self::Json { .. }
            | Self::UnsupportedBaselineVersion { .. }
            | Self::InvalidBaselineRate { .. } => "invalid_baseline",
        }
    }
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { path } => write!(f, "policy file {} does not exist", path.display()),
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::Toml(err) => write!(f, "invalid policy TOML: {err}"),
            Self::TomlSerialize(err) => write!(f, "could not render policy TOML: {err}"),
            Self::Invalid { field, reason } => write!(f, "invalid policy value {field}: {reason}"),
            Self::Json { path, source } => {
                write!(f, "invalid baseline JSON {}: {source}", path.display())
            }
            Self::UnsupportedBaselineVersion { path, found } => write!(
                f,
                "baseline {} has format_version {found}; this Nasca reads version {BASELINE_FORMAT_VERSION}",
                path.display()
            ),
            Self::InvalidBaselineRate {
                path,
                field,
                stored,
                expected,
            } => write!(
                f,
                "baseline {} has inconsistent {field}.basis_points: stored {stored}, \
                 counts give {expected}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for PolicyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Toml(err) => Some(err),
            Self::TomlSerialize(err) => Some(err),
            Self::Json { source, .. } => Some(source),
            Self::NotFound { .. }
            | Self::Invalid { .. }
            | Self::UnsupportedBaselineVersion { .. }
            | Self::InvalidBaselineRate { .. } => None,
        }
    }
}

/// The `[policy]` table: thresholds, toggles, and baseline selection.
///
/// All limits are optional; an unset rule is not enforced. Percent limits are
/// `0..=100` and converted to basis points for evaluation; `*_bps` limits are
/// already basis points (`0..=10_000`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PolicyConfig {
    /// Fail when stored citations no longer verify.
    pub fail_on_stale: bool,
    /// Fail when stored schema fragments disagree with source type metadata.
    /// Equivalent to `max_type_mismatches = 0` and takes precedence over it.
    pub fail_on_type_mismatch: bool,
    /// Fail when discovery excluded a route because a framework mount could
    /// not be resolved (see [`MOUNT_EXCLUSION_REASONS`]).
    pub fail_on_unresolved_mounts: bool,
    /// Drop-rate ceiling in basis points (`dropped / proposed`).
    #[serde(alias = "max_drop_rate_bp")]
    pub max_drop_rate_bps: Option<u32>,
    /// Route coverage floor as a percentage (`done / (done + pending + claimed)`).
    pub min_route_coverage: Option<u32>,
    /// Response-schema completeness floor as a percentage
    /// (`known / (known + unknown)` over the `response_schema` capability).
    pub min_response_schema_coverage: Option<u32>,
    /// Type-mismatch finding ceiling (ignored when `fail_on_type_mismatch`).
    pub max_type_mismatches: Option<usize>,
    /// Semantic-check finding ceiling.
    pub max_semantic_findings: Option<usize>,
    /// Open hygiene requeue ceiling (`pending + claimed` requeue tasks).
    pub max_hygiene_requeues: Option<usize>,
    /// Unknown completeness row ceiling (`completeness.by_status.unknown`).
    pub max_unknown_completeness: Option<usize>,
    /// Require at least one `observed` evidence element.
    pub require_probe_observed: bool,
    /// Baseline path (relative to the repository root).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline: Option<PathBuf>,
    /// Report the baseline but never fail a regression against it; also
    /// ignores a missing baseline without failing.
    pub allow_regressions_vs_baseline: bool,
}

/// TOML document shape: exactly `[policy]` (unknown top-level tables are
/// rejected so a misspelled section cannot silently disable the gate).
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyDocument {
    #[serde(default)]
    policy: Option<PolicyConfig>,
}

/// Serialization wrapper for `nasca policy show`.
#[derive(Serialize)]
struct PolicyDocumentOut<'a> {
    policy: &'a PolicyConfig,
}

impl PolicyConfig {
    /// Parse and validate a policy TOML document.
    ///
    /// A document without a `[policy]` table yields the default (empty)
    /// policy. Unknown keys inside `[policy]` are rejected.
    pub fn from_toml_str(text: &str) -> Result<Self, PolicyError> {
        let document: PolicyDocument = toml::from_str(text).map_err(PolicyError::Toml)?;
        let policy = document.policy.unwrap_or_default();
        policy.validate()?;
        Ok(policy)
    }

    /// Read and validate a policy file.
    pub fn from_path(path: &Path) -> Result<Self, PolicyError> {
        let text = fs::read_to_string(path).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => PolicyError::NotFound {
                path: path.to_path_buf(),
            },
            _ => PolicyError::Io {
                path: path.to_path_buf(),
                source,
            },
        })?;
        Self::from_toml_str(&text)
    }

    /// Read the policy at `path` (or the default file), resolving relative
    /// paths against `repo_root`.
    pub fn load(repo_root: &Path, path: Option<&Path>) -> Result<(Self, PathBuf), PolicyError> {
        let resolved = resolve_policy_path(repo_root, path);
        let policy = Self::from_path(&resolved)?;
        Ok((policy, resolved))
    }

    /// Read the policy at `path`, falling back to the default (empty) policy
    /// when the *default* file does not exist.
    ///
    /// An explicitly supplied path must exist (a typo is not silently
    /// ignored); parse, I/O, and validation errors are always returned.
    pub fn load_optional(
        repo_root: &Path,
        path: Option<&Path>,
    ) -> Result<(Self, PathBuf), PolicyError> {
        let resolved = resolve_policy_path(repo_root, path);
        match Self::from_path(&resolved) {
            Ok(policy) => Ok((policy, resolved)),
            Err(PolicyError::NotFound { .. }) if path.is_none() => Ok((Self::default(), resolved)),
            Err(err) => Err(err),
        }
    }

    /// Where the baseline for this policy lives, and whether it is required.
    ///
    /// An explicit `--baseline` path or a `baseline` key is required (missing
    /// fails closed); with neither, `.nasca/baseline.json` is used when it
    /// exists and is optional otherwise. `allow_regressions_vs_baseline =
    /// true` ignores a missing baseline without failing.
    #[must_use]
    pub fn baseline_location(
        &self,
        repo_root: &Path,
        override_path: Option<&Path>,
    ) -> BaselineLocation {
        if let Some(path) = override_path {
            return BaselineLocation {
                path: resolve_against(repo_root, path),
                required: true,
            };
        }
        if let Some(path) = &self.baseline {
            return BaselineLocation {
                path: resolve_against(repo_root, path),
                required: true,
            };
        }
        BaselineLocation {
            path: repo_root.join(DEFAULT_BASELINE_FILE),
            required: false,
        }
    }

    /// Serialize the effective configuration as a `[policy]` TOML document.
    pub fn to_toml(&self) -> Result<String, PolicyError> {
        toml::to_string_pretty(&PolicyDocumentOut { policy: self })
            .map_err(PolicyError::TomlSerialize)
    }

    /// Reject out-of-range limits and empty baseline paths.
    pub fn validate(&self) -> Result<(), PolicyError> {
        if let Some(bps) = self.max_drop_rate_bps
            && bps > 10_000
        {
            return Err(PolicyError::Invalid {
                field: "max_drop_rate_bps",
                reason: format!("must be 0..=10000 basis points, got {bps}"),
            });
        }
        for (field, value) in [
            ("min_route_coverage", self.min_route_coverage),
            (
                "min_response_schema_coverage",
                self.min_response_schema_coverage,
            ),
        ] {
            if let Some(percent) = value
                && percent > 100
            {
                return Err(PolicyError::Invalid {
                    field,
                    reason: format!("must be 0..=100 percent, got {percent}"),
                });
            }
        }
        if let Some(path) = &self.baseline
            && path.as_os_str().is_empty()
        {
            return Err(PolicyError::Invalid {
                field: "baseline",
                reason: "must not be empty".to_owned(),
            });
        }
        Ok(())
    }

    /// Evaluate the configured rules and, when supplied, the baseline.
    ///
    /// `baseline` is [`BaselineState::Loaded`] when a baseline document was
    /// read, [`BaselineState::Missing`] when a required baseline is absent,
    /// and [`BaselineState::NotConfigured`] when no baseline applies.
    ///
    /// A loaded baseline becomes the limit for each metric (the absolute
    /// policy limit is not additionally enforced). A baseline rate with a
    /// zero denominator carries no measurement, so it yields no baseline
    /// limit and the policy limit still applies. With
    /// `allow_regressions_vs_baseline = true` the baseline is echoed in the
    /// report but not compared, and a missing baseline is ignored without
    /// failing.
    #[must_use]
    pub fn evaluate(&self, current: &PolicyMetrics, baseline: BaselineState<'_>) -> PolicyReport {
        let loaded = match baseline {
            BaselineState::Loaded(baseline) => Some(baseline),
            BaselineState::Missing { .. } | BaselineState::NotConfigured => None,
        };
        let compare = loaded.filter(|_| !self.allow_regressions_vs_baseline);
        let commit = loaded
            .map(|baseline| baseline.commit.as_str())
            .filter(|commit| !commit.is_empty());
        let base_count = |metric: &dyn Fn(&PolicyMetrics) -> u64| {
            compare.map(|baseline| metric(&baseline.metrics))
        };
        // A rate with no observations (denominator 0) is not a measured
        // baseline: it yields no baseline limit, so the policy limit still
        // applies instead of being disabled (at least) or pinned to zero
        // (at most).
        let base_rate = |metric: &dyn Fn(&PolicyMetrics) -> Rate| {
            compare
                .map(|baseline| metric(&baseline.metrics))
                .filter(|rate| rate.denominator > 0)
                .map(|rate| u64::from(rate.basis_points))
        };
        let mut violations = Vec::new();

        let mut rule = |input: RuleInput| {
            evaluate_rule(input, commit, &mut violations);
        };

        rule(RuleInput::at_least(
            "route_coverage",
            "route coverage",
            Unit::BasisPoints,
            u64::from(current.route_coverage.basis_points),
            self.min_route_coverage
                .map(|percent| u64::from(percent) * 100),
            base_rate(&|metrics: &PolicyMetrics| metrics.route_coverage),
        ));

        rule(RuleInput::at_most(
            "drop_rate",
            "drop rate",
            Unit::BasisPoints,
            u64::from(current.drop_rate.basis_points),
            self.max_drop_rate_bps.map(u64::from),
            base_rate(&|metrics: &PolicyMetrics| metrics.drop_rate),
        ));

        rule(RuleInput::at_least(
            "response_schema_coverage",
            "response schema coverage",
            Unit::BasisPoints,
            u64::from(current.response_schema_coverage.basis_points),
            self.min_response_schema_coverage
                .map(|percent| u64::from(percent) * 100),
            base_rate(&|metrics: &PolicyMetrics| metrics.response_schema_coverage),
        ));

        let type_limit = if self.fail_on_type_mismatch {
            Some(0)
        } else {
            self.max_type_mismatches.map(as_u64)
        };
        rule(RuleInput::at_most(
            "type_mismatches",
            "type mismatches",
            Unit::Count,
            as_u64(current.type_mismatches),
            type_limit,
            base_count(&|metrics: &PolicyMetrics| as_u64(metrics.type_mismatches)),
        ));

        rule(RuleInput::at_most(
            "semantic_findings",
            "semantic findings",
            Unit::Count,
            as_u64(current.semantic_findings),
            self.max_semantic_findings.map(as_u64),
            base_count(&|metrics: &PolicyMetrics| as_u64(metrics.semantic_findings)),
        ));

        rule(RuleInput::at_most(
            "unknown_completeness",
            "unknown completeness rows",
            Unit::Count,
            as_u64(current.unknown_completeness),
            self.max_unknown_completeness.map(as_u64),
            base_count(&|metrics: &PolicyMetrics| as_u64(metrics.unknown_completeness)),
        ));

        rule(RuleInput::at_most(
            "hygiene_requeues",
            "open hygiene requeues",
            Unit::Count,
            as_u64(current.hygiene_requeues),
            self.max_hygiene_requeues.map(as_u64),
            base_count(&|metrics: &PolicyMetrics| as_u64(metrics.hygiene_requeues)),
        ));

        rule(RuleInput::at_least(
            "probe_observed",
            "observed evidence",
            Unit::Count,
            as_u64(current.observed_evidence),
            self.require_probe_observed.then_some(1),
            base_count(&|metrics: &PolicyMetrics| as_u64(metrics.observed_evidence)),
        ));

        rule(RuleInput::at_most(
            "stale_citations",
            "stale citations",
            Unit::Count,
            as_u64(current.stale_citations),
            self.fail_on_stale.then_some(0),
            base_count(&|metrics: &PolicyMetrics| as_u64(metrics.stale_citations)),
        ));

        rule(RuleInput::at_most(
            "unresolved_mounts",
            "unresolved mounts",
            Unit::Count,
            as_u64(current.unresolved_mounts),
            self.fail_on_unresolved_mounts.then_some(0),
            base_count(&|metrics: &PolicyMetrics| as_u64(metrics.unresolved_mounts)),
        ));

        if let BaselineState::Missing { path } = baseline
            && !self.allow_regressions_vs_baseline
        {
            violations.push(PolicyViolation {
                rule: "baseline".to_owned(),
                limit: serde_json::json!("present"),
                actual: serde_json::json!("missing"),
                source: "config".to_owned(),
                message: format!(
                    "baseline file {} does not exist; run `nasca policy baseline` or remove \
                     `baseline` from the policy",
                    path.display()
                ),
            });
        }

        PolicyReport {
            passed: violations.is_empty(),
            violations,
            baseline: loaded.cloned(),
            current: current.clone(),
        }
    }
}

fn as_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// Resolve a policy path against the repository root (`None` = default file).
fn resolve_policy_path(repo_root: &Path, path: Option<&Path>) -> PathBuf {
    path.map_or_else(
        || repo_root.join(DEFAULT_POLICY_FILE),
        |path| resolve_against(repo_root, path),
    )
}

/// Resolve `path` against `repo_root` unless it is already absolute.
fn resolve_against(repo_root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo_root.join(path)
    }
}

/// Current git `HEAD` of the repository that tracks `repo`, or an empty
/// string when git is unavailable, `repo` is not in a work tree, or `repo`
/// is inside a repository that does not track it (issue #153).
#[must_use]
pub fn git_head(repo: &Path) -> String {
    crate::io::git_repo::GitLocation::of(repo).head()
}

/// Where a baseline document would be read from or written to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineLocation {
    /// Resolved path.
    pub path: PathBuf,
    /// Whether a missing file is a policy violation (explicitly configured)
    /// rather than "no baseline".
    pub required: bool,
}

/// Baseline input to [`PolicyConfig::evaluate`].
#[derive(Debug, Clone, Copy)]
pub enum BaselineState<'a> {
    /// No baseline applies (not configured, or optional and absent).
    NotConfigured,
    /// A baseline was configured but the file does not exist.
    Missing {
        /// Resolved baseline path.
        path: &'a Path,
    },
    /// A baseline document was read.
    Loaded(&'a Baseline),
}

/// Metric snapshot the policy evaluates: every rate is a [`Rate`] so JSON
/// carries exact counts plus rounded basis points.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyMetrics {
    /// Verified routes over claimable route work
    /// (`done / (done + pending + claimed)`).
    pub route_coverage: Rate,
    /// Citation-gate drop rate (`dropped / (kept + dropped)`).
    pub drop_rate: Rate,
    /// Response-schema completeness (`known / (known + unknown)`).
    pub response_schema_coverage: Rate,
    /// Type-mismatch findings.
    pub type_mismatches: usize,
    /// Semantic-check findings.
    pub semantic_findings: usize,
    /// Completeness rows classified `unknown`.
    pub unknown_completeness: usize,
    /// Open hygiene requeues (`pending + claimed`).
    pub hygiene_requeues: usize,
    /// Kept elements graded `observed:N`.
    pub observed_evidence: usize,
    /// Stored citations that no longer verify against the working tree.
    pub stale_citations: usize,
    /// Routes excluded for an unresolved or dropped mount.
    pub unresolved_mounts: usize,
}

impl Default for PolicyMetrics {
    fn default() -> Self {
        Self {
            route_coverage: Rate::from_counts(0, 0),
            drop_rate: Rate::from_counts(0, 0),
            response_schema_coverage: Rate::from_counts(0, 0),
            type_mismatches: 0,
            semantic_findings: 0,
            unknown_completeness: 0,
            hygiene_requeues: 0,
            observed_evidence: 0,
            stale_citations: 0,
            unresolved_mounts: 0,
        }
    }
}

impl PolicyMetrics {
    /// Project a workspace [`Report`] plus the number of stale citations from
    /// the read-only re-verification plan.
    #[must_use]
    pub fn from_report(report: &Report, stale_citations: usize) -> Self {
        let route_coverage = &report.route_coverage;
        let claimable = route_coverage
            .done
            .saturating_add(route_coverage.pending)
            .saturating_add(route_coverage.claimed);
        let response_schema = report
            .completeness
            .by_capability
            .get(CAPABILITY_RESPONSE_SCHEMA);
        let unresolved_mounts = MOUNT_EXCLUSION_REASONS
            .iter()
            .map(|reason| {
                route_coverage
                    .excluded_reasons
                    .get(*reason)
                    .copied()
                    .unwrap_or(0)
            })
            .sum();
        Self {
            route_coverage: Rate::from_counts(route_coverage.done, claimable),
            drop_rate: report.drop_rate.rate,
            response_schema_coverage: response_schema.map_or_else(
                || Rate::from_counts(0, 0),
                |tally| Rate::from_counts(tally.known, tally.denominator),
            ),
            type_mismatches: report.type_mismatches.total,
            semantic_findings: report.semantic_findings.total,
            unknown_completeness: report
                .completeness
                .by_status
                .get("unknown")
                .copied()
                .unwrap_or(0),
            hygiene_requeues: report
                .hygiene
                .pending
                .saturating_add(report.hygiene.claimed),
            observed_evidence: report.evidence_mix.observed,
            stale_citations,
            unresolved_mounts,
        }
    }

    /// One-line `name=value` summary used by human-readable output.
    #[must_use]
    pub fn summary_line(&self) -> String {
        format!(
            "route_coverage={}bp drop_rate={}bp response_schema_coverage={}bp \
             type_mismatches={} semantic_findings={} unknown_completeness={} \
             hygiene_requeues={} observed_evidence={} stale_citations={} \
             unresolved_mounts={}",
            self.route_coverage.basis_points,
            self.drop_rate.basis_points,
            self.response_schema_coverage.basis_points,
            self.type_mismatches,
            self.semantic_findings,
            self.unknown_completeness,
            self.hygiene_requeues,
            self.observed_evidence,
            self.stale_citations,
            self.unresolved_mounts,
        )
    }
}

/// Recorded metric snapshot a policy can compare against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Baseline {
    /// Document format version ([`BASELINE_FORMAT_VERSION`]).
    pub format_version: u32,
    /// Git `HEAD` when the baseline was recorded (empty outside git).
    pub commit: String,
    /// Recording timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub generated_at: String,
    /// Nasca version that recorded it.
    pub nasca_version: String,
    /// Recorded metrics.
    pub metrics: PolicyMetrics,
}

impl Baseline {
    /// Build a baseline document from a metric snapshot.
    #[must_use]
    pub fn new(
        commit: impl Into<String>,
        generated_at: impl Into<String>,
        nasca_version: impl Into<String>,
        metrics: PolicyMetrics,
    ) -> Self {
        Self {
            format_version: BASELINE_FORMAT_VERSION,
            commit: commit.into(),
            generated_at: generated_at.into(),
            nasca_version: nasca_version.into(),
            metrics,
        }
    }

    /// Read and validate a baseline document.
    ///
    /// Every recorded rate must be self-consistent: `basis_points` must equal
    /// `Rate::from_counts(numerator, denominator).basis_points`, so a
    /// hand-edited baseline cannot smuggle in a limit the counts do not
    /// support.
    pub fn read(path: &Path) -> Result<Self, PolicyError> {
        let text = fs::read_to_string(path).map_err(|source| match source.kind() {
            std::io::ErrorKind::NotFound => PolicyError::NotFound {
                path: path.to_path_buf(),
            },
            _ => PolicyError::Io {
                path: path.to_path_buf(),
                source,
            },
        })?;
        let baseline: Self = serde_json::from_str(&text).map_err(|source| PolicyError::Json {
            path: path.to_path_buf(),
            source,
        })?;
        if baseline.format_version != BASELINE_FORMAT_VERSION {
            return Err(PolicyError::UnsupportedBaselineVersion {
                path: path.to_path_buf(),
                found: baseline.format_version,
            });
        }
        baseline.validate_rates(path)?;
        Ok(baseline)
    }

    /// Check that every recorded rate's `basis_points` matches its counts.
    fn validate_rates(&self, path: &Path) -> Result<(), PolicyError> {
        let metrics = &self.metrics;
        let rates = [
            ("route_coverage", metrics.route_coverage),
            ("drop_rate", metrics.drop_rate),
            ("response_schema_coverage", metrics.response_schema_coverage),
        ];
        for (field, rate) in rates {
            let expected = Rate::from_counts(rate.numerator, rate.denominator).basis_points;
            if rate.basis_points != expected {
                return Err(PolicyError::InvalidBaselineRate {
                    path: path.to_path_buf(),
                    field,
                    stored: rate.basis_points,
                    expected,
                });
            }
        }
        Ok(())
    }

    /// Write the baseline as pretty JSON with a trailing newline, creating
    /// parent directories. Refuses to write a self-inconsistent rate.
    pub fn write(&self, path: &Path) -> Result<(), PolicyError> {
        self.validate_rates(path)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| PolicyError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut rendered =
            serde_json::to_string_pretty(self).map_err(|source| PolicyError::Json {
                path: path.to_path_buf(),
                source,
            })?;
        rendered.push('\n');
        fs::write(path, rendered).map_err(|source| PolicyError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// Structured result of a policy evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyReport {
    /// True when no rule was violated.
    pub passed: bool,
    /// One entry per violated rule, in stable rule order.
    pub violations: Vec<PolicyViolation>,
    /// Baseline loaded for this evaluation. Echoed even when
    /// `allow_regressions_vs_baseline` prevents comparison; omitted when no
    /// baseline was loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline: Option<Baseline>,
    /// Metrics the policy was evaluated against.
    pub current: PolicyMetrics,
}

/// One violated policy rule with its allowed and actual values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyViolation {
    /// Stable rule name (a [`PolicyMetrics`] field, or `baseline`).
    pub rule: String,
    /// Allowed value (number, or a string for `baseline`).
    pub limit: serde_json::Value,
    /// Actual value (number, or a string for `baseline`).
    pub actual: serde_json::Value,
    /// Where the effective limit came from: `policy`, `baseline`, or `config`.
    pub source: String,
    /// Human-readable explanation.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    AtMost,
    AtLeast,
}

#[derive(Debug, Clone, Copy)]
enum Unit {
    BasisPoints,
    Count,
}

impl Unit {
    fn render(self, value: u64) -> String {
        match self {
            Self::BasisPoints => format!("{value} bps ({:.1}%)", value as f64 / 100.0),
            Self::Count => value.to_string(),
        }
    }
}

struct RuleInput {
    rule: &'static str,
    label: &'static str,
    unit: Unit,
    direction: Direction,
    actual: u64,
    policy_limit: Option<u64>,
    baseline_limit: Option<u64>,
}

impl RuleInput {
    fn at_most(
        rule: &'static str,
        label: &'static str,
        unit: Unit,
        actual: u64,
        policy_limit: Option<u64>,
        baseline_limit: Option<u64>,
    ) -> Self {
        Self {
            rule,
            label,
            unit,
            direction: Direction::AtMost,
            actual,
            policy_limit,
            baseline_limit,
        }
    }

    fn at_least(
        rule: &'static str,
        label: &'static str,
        unit: Unit,
        actual: u64,
        policy_limit: Option<u64>,
        baseline_limit: Option<u64>,
    ) -> Self {
        Self {
            rule,
            label,
            unit,
            direction: Direction::AtLeast,
            actual,
            policy_limit,
            baseline_limit,
        }
    }
}

fn evaluate_rule(input: RuleInput, commit: Option<&str>, violations: &mut Vec<PolicyViolation>) {
    // A loaded baseline becomes the limit for its metric: the absolute policy
    // limit is not additionally enforced. That is what "fail only on
    // regressions" means - a value already out of policy at baseline time is
    // grandfathered, and a value better than the baseline may not regress past
    // it.
    let effective = match input.baseline_limit {
        Some(baseline) => Some((baseline, "baseline")),
        None => input.policy_limit.map(|policy| (policy, "policy")),
    };
    let Some((limit, source)) = effective else {
        return;
    };
    let violated = match input.direction {
        Direction::AtMost => input.actual > limit,
        Direction::AtLeast => input.actual < limit,
    };
    if !violated {
        return;
    }
    let mut message = match input.direction {
        Direction::AtMost => format!(
            "{} {} exceeds the limit {}",
            input.label,
            input.unit.render(input.actual),
            input.unit.render(limit)
        ),
        Direction::AtLeast => format!(
            "{} {} is below the limit {}",
            input.label,
            input.unit.render(input.actual),
            input.unit.render(limit)
        ),
    };
    if source == "baseline" {
        match commit {
            Some(commit) => message.push_str(&format!(" (baseline at commit {commit})")),
            None => message.push_str(" (baseline)"),
        }
    }
    violations.push(PolicyViolation {
        rule: input.rule.to_owned(),
        limit: serde_json::json!(limit),
        actual: serde_json::json!(input.actual),
        source: source.to_owned(),
        message,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics() -> PolicyMetrics {
        PolicyMetrics {
            route_coverage: Rate::from_counts(9, 10),
            drop_rate: Rate::from_counts(1, 20),
            response_schema_coverage: Rate::from_counts(8, 10),
            type_mismatches: 1,
            semantic_findings: 2,
            unknown_completeness: 3,
            hygiene_requeues: 4,
            observed_evidence: 1,
            stale_citations: 1,
            unresolved_mounts: 2,
        }
    }

    fn baseline_from(metrics: PolicyMetrics) -> Baseline {
        Baseline::new("abc123", "2026-12-19T00:00:00Z", "0.1.1", metrics)
    }

    fn evaluate(policy: &PolicyConfig, current: &PolicyMetrics) -> PolicyReport {
        policy.evaluate(current, BaselineState::NotConfigured)
    }

    fn rules(report: &PolicyReport) -> Vec<&str> {
        report
            .violations
            .iter()
            .map(|violation| violation.rule.as_str())
            .collect()
    }

    // ---- config parsing -------------------------------------------------

    #[test]
    fn policy_defaults_are_empty() {
        let policy = PolicyConfig::from_toml_str("").expect("empty document");
        assert_eq!(policy, PolicyConfig::default());
        assert!(!policy.fail_on_stale);
        assert_eq!(policy.max_drop_rate_bps, None);
        assert_eq!(policy.baseline, None);
    }

    #[test]
    fn policy_overrides_and_issue_example_parse() {
        let policy = PolicyConfig::from_toml_str(
            r#"
[policy]
fail_on_stale = true
fail_on_type_mismatch = true
fail_on_unresolved_mounts = true
max_drop_rate_bps = 100
min_route_coverage = 95
min_response_schema_coverage = 85
baseline = ".nasca/baseline.json"
"#,
        )
        .expect("parse issue example");
        assert!(policy.fail_on_stale);
        assert!(policy.fail_on_type_mismatch);
        assert!(policy.fail_on_unresolved_mounts);
        assert_eq!(policy.max_drop_rate_bps, Some(100));
        assert_eq!(policy.min_route_coverage, Some(95));
        assert_eq!(policy.min_response_schema_coverage, Some(85));
        assert_eq!(policy.baseline, Some(PathBuf::from(".nasca/baseline.json")));
        assert!(!policy.allow_regressions_vs_baseline);
    }

    #[test]
    fn policy_extension_keys_and_drop_rate_alias_parse() {
        let policy = PolicyConfig::from_toml_str(
            r#"
[policy]
max_drop_rate_bp = 50
max_type_mismatches = 2
max_semantic_findings = 3
max_hygiene_requeues = 4
max_unknown_completeness = 5
require_probe_observed = true
allow_regressions_vs_baseline = true
"#,
        )
        .expect("parse extensions");
        assert_eq!(policy.max_drop_rate_bps, Some(50));
        assert_eq!(policy.max_type_mismatches, Some(2));
        assert_eq!(policy.max_semantic_findings, Some(3));
        assert_eq!(policy.max_hygiene_requeues, Some(4));
        assert_eq!(policy.max_unknown_completeness, Some(5));
        assert!(policy.require_probe_observed);
        assert!(policy.allow_regressions_vs_baseline);
    }

    #[test]
    fn policy_rejects_unknown_keys() {
        let err =
            PolicyConfig::from_toml_str("[policy]\nmax_drop_rate = 1\n").expect_err("unknown key");
        assert!(matches!(err, PolicyError::Toml(_)), "{err}");
        assert!(err.to_string().contains("max_drop_rate"));
    }

    #[test]
    fn policy_rejects_misspelled_section() {
        // A misspelled table must not silently disable the whole gate.
        let err = PolicyConfig::from_toml_str("[polcy]\nmin_route_coverage = 95\n")
            .expect_err("misspelled section");
        assert!(matches!(err, PolicyError::Toml(_)), "{err}");
        assert!(err.to_string().contains("polcy"), "{err}");
    }

    #[test]
    fn policy_rejects_malformed_toml() {
        let err = PolicyConfig::from_toml_str("[policy\n").expect_err("malformed");
        assert!(matches!(err, PolicyError::Toml(_)), "{err}");
    }

    #[test]
    fn policy_rejects_out_of_range_values() {
        for (text, field) in [
            ("[policy]\nmax_drop_rate_bps = 10001\n", "max_drop_rate_bps"),
            ("[policy]\nmin_route_coverage = 101\n", "min_route_coverage"),
            (
                "[policy]\nmin_response_schema_coverage = 101\n",
                "min_response_schema_coverage",
            ),
            ("[policy]\nbaseline = \"\"\n", "baseline"),
        ] {
            let err = PolicyConfig::from_toml_str(text).expect_err(field);
            assert!(matches!(err, PolicyError::Invalid { .. }), "{err}");
            assert!(err.to_string().contains(field), "{err}");
        }
    }

    #[test]
    fn policy_missing_file_is_not_found_and_optional_loads_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let err = PolicyConfig::load(dir.path(), None).expect_err("missing");
        assert!(matches!(err, PolicyError::NotFound { .. }));
        assert_eq!(err.code(), "policy_io");
        let (policy, path) = PolicyConfig::load_optional(dir.path(), None).expect("optional");
        assert_eq!(policy, PolicyConfig::default());
        assert_eq!(path, dir.path().join(DEFAULT_POLICY_FILE));
        // An explicit path must exist: a typo is not silently ignored.
        let err = PolicyConfig::load_optional(dir.path(), Some(Path::new("typo.toml")))
            .expect_err("explicit missing path");
        assert!(matches!(err, PolicyError::NotFound { .. }));
    }

    #[test]
    fn policy_show_round_trips_through_toml() {
        let policy = PolicyConfig {
            max_drop_rate_bps: Some(100),
            min_route_coverage: Some(95),
            baseline: Some(PathBuf::from("baseline.json")),
            ..PolicyConfig::default()
        };
        let rendered = policy.to_toml().expect("serialize");
        let reparsed = PolicyConfig::from_toml_str(&rendered).expect("parse back");
        assert_eq!(policy, reparsed);
    }

    // ---- per-rule pass/fail --------------------------------------------

    #[test]
    fn drop_rate_rule_passes_at_limit_and_fails_above() {
        let policy = PolicyConfig {
            max_drop_rate_bps: Some(500),
            ..PolicyConfig::default()
        };
        let mut current = metrics();
        current.drop_rate = Rate::from_counts(5, 100); // 500 bps
        assert!(evaluate(&policy, &current).passed);
        current.drop_rate = Rate::from_counts(6, 100); // 600 bps
        let report = evaluate(&policy, &current);
        assert!(!report.passed);
        assert_eq!(rules(&report), ["drop_rate"]);
        assert_eq!(report.violations[0].limit, serde_json::json!(500));
        assert_eq!(report.violations[0].actual, serde_json::json!(600));
        assert_eq!(report.violations[0].source, "policy");
    }

    #[test]
    fn route_coverage_rule_converts_percent_and_fails_below() {
        let policy = PolicyConfig {
            min_route_coverage: Some(95),
            ..PolicyConfig::default()
        };
        let mut current = metrics();
        current.route_coverage = Rate::from_counts(95, 100);
        assert!(evaluate(&policy, &current).passed);
        current.route_coverage = Rate::from_counts(94, 100);
        let report = evaluate(&policy, &current);
        assert_eq!(rules(&report), ["route_coverage"]);
        assert_eq!(report.violations[0].limit, serde_json::json!(9500));
        assert_eq!(report.violations[0].actual, serde_json::json!(9400));
    }

    #[test]
    fn response_schema_coverage_rule_fails_below() {
        let policy = PolicyConfig {
            min_response_schema_coverage: Some(85),
            ..PolicyConfig::default()
        };
        let mut current = metrics();
        current.response_schema_coverage = Rate::from_counts(84, 100);
        assert_eq!(
            rules(&evaluate(&policy, &current)),
            ["response_schema_coverage"]
        );
        current.response_schema_coverage = Rate::from_counts(85, 100);
        assert!(evaluate(&policy, &current).passed);
    }

    #[test]
    fn boolean_rules_fail_on_any_occurrence() {
        let policy = PolicyConfig {
            fail_on_stale: true,
            fail_on_type_mismatch: true,
            fail_on_unresolved_mounts: true,
            ..PolicyConfig::default()
        };
        let mut current = metrics();
        current.stale_citations = 0;
        current.type_mismatches = 0;
        current.unresolved_mounts = 0;
        assert!(evaluate(&policy, &current).passed);
        current.stale_citations = 1;
        current.type_mismatches = 1;
        current.unresolved_mounts = 1;
        let report = evaluate(&policy, &current);
        assert_eq!(
            rules(&report),
            ["type_mismatches", "stale_citations", "unresolved_mounts"]
        );
    }

    #[test]
    fn count_rules_fail_above_their_limits() {
        let policy = PolicyConfig {
            max_type_mismatches: Some(1),
            max_semantic_findings: Some(1),
            max_hygiene_requeues: Some(1),
            max_unknown_completeness: Some(1),
            ..PolicyConfig::default()
        };
        let mut current = metrics();
        current.type_mismatches = 1;
        current.semantic_findings = 1;
        current.hygiene_requeues = 1;
        current.unknown_completeness = 1;
        assert!(evaluate(&policy, &current).passed);
        current.type_mismatches = 2;
        current.semantic_findings = 2;
        current.hygiene_requeues = 2;
        current.unknown_completeness = 2;
        assert_eq!(
            rules(&evaluate(&policy, &current)),
            [
                "type_mismatches",
                "semantic_findings",
                "unknown_completeness",
                "hygiene_requeues",
            ]
        );
    }

    #[test]
    fn fail_on_type_mismatch_wins_over_max_type_mismatches() {
        let policy = PolicyConfig {
            fail_on_type_mismatch: true,
            max_type_mismatches: Some(5),
            ..PolicyConfig::default()
        };
        let mut current = metrics();
        current.type_mismatches = 1;
        assert_eq!(rules(&evaluate(&policy, &current)), ["type_mismatches"]);
    }

    #[test]
    fn probe_observed_rule_requires_at_least_one() {
        let policy = PolicyConfig {
            require_probe_observed: true,
            ..PolicyConfig::default()
        };
        let mut current = metrics();
        current.observed_evidence = 0;
        let report = evaluate(&policy, &current);
        assert_eq!(rules(&report), ["probe_observed"]);
        assert_eq!(report.violations[0].limit, serde_json::json!(1));
        current.observed_evidence = 1;
        assert!(evaluate(&policy, &current).passed);
    }

    // ---- baseline -------------------------------------------------------

    #[test]
    fn baseline_round_trips_through_json_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested/baseline.json");
        let baseline = baseline_from(metrics());
        baseline.write(&path).expect("write");
        let read = Baseline::read(&path).expect("read");
        assert_eq!(read, baseline);
        let text = fs::read_to_string(&path).expect("text");
        assert!(text.ends_with('\n'));
        assert!(text.contains("\"format_version\": 1"));
        assert!(text.contains("\"commit\": \"abc123\""));
    }

    #[test]
    fn baseline_rejects_unknown_format_version() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("baseline.json");
        let mut baseline = baseline_from(metrics());
        baseline.format_version = 99;
        fs::write(&path, serde_json::to_string(&baseline).expect("json")).expect("write");
        let err = Baseline::read(&path).expect_err("version");
        assert!(matches!(
            err,
            PolicyError::UnsupportedBaselineVersion { found: 99, .. }
        ));
        assert_eq!(err.code(), "invalid_baseline");
    }

    #[test]
    fn baseline_detects_drop_rate_regression_even_without_a_policy_limit() {
        let policy = PolicyConfig::default();
        let baseline = baseline_from(metrics());
        let mut current = metrics();
        current.drop_rate = Rate::from_counts(2, 20); // 1000 bps > baseline 500
        let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
        assert_eq!(rules(&report), ["drop_rate"]);
        assert_eq!(report.violations[0].source, "baseline");
        assert!(report.violations[0].message.contains("abc123"));
        assert_eq!(report.baseline, Some(baseline));
    }

    #[test]
    fn baseline_detects_coverage_regression() {
        let policy = PolicyConfig::default();
        let baseline = baseline_from(metrics());
        let mut current = metrics();
        current.route_coverage = Rate::from_counts(8, 10);
        let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
        assert_eq!(rules(&report), ["route_coverage"]);
    }

    #[test]
    fn baseline_detects_finding_increases() {
        let policy = PolicyConfig::default();
        let baseline = baseline_from(metrics());
        let mut current = metrics();
        current.type_mismatches = 5;
        current.semantic_findings = 5;
        let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
        assert_eq!(rules(&report), ["type_mismatches", "semantic_findings"]);
    }

    #[test]
    fn baseline_improvements_never_fail() {
        let policy = PolicyConfig::default();
        let baseline = baseline_from(metrics());
        let mut current = metrics();
        current.route_coverage = Rate::from_counts(10, 10);
        current.drop_rate = Rate::from_counts(0, 20);
        current.type_mismatches = 0;
        assert!(
            policy
                .evaluate(&current, BaselineState::Loaded(&baseline))
                .passed
        );
    }

    #[test]
    fn baseline_rejects_inconsistent_rate_basis_points() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("baseline.json");
        let mut baseline = baseline_from(metrics());
        baseline.metrics.drop_rate.basis_points = 9_999;
        fs::write(&path, serde_json::to_string(&baseline).expect("json")).expect("write");
        let err = Baseline::read(&path).expect_err("inconsistent rate");
        assert!(
            matches!(
                err,
                PolicyError::InvalidBaselineRate {
                    field: "drop_rate",
                    stored: 9_999,
                    ..
                }
            ),
            "{err}"
        );
        assert_eq!(err.code(), "invalid_baseline");
    }

    #[test]
    fn baseline_write_refuses_inconsistent_rate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("baseline.json");
        let mut baseline = baseline_from(metrics());
        baseline.metrics.route_coverage.basis_points = 1;
        let err = baseline.write(&path).expect_err("refuse to write");
        assert!(matches!(err, PolicyError::InvalidBaselineRate { .. }));
        assert!(!path.exists());
    }

    #[test]
    fn zero_denominator_baseline_rate_keeps_the_policy_limit() {
        let policy = PolicyConfig {
            min_route_coverage: Some(95),
            max_drop_rate_bps: Some(100),
            ..PolicyConfig::default()
        };
        // Unmeasured rates at baseline time: 0/0 is not a measurement.
        let mut unmeasured = metrics();
        unmeasured.route_coverage = Rate::from_counts(0, 0);
        unmeasured.drop_rate = Rate::from_counts(0, 0);
        let baseline = baseline_from(unmeasured);

        // At-least: the 95% floor is not disabled by a 0 bp unmeasured baseline.
        let mut current = metrics();
        current.route_coverage = Rate::from_counts(0, 1);
        current.drop_rate = Rate::from_counts(0, 10);
        let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
        assert_eq!(rules(&report), ["route_coverage"]);
        assert_eq!(report.violations[0].source, "policy");
        assert_eq!(report.violations[0].limit, serde_json::json!(9500));

        // At-most: the 100 bp ceiling is not pinned to zero.
        let mut current = metrics();
        current.route_coverage = Rate::from_counts(10, 10);
        current.drop_rate = Rate::from_counts(1, 100); // exactly 100 bps
        assert!(
            policy
                .evaluate(&current, BaselineState::Loaded(&baseline))
                .passed
        );

        // A measured baseline still wins over the policy limit.
        let mut measured = metrics();
        measured.route_coverage = Rate::from_counts(10, 10);
        let baseline = baseline_from(measured);
        let mut current = metrics();
        current.route_coverage = Rate::from_counts(9, 10);
        let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
        assert_eq!(rules(&report), ["route_coverage"]);
        assert_eq!(report.violations[0].source, "baseline");
    }

    #[test]
    fn baseline_keeps_an_already_bad_metric_but_blocks_further_regression() {
        let policy = PolicyConfig {
            max_drop_rate_bps: Some(100),
            ..PolicyConfig::default()
        };
        let mut bad = metrics();
        bad.drop_rate = Rate::from_counts(5, 100); // 500 bps, already over policy
        let baseline = baseline_from(bad.clone());
        // Same bad value: no regression, policy limit is relaxed to the baseline.
        assert!(
            policy
                .evaluate(&bad, BaselineState::Loaded(&baseline))
                .passed
        );
        let mut worse = bad;
        worse.drop_rate = Rate::from_counts(6, 100);
        let report = policy.evaluate(&worse, BaselineState::Loaded(&baseline));
        assert_eq!(rules(&report), ["drop_rate"]);
        assert_eq!(report.violations[0].limit, serde_json::json!(500));
    }

    #[test]
    fn allow_regressions_reports_the_baseline_without_failing() {
        let policy = PolicyConfig {
            allow_regressions_vs_baseline: true,
            ..PolicyConfig::default()
        };
        let baseline = baseline_from(metrics());
        let mut current = metrics();
        current.drop_rate = Rate::from_counts(9, 10);
        let report = policy.evaluate(&current, BaselineState::Loaded(&baseline));
        assert!(report.passed);
        assert_eq!(report.baseline, Some(baseline));
    }

    #[test]
    fn missing_required_baseline_is_a_violation_unless_allowed() {
        let policy = PolicyConfig {
            baseline: Some(PathBuf::from(".nasca/baseline.json")),
            ..PolicyConfig::default()
        };
        let path = Path::new("/tmp/missing-baseline.json");
        let report = policy.evaluate(&metrics(), BaselineState::Missing { path });
        assert!(!report.passed);
        assert_eq!(rules(&report), ["baseline"]);
        assert_eq!(report.violations[0].source, "config");

        let allowed = PolicyConfig {
            allow_regressions_vs_baseline: true,
            ..policy
        };
        assert!(
            allowed
                .evaluate(&metrics(), BaselineState::Missing { path })
                .passed
        );
    }

    #[test]
    fn baseline_location_defaults_to_workspace_file_and_honors_overrides() {
        let dir = tempfile::tempdir().expect("tempdir");
        let policy = PolicyConfig::default();
        let location = policy.baseline_location(dir.path(), None);
        assert_eq!(location.path, dir.path().join(DEFAULT_BASELINE_FILE));
        assert!(!location.required);
        let configured = PolicyConfig {
            baseline: Some(PathBuf::from("ci/baseline.json")),
            ..PolicyConfig::default()
        };
        let location = configured.baseline_location(dir.path(), None);
        assert_eq!(location.path, dir.path().join("ci/baseline.json"));
        assert!(location.required);
        let location = configured.baseline_location(dir.path(), Some(Path::new("/abs/base.json")));
        assert_eq!(location.path, PathBuf::from("/abs/base.json"));
        assert!(location.required);
    }

    // ---- report shape ---------------------------------------------------

    #[test]
    fn policy_report_json_shape_is_stable() {
        let policy = PolicyConfig {
            max_drop_rate_bps: Some(100),
            ..PolicyConfig::default()
        };
        let report = evaluate(&policy, &metrics());
        let value = serde_json::to_value(&report).expect("json");
        let object = value.as_object().expect("object");
        // serde_json's default map sorts keys, so the stable shape is checked
        // as a sorted set.
        assert_eq!(
            object.keys().collect::<Vec<_>>(),
            ["current", "passed", "violations"]
        );
        let violation = &value["violations"][0];
        assert_eq!(
            violation
                .as_object()
                .expect("violation")
                .keys()
                .collect::<Vec<_>>(),
            ["actual", "limit", "message", "rule", "source"]
        );
        assert_eq!(value["passed"], serde_json::json!(false));
        assert_eq!(value["current"]["drop_rate"]["basis_points"], 500);
    }

    #[test]
    fn metrics_from_report_reuses_rate_from_counts() {
        let report = Report {
            schema_coverage: Default::default(),
            route_coverage: crate::app::RouteCoverage {
                total: 6,
                done: 3,
                pending: 2,
                claimed: 1,
                excluded: 0,
                unaccounted: 0,
                excluded_reasons: std::collections::BTreeMap::from([
                    ("mounted_router_unresolved".to_owned(), 2usize),
                    ("route_service".to_owned(), 1),
                ]),
            },
            drop_rate: crate::app::DropRate {
                dropped: 1,
                kept: 3,
                proposed: 4,
                rate: Rate::from_counts(1, 4),
                by_element_kind: Default::default(),
                by_drop_reason: Default::default(),
            },
            evidence_mix: crate::app::EvidenceMix {
                total: 4,
                static_count: 2,
                cited: 1,
                inferred: 0,
                observed: 1,
            },
            dependencies: Default::default(),
            hygiene: crate::app::HygieneStats {
                requeue_tasks: 5,
                pending: 2,
                claimed: 1,
                done: 2,
                excluded: 0,
                by_reason: Default::default(),
                hygiene_findings: 0,
                by_hygiene_finding: Default::default(),
            },
            type_mismatches: Default::default(),
            semantic_findings: Default::default(),
            completeness: crate::completeness::CompletenessReport::default(),
            probes: crate::app::ProbeStats {
                runs: 0,
                finished: 0,
                unfinished: 0,
                entries: Vec::new(),
            },
        };
        let metrics = PolicyMetrics::from_report(&report, 2);
        assert_eq!(metrics.route_coverage, Rate::from_counts(3, 6));
        assert_eq!(metrics.drop_rate, Rate::from_counts(1, 4));
        assert_eq!(metrics.observed_evidence, 1);
        assert_eq!(metrics.hygiene_requeues, 3);
        assert_eq!(metrics.stale_citations, 2);
        assert_eq!(metrics.unresolved_mounts, 2);
    }
}
