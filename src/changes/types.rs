use super::report::short_commit;
use crate::core::port_gate::FingerprintSkew;
use crate::io::git_repo::RootRefused;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

/// Default newer revision for `nasca changes` (`HEAD`).
pub const DEFAULT_TO_REF: &str = "HEAD";

/// Evidence sidecar filename emitted next to `openapi.yaml`.
pub const EVIDENCE_FILENAME: &str = "evidence.json";

/// Structural diff engine backed by Nasca's own OpenAPI comparison.
pub const ENGINE_NASCA: &str = "nasca";

/// Structural diff engine backed by the external `vimanam diff`.
pub const ENGINE_VIMANAM: &str = "vimanam";

/// Scratch directory (relative to the repository root) for throwaway
/// worktrees.
pub(super) const SCRATCH_DIR: &str = ".scratch";

/// Maximum structural nesting followed by the diff and reference walks before
/// degrading to a review-level notice.
pub(super) const MAX_SCHEMA_DEPTH: usize = 32;

/// HTTP method keys recognized in an OpenAPI `paths` object, in canonical
/// order.
pub(super) const HTTP_METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// Report comparison mode (`git` revisions vs plain files).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReportMode {
    /// Compare two committed revisions of one repository (default; omitted
    /// from serialized reports for backward compatibility).
    #[default]
    Git,
    /// Compare two standalone spec+evidence file pairs without git (#137).
    Plain,
}

impl ReportMode {
    /// Whether this is the default git mode (omitted from JSON when true).
    #[must_use]
    pub const fn is_git(&self) -> bool {
        matches!(self, Self::Git)
    }
}

/// Diff profile for `nasca changes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChangeProfile {
    /// Existing breaking/review/non-breaking report (default; omitted from
    /// serialized reports for backward compatibility).
    #[default]
    Standard,
    /// Strict port conformance gate over structural fingerprints (#139).
    Port,
}

impl ChangeProfile {
    /// Whether this is the default standard profile (omitted from JSON when
    /// true).
    #[must_use]
    pub const fn is_standard(&self) -> bool {
        matches!(self, Self::Standard)
    }
}

/// Options for one `nasca changes` run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangesOptions {
    /// Older revision (commit, branch, tag, or remote ref).
    pub from: String,
    /// Newer revision; defaults to [`DEFAULT_TO_REF`].
    pub to: String,
    /// Committed spec path to read at both revisions instead of assembling
    /// the workspace. Its sibling `evidence.json` is read alongside it.
    pub spec: Option<PathBuf>,
    /// `vimanam` binary override for the structural diff.
    pub vimanam: Option<PathBuf>,
    /// Plain-files mode: older spec path (#137).
    pub spec_a: Option<PathBuf>,
    /// Plain-files mode: newer spec path (#137).
    pub spec_b: Option<PathBuf>,
    /// Plain-files mode: older evidence sidecar override.
    pub evidence_a: Option<PathBuf>,
    /// Plain-files mode: newer evidence sidecar override.
    pub evidence_b: Option<PathBuf>,
    /// Diff profile (`standard` default or `port` gate).
    pub profile: ChangeProfile,
    /// Port profile: permit added fingerprint deltas.
    pub allow_added: bool,
    /// Port profile: permit missing fingerprint deltas.
    pub allow_missing: bool,
    /// Port profile: downgrade missing evidence to a warning.
    pub skip_evidence: bool,
    /// Port profile: accept one exact fingerprint version pair (X:Y).
    pub accept_fingerprint_skew: Option<FingerprintSkew>,
    /// Port brief bundle whose manifest operation list scopes the gate.
    pub briefs: Option<PathBuf>,
    /// Port profile, plain-files mode: the port's source checkout. Its
    /// citations are verified there; without it they are not checked.
    pub port_source: Option<PathBuf>,
}

impl ChangesOptions {
    /// Options comparing `from` with `to`.
    #[must_use]
    pub fn new(from: impl Into<String>, to: impl Into<String>) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            ..Self::default()
        }
    }

    /// Read a committed spec (and sibling evidence) instead of assembling.
    #[must_use]
    pub fn with_spec(mut self, spec: impl Into<PathBuf>) -> Self {
        self.spec = Some(spec.into());
        self
    }

    /// Override the `vimanam` binary used for the structural diff.
    #[must_use]
    pub fn with_vimanam(mut self, vimanam: impl Into<PathBuf>) -> Self {
        self.vimanam = Some(vimanam.into());
        self
    }

    /// Compare two standalone spec+evidence pairs instead of git revisions.
    #[must_use]
    pub fn with_plain_specs(
        mut self,
        spec_a: impl Into<PathBuf>,
        spec_b: impl Into<PathBuf>,
    ) -> Self {
        self.spec_a = Some(spec_a.into());
        self.spec_b = Some(spec_b.into());
        self
    }

    /// Override the older evidence sidecar in plain-files mode.
    #[must_use]
    pub fn with_evidence_a(mut self, evidence_a: impl Into<PathBuf>) -> Self {
        self.evidence_a = Some(evidence_a.into());
        self
    }

    /// Override the newer evidence sidecar in plain-files mode.
    #[must_use]
    pub fn with_evidence_b(mut self, evidence_b: impl Into<PathBuf>) -> Self {
        self.evidence_b = Some(evidence_b.into());
        self
    }

    /// Select the diff profile.
    #[must_use]
    pub fn with_profile(mut self, profile: ChangeProfile) -> Self {
        self.profile = profile;
        self
    }

    /// Permit added fingerprint deltas in the port profile.
    #[must_use]
    pub fn with_allow_added(mut self, allow_added: bool) -> Self {
        self.allow_added = allow_added;
        self
    }

    /// Permit missing fingerprint deltas in the port profile.
    #[must_use]
    pub fn with_allow_missing(mut self, allow_missing: bool) -> Self {
        self.allow_missing = allow_missing;
        self
    }

    /// Downgrade missing evidence to a warning in the port profile.
    #[must_use]
    pub fn with_skip_evidence(mut self, skip_evidence: bool) -> Self {
        self.skip_evidence = skip_evidence;
        self
    }

    /// Accept one exact fingerprint version pair in the port profile.
    #[must_use]
    pub fn with_accept_fingerprint_skew(mut self, skew: FingerprintSkew) -> Self {
        self.accept_fingerprint_skew = Some(skew);
        self
    }

    /// Scope the port gate to a brief bundle's manifest operations.
    #[must_use]
    pub fn with_briefs(mut self, briefs: impl Into<PathBuf>) -> Self {
        self.briefs = Some(briefs.into());
        self
    }

    /// Verify the port's citations against its source checkout.
    #[must_use]
    pub fn with_port_source(mut self, port_source: impl Into<PathBuf>) -> Self {
        self.port_source = Some(port_source.into());
        self
    }

    /// Whether this run uses plain-files comparison mode.
    #[must_use]
    pub fn is_plain(&self) -> bool {
        self.spec_a.is_some() || self.spec_b.is_some()
    }
}

/// Failure of a change report.
#[derive(Debug)]
pub enum ChangesError {
    /// A revision string is empty, option-looking, or does not name a commit.
    InvalidGitRef {
        /// Rejected reference.
        reference: String,
        /// Why it was rejected.
        detail: String,
    },
    /// A git subprocess failed.
    Git {
        /// What was being run.
        operation: &'static str,
        /// Bounded stderr/message.
        message: String,
    },
    /// Filesystem failure.
    Io(std::io::Error),
    /// JSON serialization/deserialization failure.
    Json(serde_json::Error),
    /// A spec at a revision is not valid YAML/JSON.
    Yaml {
        /// Revision and path label.
        source: String,
        /// Parser message.
        message: String,
    },
    /// An evidence sidecar cannot be parsed.
    Evidence {
        /// Revision and path label.
        source: String,
        /// Parser message.
        message: String,
    },
    /// The root is inside a git work tree that tracks nothing under it
    /// (issue #153); its commits are never read for this root.
    RepoRootUntracked(RootRefused),
    /// No workspace database exists for assembly mode.
    WorkspaceMissing {
        /// Repository root searched.
        repo_root: PathBuf,
    },
    /// Assembly failed for one revision.
    Assembly {
        /// Revision label.
        revision: String,
        /// Underlying error.
        message: String,
    },
    /// The port could not be verified against `--port-source`.
    PortSource {
        /// Port source checkout.
        path: PathBuf,
        /// Why verification could not run.
        message: String,
    },
    /// `--spec` is not a confined repository-relative path.
    SpecPath {
        /// Rejected path.
        path: PathBuf,
        /// Why it was rejected.
        detail: String,
    },
    /// Plain-files options are incomplete or contradictory.
    PlainOptions {
        /// Why the options were rejected.
        detail: String,
    },
    /// A plain-mode file could not be read.
    FileIo {
        /// Path that failed.
        path: PathBuf,
        /// Underlying message.
        message: String,
    },
    /// An optional `fingerprint.json` sidecar cannot be parsed.
    Fingerprint {
        /// Revision/path label.
        source: String,
        /// Parser message.
        message: String,
    },
    /// A port brief manifest is missing or invalid.
    Briefs {
        /// Manifest path.
        path: PathBuf,
        /// Validation or read failure.
        message: String,
    },
}

impl ChangesError {
    /// Stable snake_case error code for `--json` stderr payloads.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidGitRef { .. } => "invalid_git_ref",
            Self::Git { .. } => "git_error",
            Self::RepoRootUntracked(err) => err.code(),
            Self::Io(_) => "io_error",
            Self::Json(_) => "json_error",
            Self::Yaml { .. } => "yaml_error",
            Self::Evidence { .. } => "evidence_error",
            Self::WorkspaceMissing { .. } => "workspace_missing",
            Self::Assembly { .. } => "assembly_error",
            Self::SpecPath { .. } => "invalid_spec_path",
            Self::PlainOptions { .. } => "invalid_arguments",
            Self::FileIo { .. } => "io_error",
            Self::Fingerprint { .. } => "fingerprint_error",
            Self::Briefs { .. } => "invalid_briefs",
            Self::PortSource { .. } => "invalid_port_source",
        }
    }
}

impl fmt::Display for ChangesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidGitRef { reference, detail } => {
                write!(f, "invalid git reference {reference:?}: {detail}")
            }
            Self::Git { operation, message } => {
                write!(f, "git {operation} failed: {message}")
            }
            Self::RepoRootUntracked(err) => write!(f, "{err}"),
            Self::Io(err) => write!(f, "{err}"),
            Self::Json(err) => write!(f, "JSON error: {err}"),
            Self::Yaml { source, message } => {
                write!(f, "invalid spec YAML at {source}: {message}")
            }
            Self::Evidence { source, message } => {
                write!(f, "invalid evidence.json at {source}: {message}")
            }
            Self::WorkspaceMissing { repo_root } => write!(
                f,
                "no workspace at {}: run `nasca init` and `nasca discover` first, or pass --spec PATH",
                repo_root.display()
            ),
            Self::Assembly { revision, message } => {
                write!(f, "could not assemble revision {revision}: {message}")
            }
            Self::SpecPath { path, detail } => {
                write!(f, "invalid --spec path {}: {detail}", path.display())
            }
            Self::PlainOptions { detail } => write!(f, "invalid plain-files options: {detail}"),
            Self::FileIo { path, message } => {
                write!(f, "could not read {}: {message}", path.display())
            }
            Self::Fingerprint { source, message } => {
                write!(f, "invalid fingerprint sidecar at {source}: {message}")
            }
            Self::PortSource { path, message } => {
                write!(
                    f,
                    "could not verify the port against {}: {message}",
                    path.display()
                )
            }
            Self::Briefs { path, message } => {
                write!(
                    f,
                    "invalid port brief manifest at {}: {message}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for ChangesError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Json(err) => Some(err),
            Self::RepoRootUntracked(err) => Some(err),
            Self::InvalidGitRef { .. }
            | Self::Git { .. }
            | Self::Yaml { .. }
            | Self::Evidence { .. }
            | Self::WorkspaceMissing { .. }
            | Self::Assembly { .. }
            | Self::SpecPath { .. }
            | Self::PlainOptions { .. }
            | Self::FileIo { .. }
            | Self::Fingerprint { .. }
            | Self::Briefs { .. }
            | Self::PortSource { .. } => None,
        }
    }
}

impl From<std::io::Error> for ChangesError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for ChangesError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// One resolved git revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionInfo {
    /// Reference as given on the command line.
    pub reference: String,
    /// Resolved commit SHA.
    pub commit: String,
}

impl RevisionInfo {
    /// Short display form (`ref (abcdef1)`).
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} ({})", self.reference, short_commit(&self.commit))
    }
}

/// How the contract for one side was obtained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SideInfo {
    /// `git` for a committed spec, `workspace` for assembly.
    pub source: String,
    /// Spec path read or assembled, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_path: Option<String>,
    /// Evidence sidecar path in plain-files mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_path: Option<String>,
    /// SHA-256 of the spec bytes in plain-files mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_sha256: Option<String>,
    /// SHA-256 of the evidence sidecar bytes in plain-files mode (omitted
    /// when the sidecar is missing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_sha256: Option<String>,
    /// Distinct OpenAPI path keys.
    #[serde(default)]
    pub paths: usize,
    /// Operations (method + path).
    #[serde(default)]
    pub operations: usize,
    /// Component schemas.
    #[serde(default)]
    pub schemas: usize,
    /// Element count in the evidence sidecar.
    #[serde(default)]
    pub evidence_elements: usize,
    /// Stale elements dropped while assembling this side.
    #[serde(default)]
    pub stale_dropped: usize,
    /// Requeue task ids written while assembling this side.
    #[serde(default)]
    pub requeued_tasks: usize,
}

/// Per-side provenance in a [`ChangeReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Sides {
    /// Older revision.
    pub from: SideInfo,
    /// Newer revision.
    pub to: SideInfo,
}

/// Aggregated change counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ChangeSummary {
    /// Changes classified as breaking.
    pub breaking: usize,
    /// Changes classified as non-breaking.
    pub non_breaking: usize,
    /// Changes that need a human decision.
    pub review: usize,
    /// Operations only in the newer contract.
    pub operations_added: usize,
    /// Operations only in the older contract.
    pub operations_removed: usize,
    /// Operations present on both sides with any difference.
    pub operations_changed: usize,
}

impl ChangeSummary {
    /// Total classified changes.
    #[must_use]
    pub fn total(&self) -> usize {
        self.breaking + self.non_breaking + self.review
    }
}

/// Classification of one change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Existing clients can break.
    Breaking,
    /// A human must decide.
    Review,
    /// Additive or backward compatible.
    NonBreaking,
}

impl Severity {
    /// Stable lowercase spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Breaking => "breaking",
            Self::Review => "review",
            Self::NonBreaking => "non_breaking",
        }
    }

    /// Bold label used in the Markdown report.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Breaking => "BREAKING",
            Self::Review => "REVIEW",
            Self::NonBreaking => "NON-BREAKING",
        }
    }

    /// Markdown section heading.
    #[must_use]
    pub const fn heading(self) -> &'static str {
        match self {
            Self::Breaking => "Breaking",
            Self::Review => "Needs review",
            Self::NonBreaking => "Non-breaking",
        }
    }
}
