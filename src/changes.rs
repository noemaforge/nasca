//! Evidence-aware contract change report between two git revisions
//! (issue #107).
//!
//! `nasca changes --from <ref> [--to <ref>]` compares the OpenAPI contract at
//! two committed revisions and classifies every difference as **breaking**,
//! **review**, or **non-breaking**. Unlike a plain structural diff, every
//! change is joined to the Nasca evidence recorded for the affected element on
//! both sides (`evidence.json`), so a reviewer sees the grade and the
//! `file:line` citation that supported the element before, and the source
//! location that supports it now.
//!
//! # Where the two contracts come from
//!
//! - **Committed spec (`--spec PATH`):** the spec at `PATH` and its sibling
//!   `evidence.json` are read from each revision with `git show`. This is
//!   read-only, needs no workspace, and is the mode a CI job uses when the
//!   assembled contract is committed.
//! - **Workspace assembly (default):** each revision is materialized into a
//!   throwaway `git worktree` under `.scratch/`, the workspace database is
//!   copied in with a transactionally consistent SQLite `VACUUM INTO` backup,
//!   and `assemble` re-verifies the stored fragments against that revision's
//!   source tree. Fragments whose citations cannot be verified at a revision
//!   are dropped there exactly as a normal assembly would drop them, and the
//!   report records the drop/requeue counts per side.
//!
//! Only committed revisions are compared. A dirty working tree is reported as
//! a warning and never read.
//!
//! # Structural diff
//!
//! When the configured `vimanam` binary provides `diff`, its JSON change
//! records are used for the structural comparison (the same configurable
//! binary selection as `nasca check`: explicit `--vimanam`, then
//! `NASCA_VIMANAM_BIN`, then `PATH`). Vimanam is external and optional, so the
//! command always has a built-in Nasca diff to fall back to; a missing or
//! incompatible binary is a warning, never an error. Both engines operate on
//! the same two contract documents, so the evidence join is identical.
//!
//! # Evidence join
//!
//! Each change carries a canonical RFC 6901 pointer (the spelling defined in
//! [`crate::io::pointer`]). The evidence lookup tries the exact pointer, then
//! the pointer with trailing schema keywords stripped (`type`, `required`,
//! `format`, ...), so a changed property type still finds the property's
//! evidence. Nothing is invented: when no element matches, the report says so
//! by omitting the field.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::{App, AppError, AssembleOptions};
use crate::brief::{BriefManifest, operation_schema_closure};
use crate::core::brief::manifest_contains;
pub use crate::core::port_gate::{
    FingerprintSkew, PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PORT_EXIT_SKEW, PortFailureClass,
    PortGrade, exit_code_class,
};
use crate::core::port_gate::{
    PortEvidence, PortFlags, classify_delta, decide_gate, evidence_gap, evidence_missing_fails,
    skew_accepted, skew_fails, uncovered,
};
use crate::core::schema_places::{ContractSide, align_fingerprints};
use crate::fingerprint::{
    FINGERPRINT_FILENAME, FingerprintDeltaClass, FingerprintDocument, LikelyRename,
    changed_fields_between, diff_fingerprints, fingerprint, normalize_media_type,
};
use crate::io::git_repo::{GitRepo, RootRefused};
use crate::io::pointer::{append_token, route_pointer, schema_pointer, unescape_token};
use crate::io::sha256::sha256_hex;
use crate::io::store::backup_workspace_read_only;
use crate::io::vimanam::{VimanamOptions, detect_diff, diff_json};
use crate::standalone::{SidecarProblems, StandaloneOptions, contract_evidence, sidecar_problems};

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
const SCRATCH_DIR: &str = ".scratch";

/// Maximum structural nesting followed by the diff and reference walks before
/// degrading to a review-level notice.
const MAX_SCHEMA_DEPTH: usize = 32;

/// HTTP method keys recognized in an OpenAPI `paths` object, in canonical
/// order.
const HTTP_METHODS: [&str; 8] = [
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

/// Citation provenance of one evidence element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceCitation {
    /// Repository-relative source file.
    pub file: String,
    /// First cited line (1-based).
    pub start_line: u32,
    /// Last cited line (1-based, inclusive).
    pub end_line: u32,
}

impl fmt::Display for EvidenceCitation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.start_line == self.end_line {
            write!(f, "{}:{}", self.file, self.start_line)
        } else {
            write!(f, "{}:{}-{}", self.file, self.start_line, self.end_line)
        }
    }
}

/// One `evidence.json` element joined to a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRef {
    /// Pointer that actually matched (may be a parent of the change pointer).
    pub pointer: String,
    /// Evidence grade (`static`, `cited`, `observed:N`, `inferred`).
    pub evidence: String,
    /// Verified citation, when the element carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<EvidenceCitation>,
}

/// One classified contract change, with evidence from both sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// Stable machine-readable change kind.
    pub kind: String,
    /// Breaking / review / non-breaking.
    pub severity: Severity,
    /// Canonical RFC 6901 pointer of the changed element.
    pub pointer: String,
    /// HTTP method, for operation-scoped changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Route path, for operation-scoped changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// What the older contract had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// What the newer contract has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Evidence at the older revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_before: Option<EvidenceRef>,
    /// Evidence at the newer revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_after: Option<EvidenceRef>,
    /// Operations that reach the changed schema (or the operation itself).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_operations: Vec<String>,
    /// Port-profile per-delta grade (`PORT-DRIFT`, `PORT-ADDED`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<PortGrade>,
    /// Likely schema rename hint for a remove+add pair in the port profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub likely_rename: Option<LikelyRename>,
    /// Extra diagnostic detail (for example skew changed fields).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Pointer to look up on the older side (differs for moves/renames).
    #[serde(skip)]
    pub(crate) pointer_before: Option<String>,
    /// Pointer to look up on the newer side.
    #[serde(skip)]
    pub(crate) pointer_after: Option<String>,
    /// Do not look up evidence on the older side (element was added).
    #[serde(skip)]
    pub(crate) skip_before: bool,
    /// Do not look up evidence on the newer side (element was removed).
    #[serde(skip)]
    pub(crate) skip_after: bool,
}

impl Change {
    /// Construct a change with no before/after or evidence yet.
    #[must_use]
    pub fn new(kind: impl Into<String>, severity: Severity, pointer: impl Into<String>) -> Self {
        let kind = kind.into();
        // An added element has no previous evidence and a removed element has
        // no current evidence; looking up the same pointer on the other side
        // would misattribute a sibling that now occupies that index. Members
        // of a container that exists on both sides (enum values, media types)
        // are the exception: the container pointer is valid on both sides.
        let container_member = matches!(
            kind.as_str(),
            "schema_enum_value_added"
                | "schema_enum_value_removed"
                | "media_type_added"
                | "media_type_removed"
        );
        let skip_before = kind.ends_with("_added") && !container_member;
        let skip_after = kind.ends_with("_removed") && !container_member;
        Self {
            kind,
            severity,
            pointer: pointer.into(),
            method: None,
            path: None,
            before: None,
            after: None,
            evidence_before: None,
            evidence_after: None,
            affected_operations: Vec::new(),
            grade: None,
            likely_rename: None,
            detail: None,
            pointer_before: None,
            pointer_after: None,
            skip_before,
            skip_after,
        }
    }

    /// Scope the change to one operation.
    #[must_use]
    pub fn with_operation(mut self, method: &str, path: &str) -> Self {
        self.method = Some(method.to_ascii_uppercase());
        self.path = Some(path.to_owned());
        self
    }

    /// Record the older value.
    #[must_use]
    pub fn with_before(mut self, before: impl Into<String>) -> Self {
        self.before = Some(before.into());
        self
    }

    /// Record the newer value.
    #[must_use]
    pub fn with_after(mut self, after: impl Into<String>) -> Self {
        self.after = Some(after.into());
        self
    }

    /// Record the older value when present.
    #[must_use]
    pub fn with_before_opt(mut self, before: Option<String>) -> Self {
        self.before = before;
        self
    }

    /// Record the newer value when present.
    #[must_use]
    pub fn with_after_opt(mut self, after: Option<String>) -> Self {
        self.after = after;
        self
    }

    /// Look up older evidence at a different pointer (moves/renames).
    #[must_use]
    pub fn with_pointer_before(mut self, pointer: impl Into<String>) -> Self {
        self.pointer_before = Some(pointer.into());
        self
    }

    /// Look up newer evidence at a different pointer (moves/renames).
    #[must_use]
    pub fn with_pointer_after(mut self, pointer: impl Into<String>) -> Self {
        self.pointer_after = Some(pointer.into());
        self
    }

    /// Pre-fill affected operations (otherwise derived from the pointer).
    #[must_use]
    pub fn with_affected_operations(mut self, operations: Vec<String>) -> Self {
        self.affected_operations = operations;
        self
    }

    /// Attach a port-profile grade.
    #[must_use]
    pub fn with_grade(mut self, grade: PortGrade) -> Self {
        self.grade = Some(grade);
        self
    }

    /// Attach a likely schema rename hint.
    #[must_use]
    pub fn with_likely_rename(mut self, likely_rename: LikelyRename) -> Self {
        self.likely_rename = Some(likely_rename);
        self
    }

    /// Attach extra diagnostic detail.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// `METHOD /path` label when the change is operation-scoped.
    #[must_use]
    fn operation_label(&self) -> Option<String> {
        self.method
            .as_deref()
            .zip(self.path.as_deref())
            .map(|(method, path)| format!("{method} {path}"))
    }
}

/// Port-profile gate summary and exit-code class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortGateSummary {
    /// Whether the gate passed (exit code `0`).
    pub passed: bool,
    /// Process exit code implied by this report (`0` or a port failure code).
    pub exit_code: i32,
    /// Added fingerprint deltas observed.
    pub added: usize,
    /// Missing fingerprint deltas observed.
    pub missing: usize,
    /// Changed fingerprint deltas observed.
    pub changed: usize,
    /// Whether `--allow-added` was set.
    pub allowed_added: bool,
    /// Whether `--allow-missing` was set.
    pub allowed_missing: bool,
    /// Whether a sidecar was missing on either side, or the port's sidecar
    /// did not support its contract.
    pub evidence_missing: bool,
    /// Port contract elements in scope without supporting evidence.
    #[serde(default)]
    pub evidence_uncovered: usize,
    /// Port citations that failed against `--port-source`. Omitted when no
    /// source was given and citations were not checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_stale: Option<usize>,
    /// Structural problems of the port's sidecar that are not about a
    /// required element.
    #[serde(default)]
    pub evidence_malformed: usize,
    /// Whether `--skip-evidence` was set.
    pub skip_evidence: bool,
    /// Whether fingerprint versions differed between sides.
    pub fingerprint_skew: bool,
    /// Accepted version pair (`FROM:TO`), when `--accept-fingerprint-skew`
    /// matched the observed pair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_skew: Option<String>,
    /// Version of the older/from fingerprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_fingerprint: Option<u32>,
    /// Version of the newer/to fingerprint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_fingerprint: Option<u32>,
    /// Winning failure class when the gate failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_class: Option<PortFailureClass>,
    /// Brief bundle directory supplying the operation scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub briefs: Option<String>,
    /// Number of manifest operations compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_operations: Option<usize>,
    /// Operations excluded from fingerprint comparison by the manifest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub out_of_scope_operations: Vec<String>,
}

/// The full contract change report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeReport {
    /// Older revision.
    pub from: RevisionInfo,
    /// Newer revision.
    pub to: RevisionInfo,
    /// Spec path compared, when a committed spec was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_path: Option<String>,
    /// Comparison mode; omitted when `git` for backward compatibility.
    #[serde(default, skip_serializing_if = "ReportMode::is_git")]
    pub mode: ReportMode,
    /// Diff profile; omitted when `standard` for backward compatibility.
    #[serde(default, skip_serializing_if = "ChangeProfile::is_standard")]
    pub profile: ChangeProfile,
    /// Structural diff engine actually used (`nasca` or `vimanam`).
    pub engine: String,
    /// Version reported by the selected Vimanam binary, when it was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vimanam_version: Option<String>,
    /// Aggregated counts.
    pub summary: ChangeSummary,
    /// How each side was obtained.
    pub sides: Sides,
    /// Sorted, de-duplicated changes. In the `port` profile these are
    /// fingerprint-level delta records carrying `grade`.
    pub changes: Vec<Change>,
    /// Port-profile gate summary; present only in the `port` profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_gate: Option<PortGateSummary>,
    /// Non-fatal notes (degraded Vimanam, missing evidence, dirty tree, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl ChangeReport {
    /// Sort and de-duplicate changes deterministically, then recompute the
    /// severity summary.
    pub fn finalize(&mut self) {
        self.changes.sort_by(|left, right| {
            left.severity
                .cmp(&right.severity)
                .then_with(|| left.pointer.cmp(&right.pointer))
                .then_with(|| left.kind.cmp(&right.kind))
                .then_with(|| left.method.cmp(&right.method))
                .then_with(|| left.path.cmp(&right.path))
                .then_with(|| left.before.cmp(&right.before))
                .then_with(|| left.after.cmp(&right.after))
                .then_with(|| left.grade.cmp(&right.grade))
                .then_with(|| left.likely_rename.cmp(&right.likely_rename))
                .then_with(|| left.detail.cmp(&right.detail))
        });
        self.changes.dedup_by(|left, right| {
            left.kind == right.kind
                && left.severity == right.severity
                && left.pointer == right.pointer
                && left.before == right.before
                && left.after == right.after
                && left.grade == right.grade
        });
        self.summary.breaking = count_severity(&self.changes, Severity::Breaking);
        self.summary.non_breaking = count_severity(&self.changes, Severity::NonBreaking);
        self.summary.review = count_severity(&self.changes, Severity::Review);
    }

    /// Process exit code implied by this report.
    ///
    /// Standard reports always return `0` (the report is the product, not a
    /// gate). Port reports return the winning gate failure code (`3` drift,
    /// `4` missing evidence, `5` fingerprint skew) or `0` when the gate passes.
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        self.port_gate.as_ref().map_or(0, |gate| gate.exit_code)
    }

    /// Render the report as a Markdown PR comment.
    #[must_use]
    pub fn render_markdown(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        out.push_str("# Contract change report\n\n");
        let profile_suffix = if self.profile == ChangeProfile::Port {
            " · profile `port`"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "{} → {} · engine `{}`{}{}",
            self.from.label(),
            self.to.label(),
            self.engine,
            self.vimanam_version
                .as_deref()
                .map(|version| format!(" (vimanam {version})"))
                .unwrap_or_default(),
            profile_suffix
        );
        if let Some(spec) = &self.spec_path {
            let _ = writeln!(out, "\nspec: `{spec}`");
        }
        if self.mode == ReportMode::Plain {
            let _ = writeln!(out, "\nmode: `plain`");
            for (label, side) in [("from", &self.sides.from), ("to", &self.sides.to)] {
                let _ = writeln!(
                    out,
                    "- {label}: spec `{}` (sha256 `{}`) · evidence `{}` (sha256 `{}`)",
                    side.spec_path.as_deref().unwrap_or("(none)"),
                    side.spec_sha256.as_deref().unwrap_or("(none)"),
                    side.evidence_path.as_deref().unwrap_or("(none)"),
                    side.evidence_sha256.as_deref().unwrap_or("(none)")
                );
            }
        }
        let _ = writeln!(
            out,
            "\n**Summary:** {} breaking · {} non-breaking · {} review · \
             operations +{} / -{} / ~{}",
            self.summary.breaking,
            self.summary.non_breaking,
            self.summary.review,
            self.summary.operations_added,
            self.summary.operations_removed,
            self.summary.operations_changed
        );
        if let Some(gate) = &self.port_gate {
            let _ = writeln!(
                out,
                "\n**Port gate:** {} (exit {}) · added {} · missing {} · changed {}",
                if gate.passed { "pass" } else { "fail" },
                gate.exit_code,
                gate.added,
                gate.missing,
                gate.changed
            );
            let citations = gate.evidence_stale.map_or_else(
                || "citations not checked against source".to_owned(),
                |stale| format!("{stale} stale citation(s)"),
            );
            let malformed = match gate.evidence_malformed {
                0 => String::new(),
                count => format!(" · {count} structural problem(s)"),
            };
            let _ = writeln!(
                out,
                "\n**Port evidence:** {} unsupported element(s) · {citations}{malformed}",
                gate.evidence_uncovered
            );
        }
        for warning in &self.warnings {
            let _ = writeln!(out, "\n> warning: {warning}");
        }
        if self.changes.is_empty() {
            if self.profile == ChangeProfile::Port {
                let _ = writeln!(
                    out,
                    "\nNo structural fingerprint changes between `{}` and `{}`.",
                    self.from.reference, self.to.reference
                );
            } else {
                let _ = writeln!(
                    out,
                    "\nNo contract changes between `{}` and `{}`.",
                    short_commit(&self.from.commit),
                    short_commit(&self.to.commit)
                );
            }
            return out;
        }
        for severity in [Severity::Breaking, Severity::Review, Severity::NonBreaking] {
            let group: Vec<&Change> = self
                .changes
                .iter()
                .filter(|change| change.severity == severity)
                .collect();
            if group.is_empty() {
                continue;
            }
            let _ = writeln!(out, "\n## {} ({})\n", severity.heading(), group.len());
            for change in group {
                render_change_markdown(&mut out, change);
            }
        }
        out
    }
}

fn count_severity(changes: &[Change], severity: Severity) -> usize {
    changes
        .iter()
        .filter(|change| change.severity == severity)
        .count()
}

fn render_change_markdown(out: &mut String, change: &Change) {
    use std::fmt::Write as _;
    let label = change.grade.map_or_else(
        || change.severity.label().to_owned(),
        |grade| grade.as_str().to_owned(),
    );
    let _ = writeln!(
        out,
        "- **{}** {} at `{}`",
        label, change.kind, change.pointer
    );
    if let Some(label) = change.operation_label() {
        let _ = writeln!(out, "  - subject: `{label}`");
    }
    if let Some(before) = &change.before {
        let _ = writeln!(out, "  - before: `{}`", one_line(before));
    }
    if let Some(after) = &change.after {
        let _ = writeln!(out, "  - after: `{}`", one_line(after));
    }
    if let Some(hint) = &change.likely_rename {
        let _ = writeln!(out, "  - likely rename: `{}` -> `{}`", hint.from, hint.to);
    }
    if let Some(detail) = &change.detail {
        let _ = writeln!(out, "  - detail: {}", one_line(detail));
    }
    match &change.evidence_before {
        Some(evidence) => {
            let _ = writeln!(out, "  - previous evidence: {}", render_evidence(evidence));
        }
        None => {
            let _ = writeln!(out, "  - previous evidence: none stored");
        }
    }
    match &change.evidence_after {
        Some(evidence) => {
            let _ = writeln!(out, "  - current evidence: {}", render_evidence(evidence));
        }
        None => {
            let _ = writeln!(out, "  - current evidence: none stored");
        }
    }
    if !change.affected_operations.is_empty() {
        let _ = writeln!(
            out,
            "  - affected operations: {}",
            change
                .affected_operations
                .iter()
                .map(|operation| format!("`{operation}`"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
}

fn render_evidence(evidence: &EvidenceRef) -> String {
    match &evidence.citation {
        Some(citation) => format!(
            "`{}` at `{citation}` (`{}`)",
            evidence.evidence, evidence.pointer
        ),
        None => format!("`{}` (`{}`)", evidence.evidence, evidence.pointer),
    }
}

fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ")
}

fn short_commit(commit: &str) -> &str {
    commit.get(..commit.len().min(7)).unwrap_or(commit)
}

/// Run a change report for `repo_root`.
///
/// Plain-files mode (`--spec-a`/`--spec-b`) ignores `repo_root` and never runs
/// git or creates scratch worktrees; git mode compares committed revisions.
pub fn run(repo_root: &Path, options: &ChangesOptions) -> Result<ChangeReport, ChangesError> {
    if options.profile == ChangeProfile::Standard
        && let Some(dir) = &options.briefs
    {
        return Err(ChangesError::Briefs {
            path: dir.join("manifest.json"),
            message: "--briefs requires --profile port".to_owned(),
        });
    }
    if options.port_source.is_some()
        && (options.profile == ChangeProfile::Standard || !options.is_plain())
    {
        return Err(ChangesError::PlainOptions {
            detail: "--port-source requires --profile port with --spec-a/--spec-b".to_owned(),
        });
    }
    if options.is_plain() {
        return run_plain(options);
    }
    let repo_root = fs::canonicalize(repo_root)?;
    // Resolve the repository once (issue #153): a tracked subdirectory reads
    // its own subtree of the enclosing repository's commits; an untracked
    // root is refused instead of reading the enclosing repository.
    let repo = GitRepo::for_root(&repo_root).map_err(ChangesError::RepoRootUntracked)?;
    let from_commit = resolve_ref(&repo, &options.from)?;
    let to_commit = resolve_ref(&repo, &options.to)?;
    // An unindexed root is compared only when one side contains it
    // (`RepoScope.lean`, `unindexed_reads_only_revisions_with_root`).
    repo.admit_diff(&from_commit, &to_commit)
        .map_err(ChangesError::RepoRootUntracked)?;
    let mut warnings = Vec::new();
    if working_tree_dirty(&repo)? {
        warnings.push(
            "working tree has uncommitted changes; only committed revisions are compared"
                .to_owned(),
        );
    }

    if let Some(spec) = &options.spec {
        validate_spec_path(spec)?;
        let spec = normalize_relative(spec);
        let from_present = read_blob(&repo, &from_commit, &spec)?.is_some();
        let to_present = read_blob(&repo, &to_commit, &spec)?.is_some();
        if !from_present && !to_present {
            return Err(ChangesError::SpecPath {
                path: spec,
                detail: "does not exist at either revision".to_owned(),
            });
        }
    }

    // Only assembly needs scratch worktrees; --spec mode is read-only and
    // must work in a read-only repository.
    let mut scratch = if options.spec.is_none() {
        Some(Scratch::new(&repo_root, &repo)?)
    } else {
        None
    };
    let from_side = load_side(
        &repo_root,
        &repo,
        scratch.as_mut(),
        Side::From,
        &options.from,
        &from_commit,
        options,
        &mut warnings,
    )?;
    let to_side = load_side(
        &repo_root,
        &repo,
        scratch.as_mut(),
        Side::To,
        &options.to,
        &to_commit,
        options,
        &mut warnings,
    )?;
    let from_info = RevisionInfo {
        reference: options.from.clone(),
        commit: from_commit,
    };
    let to_info = RevisionInfo {
        reference: options.to.clone(),
        commit: to_commit,
    };
    let spec_path = options
        .spec
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    compare_loaded(
        options,
        from_side,
        to_side,
        from_info,
        to_info,
        ReportMode::Git,
        spec_path,
        warnings,
    )
}

fn run_plain(options: &ChangesOptions) -> Result<ChangeReport, ChangesError> {
    let spec_a = options
        .spec_a
        .as_ref()
        .ok_or_else(|| ChangesError::PlainOptions {
            detail: "both --spec-a and --spec-b are required".to_owned(),
        })?;
    let spec_b = options
        .spec_b
        .as_ref()
        .ok_or_else(|| ChangesError::PlainOptions {
            detail: "both --spec-a and --spec-b are required".to_owned(),
        })?;
    if options.spec.is_some() {
        return Err(ChangesError::PlainOptions {
            detail: "--spec cannot be combined with --spec-a/--spec-b".to_owned(),
        });
    }
    let mut warnings = Vec::new();
    let load_fingerprint = options.profile == ChangeProfile::Port;
    let from_side = load_plain_side(
        spec_a,
        options.evidence_a.as_deref(),
        load_fingerprint,
        &mut warnings,
    )?;
    let to_side = load_plain_side(
        spec_b,
        options.evidence_b.as_deref(),
        load_fingerprint,
        &mut warnings,
    )?;
    let from_sha = from_side.info.spec_sha256.clone().unwrap_or_default();
    let to_sha = to_side.info.spec_sha256.clone().unwrap_or_default();
    let from_info = RevisionInfo {
        reference: spec_a.to_string_lossy().into_owned(),
        commit: from_sha,
    };
    let to_info = RevisionInfo {
        reference: spec_b.to_string_lossy().into_owned(),
        commit: to_sha,
    };
    compare_loaded(
        options,
        from_side,
        to_side,
        from_info,
        to_info,
        ReportMode::Plain,
        None,
        warnings,
    )
}

#[allow(clippy::too_many_arguments)]
fn compare_loaded(
    options: &ChangesOptions,
    mut from_side: LoadedSide,
    mut to_side: LoadedSide,
    from_info: RevisionInfo,
    to_info: RevisionInfo,
    mode: ReportMode,
    spec_path: Option<String>,
    warnings: Vec<String>,
) -> Result<ChangeReport, ChangesError> {
    // The port gate reports the port's malformed entries itself.
    let port = options.profile == ChangeProfile::Port;
    let unreadable = [
        from_side.evidence_unreadable.take(),
        to_side.evidence_unreadable.take().filter(|_| !port),
    ];
    if let Some(err) = unreadable.into_iter().flatten().next() {
        return Err(err);
    }
    match options.profile {
        ChangeProfile::Standard => build_standard_report(
            options, from_side, to_side, from_info, to_info, mode, spec_path, warnings,
        ),
        ChangeProfile::Port => build_port_report(
            options, from_side, to_side, from_info, to_info, mode, spec_path, warnings,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_standard_report(
    options: &ChangesOptions,
    from_side: LoadedSide,
    to_side: LoadedSide,
    from_info: RevisionInfo,
    to_info: RevisionInfo,
    mode: ReportMode,
    spec_path: Option<String>,
    mut warnings: Vec<String>,
) -> Result<ChangeReport, ChangesError> {
    let from_view = SpecView::new(&from_side.spec);
    let to_view = SpecView::new(&to_side.spec);

    let native = native_diff(&from_view, &to_view);
    let mut engine = ENGINE_NASCA;
    let mut vimanam_version = None;
    let (mut changes, operations) = match try_vimanam_diff(
        options,
        &from_side,
        &to_side,
        &from_view,
        &to_view,
        &mut warnings,
    )? {
        Some(mapped) => {
            engine = ENGINE_VIMANAM;
            vimanam_version = Some(mapped.version);
            (mapped.changes, mapped.operations)
        }
        None => (native.changes, native.operations),
    };

    for change in &mut changes {
        attach_evidence(
            change,
            &from_side.evidence,
            &to_side.evidence,
            &from_view,
            &to_view,
        );
    }

    let mut report = ChangeReport {
        from: from_info,
        to: to_info,
        spec_path,
        mode,
        profile: ChangeProfile::Standard,
        engine: engine.to_owned(),
        vimanam_version,
        summary: ChangeSummary {
            operations_added: operations.added,
            operations_removed: operations.removed,
            operations_changed: operations.changed,
            ..ChangeSummary::default()
        },
        sides: Sides {
            from: from_side.info,
            to: to_side.info,
        },
        changes,
        port_gate: None,
        warnings,
    };
    report.finalize();
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn build_port_report(
    options: &ChangesOptions,
    from_side: LoadedSide,
    to_side: LoadedSide,
    from_info: RevisionInfo,
    to_info: RevisionInfo,
    mode: ReportMode,
    spec_path: Option<String>,
    mut warnings: Vec<String>,
) -> Result<ChangeReport, ChangesError> {
    let from_view = SpecView::new(&from_side.spec);
    let to_view = SpecView::new(&to_side.spec);
    let mut from_fingerprint = from_side
        .fingerprint
        .clone()
        .unwrap_or_else(|| fingerprint(&from_side.spec));
    let mut to_fingerprint = to_side
        .fingerprint
        .clone()
        .unwrap_or_else(|| fingerprint(&to_side.spec));
    let mut brief_manifest = None;
    let mut evidence_scope = None;
    let mut operation_scope = None;
    let mut out_of_scope_operations = Vec::new();
    if let Some(dir) = &options.briefs {
        let manifest = BriefManifest::read(dir).map_err(|err| match err {
            crate::brief::BriefError::Manifest { path, message } => {
                ChangesError::Briefs { path, message }
            }
            other => ChangesError::Briefs {
                path: dir.join("manifest.json"),
                message: other.to_string(),
            },
        })?;
        if from_fingerprint.fingerprint != manifest.fingerprint_version {
            return Err(ChangesError::Briefs {
                path: dir.join("manifest.json"),
                message: format!(
                    "manifest fingerprint version {} does not match the original side version {}",
                    manifest.fingerprint_version, from_fingerprint.fingerprint
                ),
            });
        }
        if let Some(actual) = from_side
            .spec_digest
            .as_deref()
            .or(from_side.info.spec_sha256.as_deref())
            && manifest.spec_sha256 != actual
        {
            return Err(ChangesError::Briefs {
                path: dir.join("manifest.json"),
                message: format!(
                    "manifest spec_sha256 {} does not match the original side spec digest {}",
                    manifest.spec_sha256, actual
                ),
            });
        }
        if mode == ReportMode::Git
            && !manifest.commit.is_empty()
            && manifest.commit != from_info.commit
        {
            return Err(ChangesError::Briefs {
                path: dir.join("manifest.json"),
                message: format!(
                    "manifest commit {} does not match the original side commit {}",
                    manifest.commit, from_info.commit
                ),
            });
        }
        for operation in &manifest.operations {
            if from_fingerprint
                .operation(&operation.method, &operation.path)
                .is_none()
            {
                return Err(ChangesError::Briefs {
                    path: dir.join("manifest.json"),
                    message: format!(
                        "manifest operation {} {} is absent from the original side contract",
                        operation.method, operation.path
                    ),
                });
            }
        }
        let scope: BTreeSet<(String, String)> = manifest
            .operations
            .iter()
            .map(|operation| (operation.method.clone(), operation.path.clone()))
            .collect();
        out_of_scope_operations = from_fingerprint
            .operations
            .iter()
            .chain(&to_fingerprint.operations)
            .filter(|operation| {
                !manifest_contains(&scope, &(operation.method.clone(), operation.path.clone()))
            })
            .map(|operation| (operation.method.clone(), operation.path.clone()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut schema_scope = BTreeSet::new();
        for document in [&from_fingerprint, &to_fingerprint] {
            for operation in &document.operations {
                if manifest_contains(&scope, &(operation.method.clone(), operation.path.clone())) {
                    schema_scope.extend(operation_schema_closure(document, operation));
                }
            }
        }
        from_fingerprint = scoped_fingerprint(&from_fingerprint, &scope, &schema_scope);
        to_fingerprint = scoped_fingerprint(&to_fingerprint, &scope, &schema_scope);
        evidence_scope = Some(
            scope
                .iter()
                .map(|(method, path)| route_pointer(method, path))
                .chain(schema_scope.iter().map(|name| schema_pointer(name)))
                .collect::<BTreeSet<_>>(),
        );
        operation_scope = Some(scope);
        brief_manifest = Some(manifest);
    }

    let flags = PortFlags {
        allow_added: options.allow_added,
        allow_missing: options.allow_missing,
        skip_evidence: options.skip_evidence,
        accept_skew: options.accept_fingerprint_skew,
    };
    let mut changes: Vec<Change> = Vec::new();
    let mut added = 0usize;
    let mut missing = 0usize;
    let mut changed = 0usize;
    let mut drift_failed = false;
    // A port in a language without an adapter writes out the schemas that the
    // original refers to, so a reference and an inline schema are compared by
    // what they say (issue #190).
    let side = |contract, fingerprint| ContractSide {
        contract,
        fingerprint,
    };
    let aligned = align_fingerprints(
        side(&from_side.spec, &from_fingerprint),
        side(&to_side.spec, &to_fingerprint),
        operation_scope.as_ref(),
    );
    let (from_schemas, to_schemas) = aligned
        .as_ref()
        .map_or((&from_fingerprint, &to_fingerprint), |(from, to)| {
            (from, to)
        });
    let deltas = diff_fingerprints(from_schemas, to_schemas);
    if aligned.is_none() && !deltas.is_empty() {
        warnings.push(
            "inline schemas were not compared with the schemas that a `$ref` names, so a schema \
             that the port writes out is reported as a difference: a contract has a \
             `discriminator`, a schema nested beyond the depth limit, a `$ref` that cannot be \
             followed by name, or schemas that take too much work to unfold"
                .to_owned(),
        );
    }
    for delta in deltas {
        let decision = classify_delta(flags, delta.class);
        let grade = decision.grade;
        let severity = match grade {
            PortGrade::PortAdded => Severity::NonBreaking,
            _ => Severity::Breaking,
        };
        match delta.class {
            FingerprintDeltaClass::Added => added += 1,
            FingerprintDeltaClass::Missing => missing += 1,
            FingerprintDeltaClass::Changed => changed += 1,
        }
        if !decision.allowed {
            drift_failed = true;
        }
        let mut change = Change::new(delta.kind, severity, delta.pointer)
            .with_grade(grade)
            .with_before_opt(delta.before)
            .with_after_opt(delta.after);
        if let Some(method) = &delta.method
            && let Some(path) = &delta.path
        {
            change = change.with_operation(method, path);
        }
        if let Some(hint) = delta.likely_rename {
            change = change.with_likely_rename(hint);
        }
        change.skip_before = delta.class == FingerprintDeltaClass::Added;
        change.skip_after = delta.class == FingerprintDeltaClass::Missing;
        changes.push(change);
    }
    for (method, path) in &out_of_scope_operations {
        let mut change = Change::new(
            "operation_out_of_scope",
            Severity::Review,
            route_pointer(method, path),
        )
        .with_grade(PortGrade::OutOfScope)
        .with_operation(method, path)
        .with_detail("excluded by the port brief manifest operation scope");
        change.skip_before = true;
        change.skip_after = true;
        changes.push(change);
    }

    let mut skew_failed = false;
    let mut fingerprint_skew = false;
    let mut accepted_skew = None;
    if from_fingerprint.fingerprint != to_fingerprint.fingerprint {
        fingerprint_skew = true;
        let from_version = from_fingerprint.fingerprint;
        let to_version = to_fingerprint.fingerprint;
        let changed_fields = changed_fields_between(from_version, to_version);
        let detail = format!(
            "fingerprint versions differ (from {from_version}, to {to_version}); changed fields: {changed_fields}"
        );
        let accepted = skew_accepted(flags, u64::from(from_version), u64::from(to_version));
        if skew_fails(flags, u64::from(from_version), u64::from(to_version)) {
            skew_failed = true;
            warnings.push(format!(
                "port gate fails: fingerprint version skew {from_version}:{to_version} is not accepted (pass --accept-fingerprint-skew {from_version}:{to_version} to warn and continue best-effort); {detail}"
            ));
        } else if accepted {
            accepted_skew = Some(format!("{from_version}:{to_version}"));
            warnings.push(format!(
                "fingerprint version skew {from_version}:{to_version} accepted by --accept-fingerprint-skew; comparison is best-effort; {detail}"
            ));
        }
        let mut change = Change::new("fingerprint_skew", Severity::Review, "/fingerprint")
            .with_grade(PortGrade::FingerprintSkew)
            .with_before(from_version.to_string())
            .with_after(to_version.to_string())
            .with_detail(detail);
        change.skip_before = true;
        change.skip_after = true;
        changes.push(change);
    }

    let missing_sides = [
        (!from_side.evidence_present).then(|| ("from", from_side.evidence_path_label.clone())),
        (!to_side.evidence_present).then(|| ("to", to_side.evidence_path_label.clone())),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    let sidecar_missing = !missing_sides.is_empty();
    let (port_evidence, evidence_details) =
        load_port_evidence(options, &to_side, evidence_scope.as_ref())?;
    // A missing sidecar is one record, not one per element.
    let uncovered_elements = if port_evidence.present {
        uncovered(&port_evidence)
    } else {
        Vec::new()
    };
    let evidence_missing = !from_side.evidence_present || evidence_gap(&port_evidence);
    let evidence_missing_failed = evidence_missing_fails(evidence_missing, flags.skip_evidence);
    if sidecar_missing {
        let sides = missing_sides
            .iter()
            .map(|(side, path)| format!("{side} ({path})"))
            .collect::<Vec<_>>()
            .join(", ");
        if flags.skip_evidence {
            warnings.push(format!(
                "warning: evidence.json missing on {sides}; --skip-evidence set, evidence integrity check skipped"
            ));
        } else {
            warnings.push(format!(
                "port gate fails: evidence.json missing on {sides} (pass --skip-evidence to downgrade to a warning)"
            ));
        }
        for (side, path) in &missing_sides {
            let mut change = Change::new("evidence_missing", Severity::Review, "/evidence")
                .with_grade(PortGrade::EvidenceMissing)
                .with_before(format!("{side}: {path}"))
                .with_detail(format!(
                    "evidence.json is missing on the {side} side ({path})"
                ));
            change.skip_before = true;
            change.skip_after = true;
            changes.push(change);
        }
    }

    if let (Some(original), Some(port)) = (
        &from_side.info.evidence_sha256,
        &to_side.info.evidence_sha256,
    ) && original == port
    {
        warnings.push(format!(
            "{} and {} are identical; a port's evidence should cite the port's own source, so check \
             that it was not copied and that --port-source does not name the original",
            from_side.evidence_path_label, to_side.evidence_path_label
        ));
    }

    let stale_count = port_evidence.stale.as_ref().map(Vec::len);
    let malformed_count = port_evidence.malformed.len();
    if port_evidence.present && evidence_gap(&port_evidence) {
        let problem = format!(
            "{} does not support the port's contract: {} element(s) without evidence, {} stale citation(s), {malformed_count} structural problem(s)",
            to_side.evidence_path_label,
            uncovered_elements.len(),
            stale_count.unwrap_or(0)
        );
        warnings.push(if flags.skip_evidence {
            format!("warning: {problem}; --skip-evidence set, evidence integrity check skipped")
        } else {
            format!("port gate fails: {problem} (pass --skip-evidence to downgrade to a warning)")
        });
    }
    let gaps = [
        (
            "evidence_uncovered",
            uncovered_elements.as_slice(),
            "the port's evidence.json has no admissible, cited entry for this element",
        ),
        (
            "evidence_stale",
            port_evidence.stale.as_deref().unwrap_or_default(),
            "the citation does not verify against the port's source",
        ),
        (
            "evidence_malformed",
            port_evidence.malformed.as_slice(),
            "the port's evidence.json is malformed",
        ),
    ]
    .into_iter()
    .flat_map(|(kind, pointers, reason)| {
        pointers.iter().map(move |pointer| (kind, pointer, reason))
    });
    for (kind, pointer, reason) in gaps {
        let detail = evidence_details
            .get(pointer)
            .cloned()
            .unwrap_or_else(|| reason.to_owned());
        let mut change = Change::new(kind, Severity::Review, pointer.clone())
            .with_grade(PortGrade::EvidenceMissing)
            .with_detail(detail);
        change.skip_before = true;
        changes.push(change);
    }

    for change in &mut changes {
        if let Some((before, after)) = parameter_contract_pointers(
            change,
            &from_fingerprint,
            &to_fingerprint,
            &from_view,
            &to_view,
        ) {
            let public = if change.skip_before {
                after.as_ref()
            } else if change.skip_after {
                before.as_ref()
            } else {
                after.as_ref().or(before.as_ref())
            };
            if let Some(public) = public {
                change.pointer = public.clone();
            }
            if let Some(before) = before {
                change.pointer_before = Some(before);
            }
            if let Some(after) = after {
                change.pointer_after = Some(after);
            }
        }
        attach_evidence(
            change,
            &from_side.evidence,
            &to_side.evidence,
            &from_view,
            &to_view,
        );
    }

    let decision = decide_gate(skew_failed, evidence_missing_failed, drift_failed);
    let failure_class = decision.failure_class;
    let exit_code = decision.exit_code;

    let from_keys: BTreeSet<(String, String)> = from_fingerprint
        .operations
        .iter()
        .map(|operation| (operation.method.clone(), operation.path.clone()))
        .collect();
    let to_keys: BTreeSet<(String, String)> = to_fingerprint
        .operations
        .iter()
        .map(|operation| (operation.method.clone(), operation.path.clone()))
        .collect();
    let operations_added = to_keys.difference(&from_keys).count();
    let operations_removed = from_keys.difference(&to_keys).count();
    let operations_changed = from_keys
        .intersection(&to_keys)
        .filter(|(method, path)| {
            from_fingerprint.operation(method, path) != to_fingerprint.operation(method, path)
        })
        .count();

    let gate = PortGateSummary {
        passed: decision.passed,
        exit_code,
        added,
        missing,
        changed,
        allowed_added: flags.allow_added,
        allowed_missing: flags.allow_missing,
        evidence_missing,
        evidence_uncovered: uncovered_elements.len(),
        evidence_stale: stale_count,
        evidence_malformed: malformed_count,
        skip_evidence: flags.skip_evidence,
        fingerprint_skew,
        accepted_skew,
        from_fingerprint: Some(from_fingerprint.fingerprint),
        to_fingerprint: Some(to_fingerprint.fingerprint),
        failure_class,
        briefs: options
            .briefs
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        scope_operations: brief_manifest
            .as_ref()
            .map(|manifest| manifest.operations.len()),
        out_of_scope_operations: out_of_scope_operations
            .iter()
            .map(|(method, path)| format!("{method} {path}"))
            .collect(),
    };

    let mut report = ChangeReport {
        from: from_info,
        to: to_info,
        spec_path,
        mode,
        profile: ChangeProfile::Port,
        engine: ENGINE_NASCA.to_owned(),
        vimanam_version: None,
        summary: ChangeSummary {
            operations_added,
            operations_removed,
            operations_changed,
            ..ChangeSummary::default()
        },
        sides: Sides {
            from: from_side.info,
            to: to_side.info,
        },
        changes,
        port_gate: Some(gate),
        warnings,
    };
    report.finalize();
    Ok(report)
}

/// Whether an element belongs to one of the scoped operations or schemas.
/// `scope` holds `/paths/<token>` and `/components/schemas/<token>` roots.
fn in_evidence_scope(scope: Option<&BTreeSet<String>>, pointer: &str) -> bool {
    let Some(scope) = scope else {
        return true;
    };
    let depth = if pointer.starts_with("/components/") {
        3
    } else {
        2
    };
    let root = pointer
        .match_indices('/')
        .nth(depth)
        .map_or(pointer, |(end, _)| &pointer[..end]);
    scope.contains(root)
}

/// Record name for problems of the sidecar document itself.
const EVIDENCE_DOCUMENT: &str = "/evidence";

/// What the port's sidecar says about its contract, plus the reason for each
/// malformed entry and, when `--port-source` was given, stale citation.
fn load_port_evidence(
    options: &ChangesOptions,
    port: &LoadedSide,
    scope: Option<&BTreeSet<String>>,
) -> Result<(PortEvidence<String>, BTreeMap<String, String>), ChangesError> {
    let spec = serde_yaml_ng::to_value(&port.spec).map_err(|err| ChangesError::Yaml {
        source: port.evidence_path_label.clone(),
        message: err.to_string(),
    })?;
    let problems = &port.evidence_problems;
    let mut contract = contract_evidence(&spec, |pointer| {
        port.evidence
            .get(pointer)
            .filter(|_| !problems.entries.contains_key(pointer))
            .map(|element| (element.evidence.as_str(), element.citation.is_some()))
    });
    contract
        .required
        .retain(|pointer| in_evidence_scope(scope, pointer));
    let required: BTreeSet<&String> = contract.required.iter().collect();
    let mut details = BTreeMap::new();
    let mut malformed = Vec::new();
    if !problems.document.is_empty() {
        malformed.push(EVIDENCE_DOCUMENT.to_owned());
        details.insert(
            EVIDENCE_DOCUMENT.to_owned(),
            format!("invalid evidence.json: {}", problems.document.join("; ")),
        );
    }
    for (pointer, errors) in &problems.entries {
        if !in_evidence_scope(scope, pointer) {
            continue;
        }
        // A required element with a malformed entry is reported as uncovered.
        if !required.contains(pointer) {
            malformed.push(pointer.clone());
        }
        details.insert(
            pointer.clone(),
            format!("invalid evidence.json entry: {}", errors.join("; ")),
        );
    }
    let mut evidence = PortEvidence {
        present: port.evidence_present,
        required: contract.required,
        covered: contract.covered,
        stale: None,
        malformed,
    };
    // Source checks of a sidecar with document problems may not have run.
    if let (Some(source), Some(spec_b), true, true) = (
        &options.port_source,
        &options.spec_b,
        port.evidence_present,
        problems.document.is_empty(),
    ) {
        let report = crate::standalone::run(&StandaloneOptions {
            spec: spec_b.clone(),
            evidence: PathBuf::from(&port.evidence_path_label),
            repo: source.clone(),
            strict: false,
        })
        .map_err(|err| ChangesError::PortSource {
            path: source.clone(),
            message: err.to_string(),
        })?;
        let covered: BTreeSet<&String> = evidence.covered.iter().collect();
        let mut stale_pointers = BTreeSet::new();
        for stale in report.stale {
            // Unsupported elements are already reported as uncovered, and
            // prose is outside the gate.
            if covered.contains(&stale.pointer) && in_evidence_scope(scope, &stale.pointer) {
                let detail = stale.detail.map_or_else(
                    || stale.reason.clone(),
                    |detail| format!("{}: {detail}", stale.reason),
                );
                details.insert(stale.pointer.clone(), detail);
                stale_pointers.insert(stale.pointer);
            }
        }
        evidence.stale = Some(stale_pointers.into_iter().collect());
    }
    Ok((evidence, details))
}

fn parameter_contract_pointers(
    change: &Change,
    from_document: &FingerprintDocument,
    to_document: &FingerprintDocument,
    from_view: &SpecView,
    to_view: &SpecView,
) -> Option<(Option<String>, Option<String>)> {
    let method = change.method.as_deref()?;
    let path = change.path.as_deref()?;
    let base = route_pointer(method, path);
    let rest = change.pointer.strip_prefix(&base)?;
    let rest = rest.strip_prefix("/parameters/")?;
    let (index, tail) = rest
        .split_once('/')
        .map_or((rest, None), |(index, tail)| (index, Some(tail)));
    let index: usize = index.parse().ok()?;
    // Changed/added deltas point at the newer fingerprint's sorted parameter
    // list; removed deltas point at the older one. Recover the parameter
    // identity from that side, then resolve each side's raw contract pointer.
    let source_document = if change.skip_after {
        from_document
    } else {
        to_document
    };
    let operation = source_document.operation(method, path)?;
    let parameter = operation.parameters.get(index)?;
    let with_tail = |pointer: String| match tail {
        Some(tail) => format!("{pointer}/{tail}"),
        None => pointer,
    };
    let before = parameter_pointer(
        from_view,
        method,
        path,
        &parameter.name,
        &parameter.location,
    )
    .map(with_tail);
    let after = parameter_pointer(to_view, method, path, &parameter.name, &parameter.location)
        .map(with_tail);
    Some((before, after))
}

fn scoped_fingerprint(
    document: &FingerprintDocument,
    operations: &BTreeSet<(String, String)>,
    schemas: &BTreeSet<String>,
) -> FingerprintDocument {
    FingerprintDocument {
        fingerprint: document.fingerprint,
        operations: document
            .operations
            .iter()
            .filter(|operation| {
                manifest_contains(
                    operations,
                    &(operation.method.clone(), operation.path.clone()),
                )
            })
            .cloned()
            .collect(),
        schemas: document
            .schemas
            .iter()
            .filter(|(name, _)| schemas.contains(*name))
            .map(|(name, schema)| (name.clone(), schema.clone()))
            .collect(),
        path_item_refs: document
            .path_item_refs
            .iter()
            .filter(|(path, _)| operations.iter().any(|(_, op_path)| op_path == *path))
            .map(|(path, reference)| (path.clone(), reference.clone()))
            .collect(),
    }
}

// ---------------------------------------------------------------------------
// Git, scratch worktrees, and revision materialization
// ---------------------------------------------------------------------------

/// Which side of the comparison is being loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    From,
    To,
}

impl Side {
    const fn as_str(self) -> &'static str {
        match self {
            Self::From => "from",
            Self::To => "to",
        }
    }
}

fn resolve_ref(repo: &GitRepo, reference: &str) -> Result<String, ChangesError> {
    crate::app::resolve_git_commit(repo.top_level(), reference).map_err(|err| match err {
        AppError::InvalidGitRef { reference, detail } => {
            ChangesError::InvalidGitRef { reference, detail }
        }
        other => ChangesError::Git {
            operation: "rev-parse",
            message: other.to_string(),
        },
    })
}

fn git_output<I, S>(
    mut command: std::process::Command,
    args: I,
) -> Result<std::process::Output, ChangesError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = command
        .args(args)
        .output()
        .map_err(|err| ChangesError::Git {
            operation: "spawn",
            message: err.to_string(),
        })?;
    if !output.status.success() {
        return Err(ChangesError::Git {
            operation: "command",
            message: format!(
                "git exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }
    Ok(output)
}

/// Whether the root's part of the working tree has uncommitted changes. Runs
/// with content filters neutralized (a repository-configured clean filter
/// would otherwise execute), with submodules ignored (git would run `status`
/// inside each, under the submodule's own filter config) and, for a tracked
/// subdirectory, only over that subdirectory. An unindexed root's working
/// tree is never read (`RepoScope.lean`): it reports clean.
fn working_tree_dirty(repo: &GitRepo) -> Result<bool, ChangesError> {
    let Ok(command) = repo.worktree_command() else {
        return Ok(false);
    };
    let mut args = vec![
        "--literal-pathspecs".to_owned(),
        "status".to_owned(),
        "--porcelain".to_owned(),
        "--ignore-submodules=all".to_owned(),
    ];
    args.extend(repo.pathspec());
    let output = git_output(command, args)?;
    Ok(!String::from_utf8_lossy(&output.stdout).trim().is_empty())
}

/// Throwaway scratch directory holding one exported tree per side, removed
/// on drop.
struct Scratch {
    repo: GitRepo,
    root: PathBuf,
}

impl Scratch {
    fn new(repo_root: &Path, repo: &GitRepo) -> Result<Self, ChangesError> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let scratch_dir = repo_root.join(SCRATCH_DIR);
        // The repository's content is untrusted: a committed `.scratch`
        // symbolic link must not redirect the export outside the root.
        if fs::symlink_metadata(&scratch_dir).is_ok_and(|meta| !meta.is_dir()) {
            return Err(ChangesError::Git {
                operation: "export",
                message: format!(
                    "{} is not a directory; refusing to write the scratch tree through it",
                    scratch_dir.display()
                ),
            });
        }
        let root = scratch_dir.join(format!("nasca-changes-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&root)?;
        Ok(Self {
            repo: repo.clone(),
            root,
        })
    }

    /// Export the root's subtree of `commit` into `<scratch>/<name>` and
    /// return that directory, the side's workspace root.
    ///
    /// No checkout runs ([`GitRepo::export_tree`]): blobs are copied from the
    /// object database, so neither `.gitattributes` filters nor configuration
    /// that only applies in a linked worktree (`includeIf "gitdir:"`,
    /// `includeIf "onbranch:"`) can run a command, and only the root's
    /// subtree is written, not the whole enclosing repository.
    fn export(&mut self, name: &str, commit: &str) -> Result<PathBuf, ChangesError> {
        let path = self.root.join(name);
        fs::create_dir_all(&path)?;
        self.repo
            .export_tree(commit, &path)
            .map_err(|message| ChangesError::Git {
                operation: "export",
                message,
            })?;
        Ok(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Temporary directory outside the repository, removed on drop.
///
/// Used to stage documents for the external Vimanam binary, so the
/// repository stays untouched.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Result<Self, ChangesError> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

// ---------------------------------------------------------------------------
// Loading each side: committed spec or workspace assembly
// ---------------------------------------------------------------------------

struct LoadedSide {
    spec: Value,
    evidence: BTreeMap<String, EvidenceElement>,
    /// Structural problems of the sidecar.
    evidence_problems: SidecarProblems,
    /// Why some entries could not be read, if any. Only the port profile
    /// goes on without them, and only on the port's side.
    evidence_unreadable: Option<ChangesError>,
    evidence_present: bool,
    evidence_path_label: String,
    fingerprint: Option<FingerprintDocument>,
    /// Digest of the exact spec bytes read on this side, used to validate a
    /// brief manifest's revision pin without changing serialized side info.
    spec_digest: Option<String>,
    info: SideInfo,
}

fn parse_fingerprint_sidecar(
    bytes: &[u8],
    source: &str,
) -> Result<FingerprintDocument, ChangesError> {
    serde_json::from_slice(bytes).map_err(|err| ChangesError::Fingerprint {
        source: source.to_owned(),
        message: err.to_string(),
    })
}

fn load_plain_side(
    spec_path: &Path,
    evidence_override: Option<&Path>,
    load_fingerprint: bool,
    warnings: &mut Vec<String>,
) -> Result<LoadedSide, ChangesError> {
    let spec_label = spec_path.to_string_lossy().into_owned();
    let spec_bytes = fs::read(spec_path).map_err(|err| ChangesError::FileIo {
        path: spec_path.to_path_buf(),
        message: err.to_string(),
    })?;
    let spec = parse_spec(&spec_bytes, &spec_label)?;
    let evidence_path = evidence_override.map_or_else(
        || spec_path.with_file_name(EVIDENCE_FILENAME),
        Path::to_path_buf,
    );
    let evidence_label = evidence_path.to_string_lossy().into_owned();
    let (sidecar, evidence_present, evidence_sha256) = match fs::read(&evidence_path) {
        Ok(bytes) => (
            parse_evidence(&bytes, &evidence_label)?,
            true,
            Some(sha256_hex(&bytes)),
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            warnings.push(format!(
                "{} does not exist; changes will have no evidence on this side",
                evidence_path.display()
            ));
            (LoadedEvidence::default(), false, None)
        }
        Err(err) => {
            return Err(ChangesError::FileIo {
                path: evidence_path,
                message: err.to_string(),
            });
        }
    };
    let fingerprint = if load_fingerprint {
        let fingerprint_path = spec_path.with_file_name(FINGERPRINT_FILENAME);
        match fs::read(&fingerprint_path) {
            Ok(bytes) => {
                let sidecar_label = fingerprint_path.to_string_lossy().into_owned();
                warnings.push(format!(
                    "using precomputed fingerprint sidecar {sidecar_label}; it is trusted as-is and not verified against the spec"
                ));
                Some(parse_fingerprint_sidecar(&bytes, &sidecar_label)?)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                return Err(ChangesError::FileIo {
                    path: fingerprint_path,
                    message: err.to_string(),
                });
            }
        }
    } else {
        None
    };
    let view = SpecView::new(&spec);
    Ok(LoadedSide {
        info: SideInfo {
            source: "plain".to_owned(),
            spec_path: Some(spec_label),
            evidence_path: Some(evidence_label.clone()),
            spec_sha256: Some(sha256_hex(&spec_bytes)),
            evidence_sha256,
            paths: view.paths,
            operations: view.operations.len(),
            schemas: view.schemas.len(),
            evidence_elements: sidecar.elements.len(),
            stale_dropped: 0,
            requeued_tasks: 0,
        },
        spec,
        evidence: sidecar.elements,
        evidence_problems: sidecar.problems,
        evidence_unreadable: sidecar.unreadable,
        evidence_present,
        evidence_path_label: evidence_label,
        fingerprint,
        spec_digest: Some(sha256_hex(&spec_bytes)),
    })
}

#[allow(clippy::too_many_arguments)]
fn load_side(
    repo_root: &Path,
    repo: &GitRepo,
    scratch: Option<&mut Scratch>,
    side: Side,
    reference: &str,
    commit: &str,
    options: &ChangesOptions,
    warnings: &mut Vec<String>,
) -> Result<LoadedSide, ChangesError> {
    match &options.spec {
        Some(spec) => load_committed_side(
            repo,
            side,
            reference,
            commit,
            spec,
            options.profile == ChangeProfile::Port,
            warnings,
        ),
        None => {
            let Some(scratch) = scratch else {
                return Err(ChangesError::Git {
                    operation: "worktree",
                    message: "assembly mode requires a scratch directory".to_owned(),
                });
            };
            load_assembled_side(repo_root, scratch, side, reference, commit, warnings)
        }
    }
}

fn validate_spec_path(path: &Path) -> Result<(), ChangesError> {
    let invalid = |detail: &str| ChangesError::SpecPath {
        path: path.to_path_buf(),
        detail: detail.to_owned(),
    };
    if path.as_os_str().is_empty() {
        return Err(invalid("path is empty"));
    }
    if path.is_absolute() {
        return Err(invalid("path must be relative to the repository root"));
    }
    for component in path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir => {
                return Err(invalid("path must not contain `..`"));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(invalid("path must be relative to the repository root"));
            }
        }
    }
    Ok(())
}

fn normalize_relative(path: &Path) -> PathBuf {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part),
            _ => None,
        })
        .collect()
}

fn read_blob(repo: &GitRepo, commit: &str, path: &Path) -> Result<Option<Vec<u8>>, ChangesError> {
    // Git tree paths are '/'-separated on every platform; joining with the
    // OS separator would miss nested paths on Windows. `path` is relative to
    // the workspace root, so it is read under the root's prefix (issue #153).
    let mut object = OsString::from(format!("{commit}:{}", repo.prefix()));
    let mut first = true;
    for component in path.components() {
        let Component::Normal(part) = component else {
            continue;
        };
        if !first {
            object.push("/");
        }
        object.push(part);
        first = false;
    }
    let kind = repo
        .command()
        .args(["cat-file", "-t"])
        .arg(&object)
        .output()
        .map_err(|err| ChangesError::Git {
            operation: "cat-file",
            message: err.to_string(),
        })?;
    if !kind.status.success() || String::from_utf8_lossy(&kind.stdout).trim() != "blob" {
        return Ok(None);
    }
    let output = git_output(repo.command(), [OsStr::new("show"), object.as_os_str()])?;
    Ok(Some(output.stdout))
}

fn load_committed_side(
    repo: &GitRepo,
    _side: Side,
    reference: &str,
    commit: &str,
    spec_path: &Path,
    load_fingerprint: bool,
    warnings: &mut Vec<String>,
) -> Result<LoadedSide, ChangesError> {
    validate_spec_path(spec_path)?;
    let spec_path = &normalize_relative(spec_path);
    let label = format!("{reference} ({})", short_commit(commit));
    let spec_bytes = read_blob(repo, commit, spec_path)?;
    let spec = match &spec_bytes {
        Some(bytes) => parse_spec(bytes, &format!("{label}:{}", spec_path.display()))?,
        None => {
            warnings.push(format!(
                "{} does not exist at {label}; treating it as an empty contract",
                spec_path.display()
            ));
            empty_spec()
        }
    };
    let evidence_path = spec_path
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join(EVIDENCE_FILENAME);
    let (sidecar, evidence_present) = match read_blob(repo, commit, &evidence_path)? {
        Some(bytes) => (
            parse_evidence(&bytes, &format!("{label}:{}", evidence_path.display()))?,
            true,
        ),
        None => {
            warnings.push(format!(
                "{} does not exist at {label}; changes will have no evidence on this side",
                evidence_path.display()
            ));
            (LoadedEvidence::default(), false)
        }
    };
    let fingerprint = if load_fingerprint {
        let fingerprint_path = spec_path
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join(FINGERPRINT_FILENAME);
        match read_blob(repo, commit, &fingerprint_path)? {
            Some(bytes) => {
                let sidecar_label = format!("{label}:{}", fingerprint_path.display());
                warnings.push(format!(
                    "using precomputed fingerprint sidecar {sidecar_label}; it is trusted as-is and not verified against the spec"
                ));
                Some(parse_fingerprint_sidecar(&bytes, &sidecar_label)?)
            }
            None => None,
        }
    } else {
        None
    };
    let view = SpecView::new(&spec);
    Ok(LoadedSide {
        info: SideInfo {
            source: "git".to_owned(),
            spec_path: Some(spec_path.to_string_lossy().into_owned()),
            evidence_path: None,
            spec_sha256: None,
            evidence_sha256: None,
            paths: view.paths,
            operations: view.operations.len(),
            schemas: view.schemas.len(),
            evidence_elements: sidecar.elements.len(),
            stale_dropped: 0,
            requeued_tasks: 0,
        },
        spec,
        evidence: sidecar.elements,
        evidence_problems: sidecar.problems,
        evidence_unreadable: sidecar.unreadable,
        evidence_present,
        evidence_path_label: evidence_path.to_string_lossy().into_owned(),
        fingerprint,
        spec_digest: spec_bytes.as_deref().map(sha256_hex),
    })
}

fn load_assembled_side(
    repo_root: &Path,
    scratch: &mut Scratch,
    side: Side,
    reference: &str,
    commit: &str,
    warnings: &mut Vec<String>,
) -> Result<LoadedSide, ChangesError> {
    if !repo_root.join(".nasca").join("state.db").is_file() {
        return Err(ChangesError::WorkspaceMissing {
            repo_root: repo_root.to_path_buf(),
        });
    }
    // Only the root's subtree is exported, with root-relative paths, so the
    // export is the side's workspace root (issue #153).
    let worktree = scratch.export(side.as_str(), commit)?;
    let workspace = worktree.join(".nasca");
    fs::create_dir_all(&workspace)?;
    let backup_path = workspace.join("state.db");
    backup_workspace_read_only(repo_root, &backup_path).map_err(|err| ChangesError::Assembly {
        revision: reference.to_owned(),
        message: format!(
            "workspace backup to {} failed: {err}",
            backup_path.display()
        ),
    })?;
    let app = App::open(&worktree).map_err(|err| ChangesError::Assembly {
        revision: reference.to_owned(),
        message: err.to_string(),
    })?;
    let out_dir = workspace.join("changes-out");
    let assembled = app
        .assemble_into_with_options(&out_dir, &AssembleOptions::default())
        .map_err(|err| ChangesError::Assembly {
            revision: reference.to_owned(),
            message: err.to_string(),
        })?;
    if !assembled.stale.is_empty() {
        warnings.push(format!(
            "{reference}: assembly dropped {} stale element(s) and requeued {} task(s)",
            assembled.stale.len(),
            assembled.requeue_task_ids.len()
        ));
    }
    let spec = parse_spec(
        assembled.yaml.as_bytes(),
        &format!("{reference}:assembled openapi.yaml"),
    )?;
    let sidecar = parse_evidence(
        assembled.evidence_json.as_bytes(),
        &format!("{reference}:assembled evidence.json"),
    )?;
    let view = SpecView::new(&spec);
    Ok(LoadedSide {
        info: SideInfo {
            source: "workspace".to_owned(),
            spec_path: assembled
                .openapi_path
                .strip_prefix(&worktree)
                .ok()
                .map(|path| path.to_string_lossy().into_owned()),
            evidence_path: None,
            spec_sha256: None,
            evidence_sha256: None,
            paths: view.paths,
            operations: view.operations.len(),
            schemas: view.schemas.len(),
            evidence_elements: sidecar.elements.len(),
            stale_dropped: assembled.stale.len(),
            requeued_tasks: assembled.requeue_task_ids.len(),
        },
        spec,
        evidence: sidecar.elements,
        evidence_problems: sidecar.problems,
        evidence_unreadable: sidecar.unreadable,
        evidence_present: true,
        evidence_path_label: "assembled evidence.json".to_owned(),
        fingerprint: None,
        spec_digest: Some(sha256_hex(assembled.yaml.as_bytes())),
    })
}

fn parse_spec(bytes: &[u8], source: &str) -> Result<Value, ChangesError> {
    let text = std::str::from_utf8(bytes).map_err(|err| ChangesError::Yaml {
        source: source.to_owned(),
        message: format!("not UTF-8: {err}"),
    })?;
    serde_yaml_ng::from_str(text).map_err(|err| ChangesError::Yaml {
        source: source.to_owned(),
        message: err.to_string(),
    })
}

fn empty_spec() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": { "title": "Empty contract", "version": "0.0.0" },
        "paths": {},
    })
}

// ---------------------------------------------------------------------------
// Evidence sidecar
// ---------------------------------------------------------------------------

/// One element of `evidence.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EvidenceElement {
    /// Evidence grade (`static`, `cited`, `observed:N`, `inferred`).
    #[serde(default)]
    pub evidence: String,
    /// Verified citation, when the element carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<EvidenceCitation>,
}

/// A sidecar as read, with everything that is wrong with its structure.
#[derive(Debug, Default)]
struct LoadedEvidence {
    elements: BTreeMap<String, EvidenceElement>,
    problems: SidecarProblems,
    unreadable: Option<ChangesError>,
}

fn parse_evidence(bytes: &[u8], source: &str) -> Result<LoadedEvidence, ChangesError> {
    let error = |message: String| ChangesError::Evidence {
        source: source.to_owned(),
        message,
    };
    let value: Value = serde_json::from_slice(bytes).map_err(|err| error(err.to_string()))?;
    let mut loaded = LoadedEvidence {
        problems: sidecar_problems(&value),
        ..LoadedEvidence::default()
    };
    let mut unreadable = |message: String| {
        loaded.unreadable.get_or_insert_with(|| error(message));
    };
    match value.get("elements") {
        Some(Value::Object(elements)) => {
            for (pointer, entry) in elements {
                match EvidenceElement::deserialize(entry) {
                    Ok(element) => {
                        loaded.elements.insert(pointer.clone(), element);
                    }
                    Err(err) => unreadable(format!("elements[{pointer:?}]: {err}")),
                }
            }
        }
        None if value.is_object() => {}
        _ => unreadable("root and elements must be objects".to_owned()),
    }
    Ok(loaded)
}

/// Look up the evidence element for `pointer`: exact, then after stripping
/// trailing schema keywords; never a parent pointer.
fn lookup_evidence<'a>(
    elements: &'a BTreeMap<String, EvidenceElement>,
    pointer: &str,
) -> Option<(&'a str, &'a EvidenceElement)> {
    let stripped = strip_schema_keywords(pointer);
    for candidate in [pointer, stripped.as_str()] {
        if let Some((key, element)) = elements.get_key_value(candidate) {
            return Some((key.as_str(), element));
        }
        // Fingerprint header names are canonical lowercase; evidence keeps
        // the source spelling, so match only the header-name token
        // case-insensitively (path/operation/status segments stay exact).
        if candidate.contains("/headers/") {
            let mut matches = elements
                .iter()
                .filter(|(key, _)| header_pointer_matches_case_insensitive(candidate, key));
            if let Some((key, element)) = matches.next()
                && matches.next().is_none()
            {
                return Some((key.as_str(), element));
            }
        }
    }
    None
}

fn header_pointer_matches_case_insensitive(candidate: &str, key: &str) -> bool {
    let Some((candidate_prefix, candidate_rest)) = candidate.split_once("/headers/") else {
        return false;
    };
    let Some((key_prefix, key_rest)) = key.split_once("/headers/") else {
        return false;
    };
    fn is_response_header_prefix(prefix: &str) -> bool {
        if let Some(status) = prefix.strip_prefix("/x-static-fallback/responses/") {
            return !status.is_empty() && !status.contains('/');
        }
        let Some(route_and_status) = prefix.strip_prefix("/paths/") else {
            return false;
        };
        let Some((route, status)) = route_and_status.split_once("/responses/") else {
            return false;
        };
        !route.is_empty() && !route.contains('/') && !status.is_empty() && !status.contains('/')
    }
    if candidate_prefix != key_prefix
        || !is_response_header_prefix(candidate_prefix)
        || !is_response_header_prefix(key_prefix)
    {
        return false;
    }
    fn split_header(rest: &str) -> (&str, Option<&str>) {
        match rest.split_once('/') {
            Some((header, tail)) => (header, Some(tail)),
            None => (rest, None),
        }
    }
    let (candidate_header, candidate_tail) = split_header(candidate_rest);
    let (key_header, key_tail) = split_header(key_rest);
    candidate_header.eq_ignore_ascii_case(key_header) && candidate_tail == key_tail
}

/// Schema keywords that may trail an element pointer in a structural diff
/// (for example `/properties/id/type`) but are not evidence elements
/// themselves.
const SCHEMA_KEYWORDS: [&str; 41] = [
    "type",
    "required",
    "format",
    "enum",
    "nullable",
    "default",
    "description",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "minProperties",
    "maxProperties",
    "uniqueItems",
    "pattern",
    "additionalProperties",
    "$ref",
    "properties",
    "items",
    "content",
    "schema",
    "boolean",
    "headers",
    "operationId",
    "x-fingerprint-truncated",
    "const",
    "oneOf",
    "anyOf",
    "allOf",
    "not",
    "patternProperties",
    "prefixItems",
    "discriminator",
    "xml",
    "x-fingerprint-unsupported",
    "x-fingerprint-truncated-sha256",
];

fn strip_schema_keywords(pointer: &str) -> String {
    let mut current = pointer.to_owned();
    while let Some((head, tail)) = current.rsplit_once('/') {
        let schema_array_index = !tail.is_empty()
            && tail.bytes().all(|byte| byte.is_ascii_digit())
            && matches!(
                head.rsplit('/').next(),
                Some("oneOf" | "anyOf" | "allOf" | "prefixItems")
            );
        if !SCHEMA_KEYWORDS.contains(&tail) && !schema_array_index {
            break;
        }
        // Never strip a property/pattern/tuple entry that is literally named
        // like a keyword: `/components/schemas/User/properties/type` is the
        // property `type`, and a patternProperties key may also be `type`.
        if !schema_array_index
            && (head.ends_with("/properties")
                || head.ends_with("/patternProperties")
                || head.ends_with("/prefixItems"))
        {
            break;
        }
        current = head.to_owned();
    }
    current
}

fn evidence_ref(
    elements: &BTreeMap<String, EvidenceElement>,
    pointer: &str,
) -> Option<EvidenceRef> {
    let (matched, element) = lookup_evidence(elements, pointer)?;
    Some(EvidenceRef {
        pointer: matched.to_owned(),
        evidence: element.evidence.clone(),
        citation: element.citation.clone(),
    })
}

fn attach_evidence(
    change: &mut Change,
    from_evidence: &BTreeMap<String, EvidenceElement>,
    to_evidence: &BTreeMap<String, EvidenceElement>,
    from_view: &SpecView,
    to_view: &SpecView,
) {
    let before_pointer = change
        .pointer_before
        .clone()
        .unwrap_or_else(|| change.pointer.clone());
    let after_pointer = change
        .pointer_after
        .clone()
        .unwrap_or_else(|| change.pointer.clone());
    change.evidence_before = if change.skip_before {
        None
    } else {
        evidence_ref(from_evidence, &before_pointer)
    };
    change.evidence_after = if change.skip_after {
        None
    } else {
        evidence_ref(to_evidence, &after_pointer)
    };
    if change.affected_operations.is_empty() {
        if let Some(label) = change.operation_label() {
            change.affected_operations.push(label);
        } else if let Some(name) = schema_name_from_pointer(&change.pointer) {
            let mut operations = BTreeSet::new();
            if let Some(uses) = from_view.schema_uses.get(&name) {
                operations.extend(uses.iter().cloned());
            }
            if let Some(uses) = to_view.schema_uses.get(&name) {
                operations.extend(uses.iter().cloned());
            }
            change.affected_operations.extend(operations);
        }
    }
}

fn schema_name_from_pointer(pointer: &str) -> Option<String> {
    let rest = pointer.strip_prefix("/components/schemas/")?;
    let token = rest.split('/').next()?;
    unescape_token(token).ok()
}

// ---------------------------------------------------------------------------
// Spec view
// ---------------------------------------------------------------------------

/// One OpenAPI operation identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct OperationKey {
    method: String,
    path: String,
}

impl OperationKey {
    fn label(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

struct PathItemParameters {
    values: Vec<Value>,
    /// Pointer to the resolved path item, which differs from the alias under
    /// `paths` when the operation came through a path-item `$ref`.
    pointer: String,
}

/// Indexed view of one OpenAPI document.
struct SpecView {
    doc: Value,
    paths: usize,
    operations: BTreeMap<OperationKey, Value>,
    /// Path-item-level parameters keyed by operation identity. Operation
    /// parameters override these by `(in, name)`.
    path_item_parameters: BTreeMap<OperationKey, PathItemParameters>,
    schemas: BTreeMap<String, Value>,
    /// Schema name -> operations that reference it.
    schema_uses: BTreeMap<String, BTreeSet<String>>,
}

impl SpecView {
    fn new(doc: &Value) -> Self {
        let mut operations = BTreeMap::new();
        let mut path_item_parameters = BTreeMap::new();
        if let Some(paths) = doc.get("paths").and_then(Value::as_object) {
            for (path, raw_item) in paths {
                let (item, item_pointer) = resolve_path_item(doc, path, raw_item);
                let item_parameters = PathItemParameters {
                    values: item
                        .get("parameters")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                    pointer: item_pointer,
                };
                for method in HTTP_METHODS {
                    if let Some(operation) = item.get(method) {
                        let key = OperationKey {
                            method: method.to_ascii_uppercase(),
                            path: path.clone(),
                        };
                        operations.insert(key.clone(), operation.clone());
                        path_item_parameters.insert(
                            key,
                            PathItemParameters {
                                values: item_parameters.values.clone(),
                                pointer: item_parameters.pointer.clone(),
                            },
                        );
                    }
                }
            }
        }
        let schemas: BTreeMap<String, Value> = doc
            .get("components")
            .and_then(|components| components.get("schemas"))
            .and_then(Value::as_object)
            .map(|schemas| {
                schemas
                    .iter()
                    .map(|(name, schema)| (name.clone(), schema.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut schema_uses: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (key, operation) in &operations {
            for name in reachable_schema_refs(doc, operation) {
                schema_uses.entry(name).or_default().insert(key.label());
            }
        }
        let paths = doc
            .get("paths")
            .and_then(Value::as_object)
            .map_or(0, serde_json::Map::len);
        Self {
            doc: doc.clone(),
            paths,
            operations,
            path_item_parameters,
            schemas,
            schema_uses,
        }
    }
}

/// Resolve a local path-item `$ref` chain like the fingerprint extractor does,
/// retaining the final pointer so parameter evidence joins the actual source
/// element rather than a nonexistent `parameters` child of the alias.
fn resolve_path_item<'a>(doc: &'a Value, path: &str, item: &'a Value) -> (&'a Value, String) {
    let mut current = item;
    let mut current_pointer = append_token("/paths", path);
    let mut visited = BTreeSet::new();
    for _ in 0..=8 {
        let Some(reference) = current.get("$ref").and_then(Value::as_str) else {
            break;
        };
        let Some(pointer) = reference.strip_prefix('#') else {
            break;
        };
        if !visited.insert(pointer.to_owned()) {
            break;
        }
        let Some(resolved) = resolve_pointer(doc, pointer) else {
            break;
        };
        if std::ptr::eq(resolved, current) {
            break;
        }
        current = resolved;
        current_pointer = pointer.to_owned();
    }
    (current, current_pointer)
}

/// Schema names reachable from `root` through local `$ref`s, following
/// component references to a fixed point (operation -> User -> Address, and
/// through `components.parameters` / `requestBodies` / `responses` / ...).
///
/// Traversal is iterative and capped at [`MAX_SCHEMA_DEPTH`] levels, so a
/// pathological document cannot overflow the stack.
fn reachable_schema_refs(doc: &Value, root: &Value) -> BTreeSet<String> {
    let mut schemas = BTreeSet::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<(&Value, usize)> = vec![(root, 0)];
    while let Some((value, depth)) = stack.pop() {
        if depth > MAX_SCHEMA_DEPTH {
            continue;
        }
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    if key != "$ref" {
                        stack.push((child, depth + 1));
                        continue;
                    }
                    let Some(reference) = child.as_str() else {
                        continue;
                    };
                    if let Some(name) = schema_ref_name(reference) {
                        schemas.insert(name);
                    }
                    let Some(pointer) = reference.strip_prefix('#') else {
                        continue;
                    };
                    if visited.insert(pointer.to_owned())
                        && let Some(resolved) = resolve_pointer(doc, pointer)
                    {
                        stack.push((resolved, depth + 1));
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            _ => {}
        }
    }
    schemas
}

fn schema_ref_name(reference: &str) -> Option<String> {
    let rest = reference.strip_prefix("#/components/schemas/")?;
    let token = rest.split('/').next()?;
    if token.is_empty() {
        return None;
    }
    unescape_token(token).ok()
}

fn resolve_pointer<'a>(doc: &'a Value, pointer: &str) -> Option<&'a Value> {
    if pointer.is_empty() {
        return Some(doc);
    }
    let rest = pointer.strip_prefix('/')?;
    let mut current = doc;
    for token in rest.split('/') {
        let token = unescape_token(token).ok()?;
        current = match current {
            Value::Object(map) => map.get(&token)?,
            Value::Array(items) => items.get(token.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

fn resolve_json_ref<'a>(doc: &'a Value, value: &'a Value) -> &'a Value {
    let Some(reference) = value.get("$ref").and_then(Value::as_str) else {
        return value;
    };
    let Some(pointer) = reference.strip_prefix('#') else {
        return value;
    };
    resolve_pointer(doc, pointer).unwrap_or(value)
}

// ---------------------------------------------------------------------------
// Native structural diff
// ---------------------------------------------------------------------------

/// Operation counts for the summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Operations {
    added: usize,
    removed: usize,
    changed: usize,
}

struct NativeDiff {
    changes: Vec<Change>,
    operations: Operations,
}

/// Where a schema is used, which decides how strict a change is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Usage {
    Request,
    Response,
    Component,
}

fn native_diff(from: &SpecView, to: &SpecView) -> NativeDiff {
    let mut changes = Vec::new();
    let mut operations = Operations::default();

    let mut removed: BTreeSet<OperationKey> = from
        .operations
        .keys()
        .filter(|key| !to.operations.contains_key(*key))
        .cloned()
        .collect();
    let mut added: BTreeSet<OperationKey> = to
        .operations
        .keys()
        .filter(|key| !from.operations.contains_key(*key))
        .cloned()
        .collect();
    operations.added = added.len();
    operations.removed = removed.len();

    // Pair path moves by operationId or a version-insensitive path before
    // reporting removed + added.
    let mut moved = Vec::new();
    for old_key in removed.clone() {
        let old_op = &from.operations[&old_key];
        let matched = added
            .iter()
            .find(|new_key| {
                operations_match_as_moved(&old_key, old_op, new_key, &to.operations[*new_key])
            })
            .cloned();
        if let Some(new_key) = matched {
            removed.remove(&old_key);
            added.remove(&new_key);
            moved.push((old_key, new_key));
        }
    }
    operations.added = added.len();
    operations.removed = removed.len();
    for (old_key, new_key) in moved {
        let before = route_pointer(&old_key.method, &old_key.path);
        let after = route_pointer(&new_key.method, &new_key.path);
        changes.push(
            Change::new("operation_moved", Severity::Breaking, after.clone())
                .with_operation(&new_key.method, &new_key.path)
                .with_before(format!("{} {}", old_key.method, old_key.path))
                .with_after(format!("{} {}", new_key.method, new_key.path))
                .with_pointer_before(before.clone())
                .with_pointer_after(after.clone())
                .with_affected_operations(vec![old_key.label(), new_key.label()]),
        );
        // A moved operation is still the same operation: report its internal
        // changes too, with old-side pointers for the before evidence.
        operations.changed += 1;
        diff_operation(
            &mut changes,
            from,
            to,
            &new_key,
            &from.operations[&old_key],
            &to.operations[&new_key],
            &after,
            &before,
        );
    }
    for key in removed {
        changes.push(
            Change::new(
                "operation_removed",
                Severity::Breaking,
                route_pointer(&key.method, &key.path),
            )
            .with_operation(&key.method, &key.path)
            .with_before(key.label()),
        );
    }
    for key in added {
        changes.push(
            Change::new(
                "operation_added",
                Severity::NonBreaking,
                route_pointer(&key.method, &key.path),
            )
            .with_operation(&key.method, &key.path)
            .with_after(key.label()),
        );
    }

    for (key, old_op) in &from.operations {
        let Some(new_op) = to.operations.get(key) else {
            continue;
        };
        if old_op != new_op {
            operations.changed += 1;
        }
        let base = route_pointer(&key.method, &key.path);
        diff_operation(&mut changes, from, to, key, old_op, new_op, &base, &base);
    }

    diff_schemas(&mut changes, from, to);

    NativeDiff {
        changes,
        operations,
    }
}

/// Whether two operations on different paths are the same endpoint moved:
/// same method (guaranteed by the key), and the same non-empty operationId or
/// the same path ignoring whole `v<digits>` segments.
fn operations_match_as_moved(
    old_key: &OperationKey,
    old: &Value,
    new_key: &OperationKey,
    new: &Value,
) -> bool {
    if old_key.method != new_key.method {
        return false;
    }
    let old_id = old.get("operationId").and_then(Value::as_str);
    let new_id = new.get("operationId").and_then(Value::as_str);
    if let (Some(old_id), Some(new_id)) = (old_id, new_id)
        && !old_id.is_empty()
        && old_id == new_id
    {
        return true;
    }
    normalized_path(&old_key.path) == normalized_path(&new_key.path)
}

fn normalized_path(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            let lower = segment.to_ascii_lowercase();
            if lower.len() > 1
                && lower.starts_with('v')
                && lower[1..].chars().all(|ch| ch.is_ascii_digit())
            {
                "v"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[allow(clippy::too_many_arguments)]
fn diff_operation(
    changes: &mut Vec<Change>,
    from: &SpecView,
    to: &SpecView,
    key: &OperationKey,
    old_op: &Value,
    new_op: &Value,
    base: &str,
    base_before: &str,
) {
    let start = changes.len();
    // Parameters, keyed by (in, name) so list reordering is not a change.
    let old_params = parameters(old_op);
    let new_params = parameters(new_op);
    let old_index: BTreeMap<String, usize> = old_params
        .iter()
        .enumerate()
        .filter_map(|(index, parameter)| parameter_key(parameter).map(|key| (key, index)))
        .collect();
    let new_index: BTreeMap<String, usize> = new_params
        .iter()
        .enumerate()
        .filter_map(|(index, parameter)| parameter_key(parameter).map(|key| (key, index)))
        .collect();
    for (parameter_key_value, index) in &new_index {
        let pointer = append_token(&append_token(base, "parameters"), &index.to_string());
        match old_index.get(parameter_key_value) {
            None => {
                let parameter = &new_params[*index];
                let required = parameter
                    .get("required")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                changes.push(
                    Change::new(
                        "parameter_added",
                        if required {
                            Severity::Breaking
                        } else {
                            Severity::NonBreaking
                        },
                        pointer,
                    )
                    .with_operation(&key.method, &key.path)
                    .with_after(describe_parameter(parameter)),
                );
            }
            Some(old_position) => {
                let old_parameter = &old_params[*old_position];
                let new_parameter = &new_params[*index];
                diff_parameter(
                    changes,
                    &key.method,
                    &key.path,
                    &pointer,
                    &append_token(
                        &append_token(base_before, "parameters"),
                        &old_position.to_string(),
                    ),
                    old_parameter,
                    new_parameter,
                );
            }
        }
    }
    for (parameter_key_value, index) in &old_index {
        if new_index.contains_key(parameter_key_value) {
            continue;
        }
        let pointer = append_token(&append_token(base_before, "parameters"), &index.to_string());
        changes.push(
            Change::new("parameter_removed", Severity::Breaking, pointer)
                .with_operation(&key.method, &key.path)
                .with_before(describe_parameter(old_params[*index])),
        );
    }

    // Request body.
    let old_body = old_op.get("requestBody");
    let new_body = new_op.get("requestBody");
    let body_pointer = append_token(base, "requestBody");
    match (old_body, new_body) {
        (None, Some(body)) => {
            let required = body
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            changes.push(
                Change::new(
                    "request_body_added",
                    if required {
                        Severity::Breaking
                    } else {
                        Severity::NonBreaking
                    },
                    body_pointer,
                )
                .with_operation(&key.method, &key.path)
                .with_after(describe_body(body)),
            );
        }
        (Some(body), None) => {
            changes.push(
                Change::new("request_body_removed", Severity::Breaking, body_pointer)
                    .with_operation(&key.method, &key.path)
                    .with_before(describe_body(body)),
            );
        }
        (Some(old_body), Some(new_body)) => {
            let old_required = old_body
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let new_required = new_body
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if old_required != new_required {
                changes.push(
                    Change::new(
                        "request_body_required_changed",
                        if new_required {
                            Severity::Breaking
                        } else {
                            Severity::NonBreaking
                        },
                        body_pointer.clone(),
                    )
                    .with_operation(&key.method, &key.path)
                    .with_before(format!("required={old_required}"))
                    .with_after(format!("required={new_required}")),
                );
            }
            diff_content(
                changes,
                from,
                to,
                &key.method,
                &key.path,
                &body_pointer,
                Usage::Request,
                old_body.get("content"),
                new_body.get("content"),
            );
        }
        (None, None) => {}
    }

    // Responses by status key.
    let old_responses = responses(old_op);
    let new_responses = responses(new_op);
    for (status, old_response) in &old_responses {
        let pointer = append_token(&append_token(base, "responses"), status);
        match new_responses.get(status) {
            None => changes.push(
                Change::new("response_removed", Severity::Breaking, pointer)
                    .with_operation(&key.method, &key.path)
                    .with_before(format!("status {status}"))
                    .with_affected_operations(vec![key.label()]),
            ),
            Some(new_response) => {
                diff_content(
                    changes,
                    from,
                    to,
                    &key.method,
                    &key.path,
                    &pointer,
                    Usage::Response,
                    old_response.get("content"),
                    new_response.get("content"),
                );
            }
        }
    }
    for status in new_responses.keys() {
        if old_responses.contains_key(status) {
            continue;
        }
        let pointer = append_token(&append_token(base, "responses"), status);
        changes.push(
            Change::new("response_added", Severity::NonBreaking, pointer)
                .with_operation(&key.method, &key.path)
                .with_after(format!("status {status}")),
        );
    }

    // Security requirements are not structurally classified; flag changes
    // for review.
    if old_op.get("security") != new_op.get("security") {
        changes.push(
            Change::new(
                "operation_security_changed",
                Severity::Review,
                base.to_owned(),
            )
            .with_operation(&key.method, &key.path)
            .with_before(compact_json(old_op.get("security")))
            .with_after(compact_json(new_op.get("security"))),
        );
    }

    if base_before != base {
        for change in &mut changes[start..] {
            if change.pointer_before.is_none()
                && let Some(rest) = change.pointer.strip_prefix(base)
            {
                change.pointer_before = Some(format!("{base_before}{rest}"));
            }
        }
    }
}

/// Compare the `components.schemas` section, pairing structurally identical
/// removed/added schemas as renames first.
fn diff_schemas(changes: &mut Vec<Change>, from: &SpecView, to: &SpecView) {
    let mut removed: BTreeSet<String> = from
        .schemas
        .keys()
        .filter(|name| !to.schemas.contains_key(*name))
        .cloned()
        .collect();
    let mut added: BTreeSet<String> = to
        .schemas
        .keys()
        .filter(|name| !from.schemas.contains_key(*name))
        .cloned()
        .collect();

    for old_name in removed.clone() {
        let Some(new_name) = added.iter().find(|new_name| {
            schemas_equivalent(
                &from.doc,
                &to.doc,
                &from.schemas[&old_name],
                &to.schemas[*new_name],
            )
        }) else {
            continue;
        };
        let new_name = new_name.clone();
        removed.remove(&old_name);
        added.remove(&new_name);
        let before_pointer = schema_pointer(&old_name);
        let after_pointer = schema_pointer(&new_name);
        let mut affected = BTreeSet::new();
        if let Some(uses) = from.schema_uses.get(&old_name) {
            affected.extend(uses.iter().cloned());
        }
        if let Some(uses) = to.schema_uses.get(&new_name) {
            affected.extend(uses.iter().cloned());
        }
        changes.push(
            Change::new("schema_renamed", Severity::Review, after_pointer.clone())
                .with_before(old_name)
                .with_after(new_name)
                .with_pointer_before(before_pointer)
                .with_pointer_after(after_pointer)
                .with_affected_operations(affected.into_iter().collect()),
        );
    }

    for name in removed {
        let severity = if from.schema_uses.contains_key(&name) {
            Severity::Breaking
        } else {
            Severity::Review
        };
        changes.push(
            Change::new("schema_removed", severity, schema_pointer(&name))
                .with_before(name.clone())
                .with_affected_operations(
                    from.schema_uses
                        .get(&name)
                        .map(|uses| uses.iter().cloned().collect())
                        .unwrap_or_default(),
                ),
        );
    }
    for name in added {
        changes.push(
            Change::new("schema_added", Severity::NonBreaking, schema_pointer(&name))
                .with_after(name),
        );
    }
    for (name, old_schema) in &from.schemas {
        let Some(new_schema) = to.schemas.get(name) else {
            continue;
        };
        diff_schema_pair(
            changes,
            from,
            to,
            old_schema,
            new_schema,
            &schema_pointer(name),
            Usage::Component,
            None,
            0,
        );
    }
}

fn diff_parameter(
    changes: &mut Vec<Change>,
    method: &str,
    path: &str,
    new_pointer: &str,
    old_pointer: &str,
    old_parameter: &Value,
    new_parameter: &Value,
) {
    let old_required = old_parameter
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let new_required = new_parameter
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if old_required != new_required {
        changes.push(
            Change::new(
                "parameter_required_changed",
                if new_required {
                    Severity::Breaking
                } else {
                    Severity::NonBreaking
                },
                new_pointer.to_owned(),
            )
            .with_operation(method, path)
            .with_before(format!("required={old_required}"))
            .with_after(format!("required={new_required}"))
            .with_pointer_before(old_pointer.to_owned())
            .with_pointer_after(new_pointer.to_owned()),
        );
    }
    let old_schema = old_parameter.get("schema");
    let new_schema = new_parameter.get("schema");
    if old_schema != new_schema {
        let old_type = schema_type(&old_schema.cloned().unwrap_or(Value::Null));
        let new_type = schema_type(&new_schema.cloned().unwrap_or(Value::Null));
        let severity = if old_type != new_type {
            Severity::Breaking
        } else {
            Severity::Review
        };
        changes.push(
            Change::new(
                if old_type != new_type {
                    "parameter_type_changed"
                } else {
                    "parameter_schema_changed"
                },
                severity,
                new_pointer.to_owned(),
            )
            .with_operation(method, path)
            .with_before(compact_json(old_schema))
            .with_after(compact_json(new_schema))
            .with_pointer_before(old_pointer.to_owned())
            .with_pointer_after(new_pointer.to_owned()),
        );
    }
}

fn parameters(operation: &Value) -> Vec<&Value> {
    operation
        .get("parameters")
        .and_then(Value::as_array)
        .map(|parameters| parameters.iter().collect())
        .unwrap_or_default()
}

fn parameter_key(parameter: &Value) -> Option<String> {
    let name = parameter.get("name")?.as_str()?;
    let location = parameter.get("in")?.as_str()?;
    Some(format!("{location}:{name}"))
}

fn describe_parameter(parameter: &Value) -> String {
    let name = parameter
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("(unnamed)");
    let location = parameter
        .get("in")
        .and_then(Value::as_str)
        .unwrap_or("(unknown)");
    let required = parameter
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    format!("{name} (in {location}, required={required})")
}

fn responses(operation: &Value) -> BTreeMap<String, Value> {
    operation
        .get("responses")
        .and_then(Value::as_object)
        .map(|responses| {
            responses
                .iter()
                .map(|(status, response)| (status.clone(), response.clone()))
                .collect()
        })
        .unwrap_or_default()
}

fn describe_body(body: &Value) -> String {
    let required = body
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    format!("request body (required={required})")
}

fn media_schemas(content: Option<&Value>) -> BTreeMap<String, Value> {
    content
        .and_then(Value::as_object)
        .map(|content| {
            content
                .iter()
                .map(|(media_type, entry)| {
                    (
                        normalize_media_type(media_type),
                        entry.get("schema").cloned().unwrap_or(Value::Null),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn diff_content(
    changes: &mut Vec<Change>,
    from: &SpecView,
    to: &SpecView,
    method: &str,
    path: &str,
    pointer: &str,
    usage: Usage,
    old_content: Option<&Value>,
    new_content: Option<&Value>,
) {
    let old = media_schemas(old_content);
    let new = media_schemas(new_content);
    for (media_type, old_schema) in &old {
        match new.get(media_type) {
            None => changes.push(
                Change::new("media_type_removed", Severity::Breaking, pointer.to_owned())
                    .with_operation(method, path)
                    .with_before(format!("{media_type}: {}", compact_json(Some(old_schema)))),
            ),
            Some(new_schema) => diff_schema_pair(
                changes,
                from,
                to,
                old_schema,
                new_schema,
                pointer,
                usage,
                Some((method, path)),
                0,
            ),
        }
    }
    for media_type in new.keys() {
        if old.contains_key(media_type) {
            continue;
        }
        changes.push(
            Change::new(
                "media_type_added",
                Severity::NonBreaking,
                pointer.to_owned(),
            )
            .with_operation(method, path)
            .with_after(media_type.clone()),
        );
    }
}

fn schema_type(value: &Value) -> String {
    match value.get("type") {
        Some(Value::String(schema_type)) => schema_type.clone(),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("|"),
        _ => "any".to_owned(),
    }
}

fn schema_type_set(value: &Value) -> BTreeSet<String> {
    match value.get("type") {
        Some(Value::String(schema_type)) => BTreeSet::from([schema_type.clone()]),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => BTreeSet::new(),
    }
}

fn type_change_severity(old: &Value, new: &Value) -> Severity {
    let old_set = schema_type_set(old);
    let new_set = schema_type_set(new);
    if old_set == new_set {
        return Severity::Review;
    }
    // An empty set means "no type constraint" (universal).
    let narrowed = if old_set.is_empty() {
        !new_set.is_empty()
    } else if new_set.is_empty() {
        false
    } else {
        new_set.is_subset(&old_set)
    };
    if narrowed {
        return Severity::Breaking;
    }
    let widened = if new_set.is_empty() {
        true
    } else if old_set.is_empty() {
        false
    } else {
        old_set.is_subset(&new_set)
    };
    if widened {
        let added: BTreeSet<&String> = new_set.difference(&old_set).collect();
        if added.iter().all(|value| value.as_str() == "null") {
            Severity::NonBreaking
        } else {
            Severity::Review
        }
    } else {
        Severity::Breaking
    }
}

fn object_properties(value: &Value) -> BTreeMap<String, Value> {
    value
        .get("properties")
        .and_then(Value::as_object)
        .map(|properties| {
            properties
                .iter()
                .map(|(name, schema)| (name.clone(), schema.clone()))
                .collect()
        })
        .unwrap_or_default()
}

fn required_set(value: &Value) -> BTreeSet<String> {
    value
        .get("required")
        .and_then(Value::as_array)
        .map(|required| {
            required
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn enum_values(value: &Value) -> Option<BTreeSet<String>> {
    value.get("enum").and_then(Value::as_array).map(|values| {
        values
            .iter()
            .map(|value| serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned()))
            .collect()
    })
}

fn describe_schema(value: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(reference) = value.get("$ref").and_then(Value::as_str) {
        parts.push(format!("$ref={reference}"));
    }
    if value.get("type").is_some() {
        parts.push(format!("type={}", schema_type(value)));
    }
    if let Some(format) = value.get("format").and_then(Value::as_str) {
        parts.push(format!("format={format}"));
    }
    if let Some(values) = enum_values(value) {
        parts.push(format!(
            "enum=[{}]",
            values.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if parts.is_empty() {
        bounded_json(value, 160)
    } else {
        parts.join(" ")
    }
}

fn compact_json(value: Option<&Value>) -> String {
    value
        .map(|value| serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned()))
        .unwrap_or_else(|| "null".to_owned())
}

fn bounded_json(value: &Value, max: usize) -> String {
    let text = compact_json(Some(value));
    if text.chars().count() <= max {
        text
    } else {
        let mut truncated: String = text.chars().take(max).collect();
        truncated.push_str("...");
        truncated
    }
}

#[allow(clippy::too_many_arguments)]
fn diff_schema_pair(
    changes: &mut Vec<Change>,
    from: &SpecView,
    to: &SpecView,
    old: &Value,
    new: &Value,
    pointer: &str,
    usage: Usage,
    operation: Option<(&str, &str)>,
    depth: usize,
) {
    if depth > MAX_SCHEMA_DEPTH {
        let mut change = Change::new("schema_nesting_limit", Severity::Review, pointer.to_owned())
            .with_before("comparison stopped at the nesting cap")
            .with_after(format!("depth > {MAX_SCHEMA_DEPTH}"));
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
        return;
    }
    let old_ref = old.get("$ref").and_then(Value::as_str);
    let new_ref = new.get("$ref").and_then(Value::as_str);
    if old_ref.is_some() || new_ref.is_some() {
        if old_ref != new_ref {
            let equivalent = schemas_equivalent(&from.doc, &to.doc, old, new);
            let mut change = Change::new(
                "schema_ref_changed",
                if equivalent {
                    Severity::Review
                } else {
                    Severity::Breaking
                },
                pointer.to_owned(),
            )
            .with_before(
                old_ref
                    .map(str::to_owned)
                    .unwrap_or_else(|| "(inline)".to_owned()),
            )
            .with_after(
                new_ref
                    .map(str::to_owned)
                    .unwrap_or_else(|| "(inline)".to_owned()),
            );
            if let Some((method, path)) = operation {
                change = change.with_operation(method, path);
            }
            changes.push(change);
        }
        return;
    }

    let old_type = schema_type(old);
    let new_type = schema_type(new);
    if old_type != new_type {
        let mut change = Change::new(
            "schema_type_changed",
            type_change_severity(old, new),
            pointer.to_owned(),
        )
        .with_before(old_type)
        .with_after(new_type);
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
    }

    let old_properties = object_properties(old);
    let new_properties = object_properties(new);
    let old_required = required_set(old);
    let new_required = required_set(new);

    // Pair property renames (same structure under a different name).
    let mut removed: BTreeSet<String> = old_properties
        .keys()
        .filter(|name| !new_properties.contains_key(*name))
        .cloned()
        .collect();
    let mut added: BTreeSet<String> = new_properties
        .keys()
        .filter(|name| !old_properties.contains_key(*name))
        .cloned()
        .collect();
    let mut renamed: BTreeMap<String, String> = BTreeMap::new();
    for old_name in removed.clone() {
        let Some(new_name) = added.iter().find(|new_name| {
            schemas_equivalent(
                &from.doc,
                &to.doc,
                &old_properties[&old_name],
                &new_properties[*new_name],
            )
        }) else {
            continue;
        };
        let new_name = new_name.clone();
        removed.remove(&old_name);
        added.remove(&new_name);
        renamed.insert(old_name.clone(), new_name.clone());
        let old_pointer = append_token(&append_token(pointer, "properties"), &old_name);
        let new_pointer = append_token(&append_token(pointer, "properties"), &new_name);
        let mut change = Change::new(
            "schema_property_renamed",
            Severity::Review,
            new_pointer.clone(),
        )
        .with_before(old_name.clone())
        .with_after(new_name.clone())
        .with_pointer_before(old_pointer)
        .with_pointer_after(new_pointer);
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
    }

    for name in &removed {
        let property = &old_properties[name];
        let severity = match usage {
            Usage::Response => Severity::Breaking,
            Usage::Request => {
                if old_required.contains(name) {
                    Severity::Breaking
                } else {
                    Severity::Review
                }
            }
            Usage::Component => Severity::Breaking,
        };
        let pointer = append_token(&append_token(pointer, "properties"), name);
        let mut change = Change::new("schema_property_removed", severity, pointer)
            .with_before(format!("{name}: {}", describe_schema(property)));
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
    }
    for name in &added {
        let property = &new_properties[name];
        let severity = match usage {
            Usage::Request => {
                if new_required.contains(name) {
                    Severity::Breaking
                } else {
                    Severity::NonBreaking
                }
            }
            Usage::Response | Usage::Component => {
                if new_required.contains(name) {
                    Severity::Review
                } else {
                    Severity::NonBreaking
                }
            }
        };
        let pointer = append_token(&append_token(pointer, "properties"), name);
        let mut change = Change::new("schema_property_added", severity, pointer)
            .with_after(format!("{name}: {}", describe_schema(property)));
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
    }

    for (name, old_property) in &old_properties {
        let Some(new_property) = new_properties.get(name) else {
            continue;
        };
        if renamed.values().any(|new_name| new_name == name) {
            continue;
        }
        let was_required = old_required.contains(name);
        let is_required = new_required.contains(name);
        if was_required != is_required {
            let severity = match (was_required, is_required, usage) {
                (false, true, Usage::Response) => Severity::NonBreaking,
                (false, true, _) => Severity::Breaking,
                (true, false, Usage::Response) => Severity::Breaking,
                (true, false, Usage::Component) => Severity::Review,
                (true, false, Usage::Request) => Severity::NonBreaking,
                (true, true, _) | (false, false, _) => Severity::Review,
            };
            let pointer = append_token(&append_token(pointer, "properties"), name);
            let mut change = Change::new("schema_property_required_changed", severity, pointer)
                .with_before(format!("required={was_required}"))
                .with_after(format!("required={is_required}"));
            if let Some((method, path)) = operation {
                change = change.with_operation(method, path);
            }
            changes.push(change);
        }
        let property_pointer = append_token(&append_token(pointer, "properties"), name);
        diff_schema_pair(
            changes,
            from,
            to,
            old_property,
            new_property,
            &property_pointer,
            usage,
            operation,
            depth + 1,
        );
    }

    let old_enum = enum_values(old);
    let new_enum = enum_values(new);
    if old_enum != new_enum
        && let (Some(old_values), Some(new_values)) = (old_enum, new_enum)
    {
        for removed_value in old_values.difference(&new_values) {
            let mut change = Change::new(
                "schema_enum_value_removed",
                Severity::Breaking,
                pointer.to_owned(),
            )
            .with_before(removed_value.clone());
            if let Some((method, path)) = operation {
                change = change.with_operation(method, path);
            }
            changes.push(change);
        }
        for added_value in new_values.difference(&old_values) {
            let mut change = Change::new(
                "schema_enum_value_added",
                Severity::Review,
                pointer.to_owned(),
            )
            .with_after(added_value.clone());
            if let Some((method, path)) = operation {
                change = change.with_operation(method, path);
            }
            changes.push(change);
        }
    }

    if let (Some(old_items), Some(new_items)) = (old.get("items"), new.get("items")) {
        let items_pointer = append_token(pointer, "items");
        diff_schema_pair(
            changes,
            from,
            to,
            old_items,
            new_items,
            &items_pointer,
            usage,
            operation,
            depth + 1,
        );
    }

    let old_format = old.get("format").and_then(Value::as_str);
    let new_format = new.get("format").and_then(Value::as_str);
    if old_format != new_format {
        let mut change = Change::new(
            "schema_format_changed",
            Severity::Review,
            pointer.to_owned(),
        )
        .with_before(old_format.unwrap_or("(none)"))
        .with_after(new_format.unwrap_or("(none)"));
        if let Some((method, path)) = operation {
            change = change.with_operation(method, path);
        }
        changes.push(change);
    }
}

/// Structural equality used for rename detection, resolving local `$ref`s
/// and ignoring annotations that do not change the payload shape.
fn schemas_equivalent(old_doc: &Value, new_doc: &Value, old: &Value, new: &Value) -> bool {
    let mut visited = BTreeSet::new();
    equivalent_inner(old_doc, new_doc, old, new, &mut visited, 0)
}

fn equivalent_inner(
    old_doc: &Value,
    new_doc: &Value,
    old: &Value,
    new: &Value,
    visited: &mut BTreeSet<(String, String)>,
    depth: usize,
) -> bool {
    const IGNORED_KEYS: [&str; 6] = [
        "description",
        "title",
        "example",
        "examples",
        "$comment",
        "$id",
    ];
    if depth > 32 {
        return false;
    }
    let old_resolved = resolve_json_ref(old_doc, old);
    let new_resolved = resolve_json_ref(new_doc, new);
    if !std::ptr::eq(old_resolved, old) || !std::ptr::eq(new_resolved, new) {
        let old_ref = compact_json(old.get("$ref"));
        let new_ref = compact_json(new.get("$ref"));
        if !visited.insert((old_ref, new_ref)) {
            return true;
        }
        return equivalent_inner(
            old_doc,
            new_doc,
            old_resolved,
            new_resolved,
            visited,
            depth + 1,
        );
    }
    match (old, new) {
        (Value::Object(old_map), Value::Object(new_map)) => {
            let old_keys: BTreeSet<&String> = old_map
                .keys()
                .filter(|key| !IGNORED_KEYS.contains(&key.as_str()))
                .collect();
            let new_keys: BTreeSet<&String> = new_map
                .keys()
                .filter(|key| !IGNORED_KEYS.contains(&key.as_str()))
                .collect();
            if old_keys != new_keys {
                return false;
            }
            old_keys.iter().all(|key| {
                let old_value = &old_map[*key];
                let new_value = &new_map[*key];
                // These JSON Schema keywords are sets: order is not semantic.
                if matches!(key.as_str(), "required" | "enum" | "type")
                    && let (Value::Array(old_items), Value::Array(new_items)) =
                        (old_value, new_value)
                {
                    return unordered_array_eq(old_items, new_items);
                }
                equivalent_inner(old_doc, new_doc, old_value, new_value, visited, depth + 1)
            })
        }
        (Value::Array(old_items), Value::Array(new_items)) => {
            old_items.len() == new_items.len()
                && old_items.iter().zip(new_items).all(|(old_item, new_item)| {
                    equivalent_inner(old_doc, new_doc, old_item, new_item, visited, depth + 1)
                })
        }
        _ => old == new,
    }
}

/// Compare two JSON arrays as multisets of their serialized values.
fn unordered_array_eq(old: &[Value], new: &[Value]) -> bool {
    if old.len() != new.len() {
        return false;
    }
    let mut old_values: Vec<String> = old.iter().map(|value| compact_json(Some(value))).collect();
    let mut new_values: Vec<String> = new.iter().map(|value| compact_json(Some(value))).collect();
    old_values.sort_unstable();
    new_values.sort_unstable();
    old_values == new_values
}

// ---------------------------------------------------------------------------
// Optional Vimanam diff
// ---------------------------------------------------------------------------

struct MappedVimanam {
    version: String,
    changes: Vec<Change>,
    operations: Operations,
}

#[derive(Debug, Deserialize)]
struct VimanamDiffDocument {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    generator: Option<VimanamGenerator>,
    #[serde(default)]
    summary: Option<VimanamDiffSummary>,
    #[serde(default)]
    changes: Vec<VimanamDiffChange>,
}

#[derive(Debug, Deserialize)]
struct VimanamGenerator {
    #[serde(default)]
    version: String,
}

#[derive(Debug, Deserialize, Default)]
struct VimanamDiffSummary {
    #[serde(default)]
    operations_added: usize,
    #[serde(default)]
    operations_removed: usize,
    #[serde(default)]
    operations_changed: usize,
}

#[derive(Debug, Deserialize)]
struct VimanamDiffChange {
    #[serde(default)]
    id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    severity: String,
    #[serde(default)]
    native: Option<VimanamNative>,
    #[serde(default)]
    native_kind: Option<String>,
    #[serde(default)]
    details: Value,
    #[serde(default)]
    same_edit_as: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct VimanamNative {
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    parameter_in: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    pointer: Option<String>,
}

fn try_vimanam_diff(
    options: &ChangesOptions,
    from_side: &LoadedSide,
    to_side: &LoadedSide,
    from_view: &SpecView,
    to_view: &SpecView,
    warnings: &mut Vec<String>,
) -> Result<Option<MappedVimanam>, ChangesError> {
    let mut vimanam_options = VimanamOptions::default();
    if let Some(binary) = &options.vimanam {
        vimanam_options = vimanam_options.with_binary(binary);
    }
    let status = detect_diff(&vimanam_options);
    if !status.is_ready() {
        warnings.push(
            status
                .degradation_reason()
                .unwrap_or_else(|| "vimanam diff is unavailable".to_owned()),
        );
        return Ok(None);
    }
    let version = status.version().unwrap_or("unknown").to_owned();
    // Stage the two documents outside the repository: --spec mode must not
    // write into the repo at all.
    let staging = TempDir::new("nasca-changes-vimanam")?;
    let old_path = staging.path().join("from.openapi.json");
    let new_path = staging.path().join("to.openapi.json");
    fs::write(&old_path, serde_json::to_vec_pretty(&from_side.spec)?)?;
    fs::write(&new_path, serde_json::to_vec_pretty(&to_side.spec)?)?;
    let bytes = match diff_json(&vimanam_options, &old_path, &new_path) {
        Ok(bytes) => bytes,
        Err(err) => {
            warnings.push(format!(
                "vimanam diff failed ({err}); using Nasca's own diff"
            ));
            return Ok(None);
        }
    };
    let document = match parse_vimanam_diff(&bytes) {
        Ok(document) => document,
        Err(reason) => {
            warnings.push(format!(
                "vimanam diff output rejected ({reason}); using Nasca's own diff"
            ));
            return Ok(None);
        }
    };
    let changes = map_vimanam_changes(&document, from_view, to_view);
    let operations = document
        .summary
        .as_ref()
        .map_or_else(Operations::default, |summary| Operations {
            added: summary.operations_added,
            removed: summary.operations_removed,
            changed: summary.operations_changed,
        });
    let version = document
        .generator
        .as_ref()
        .filter(|generator| !generator.version.is_empty())
        .map_or(version, |generator| generator.version.clone());
    Ok(Some(MappedVimanam {
        version,
        changes,
        operations,
    }))
}

/// Parse Vimanam's diff JSON, accepting only Contract v2 output.
fn parse_vimanam_diff(bytes: &[u8]) -> Result<VimanamDiffDocument, String> {
    let document: VimanamDiffDocument =
        serde_json::from_slice(bytes).map_err(|err| err.to_string())?;
    if document.schema_version != 2 {
        return Err(format!(
            "unsupported schema_version {} (expected 2)",
            document.schema_version
        ));
    }
    Ok(document)
}

fn map_vimanam_changes(
    document: &VimanamDiffDocument,
    from_view: &SpecView,
    to_view: &SpecView,
) -> Vec<Change> {
    let positions: BTreeMap<&str, usize> = document
        .changes
        .iter()
        .enumerate()
        .map(|(index, change)| (change.id.as_str(), index))
        .collect();
    let mut changes = Vec::new();
    for (index, change) in document.changes.iter().enumerate() {
        // Contract v2 emits an alias for some edits (`surface_changed` with
        // `same_edit_as`); keep the first record and drop later duplicates.
        let is_alias = change.same_edit_as.as_ref().is_some_and(|aliases| {
            aliases.iter().any(|alias| {
                positions
                    .get(alias.as_str())
                    .is_some_and(|position| *position < index)
            })
        });
        if is_alias {
            continue;
        }
        let severity = match change.severity.as_str() {
            "breaking" => Severity::Breaking,
            "non_breaking" => Severity::NonBreaking,
            _ => Severity::Review,
        };
        let pointer = vimanam_pointer(change, from_view, to_view);
        let before = vimanam_before(change);
        let after = vimanam_after(change);
        let mut mapped = Change::new(
            if change.kind.is_empty() {
                change
                    .native_kind
                    .clone()
                    .unwrap_or_else(|| "vimanam_change".to_owned())
            } else {
                change.kind.clone()
            },
            severity,
            pointer.clone(),
        );
        if let Some(before) = before {
            mapped = mapped.with_before(before);
        }
        if let Some(after) = after {
            mapped = mapped.with_after(after);
        }
        if let Some(native) = &change.native
            && let (Some(method), Some(path)) = (&native.method, &native.path)
        {
            mapped = mapped.with_operation(method, path);
        }
        let (before_pointer, after_pointer) =
            vimanam_evidence_pointers(change, &pointer, from_view, to_view);
        mapped = mapped
            .with_pointer_before(before_pointer)
            .with_pointer_after(after_pointer);
        if change.kind == "operation_moved" {
            let old = change
                .details
                .get("old_method")
                .and_then(Value::as_str)
                .zip(change.details.get("old_path").and_then(Value::as_str))
                .map(|(method, path)| format!("{method} {path}"));
            let new = mapped.operation_label();
            let mut affected: Vec<String> = old.into_iter().chain(new).collect();
            affected.sort();
            affected.dedup();
            mapped = mapped.with_affected_operations(affected);
        }
        changes.push(mapped);
    }
    changes
}

fn vimanam_pointer(change: &VimanamDiffChange, from_view: &SpecView, to_view: &SpecView) -> String {
    if let Some(native) = &change.native {
        if let Some(pointer) = native
            .pointer
            .as_deref()
            .filter(|pointer| !pointer.is_empty())
        {
            if let Some(rest) = pointer.strip_prefix("/types/") {
                let mut parts = rest.splitn(2, '/');
                let name = parts.next().unwrap_or("");
                let tail = parts
                    .next()
                    .map(|tail| format!("/{tail}"))
                    .unwrap_or_default();
                return strip_schema_keywords(&format!("{}{}", schema_pointer(name), tail));
            }
            return strip_schema_keywords(pointer);
        }
        if let (Some(method), Some(path)) = (&native.method, &native.path) {
            let base = route_pointer(method, path);
            if let Some(status) = &native.status {
                return append_token(&append_token(&base, "responses"), status);
            }
            if native.parameter_in.as_deref() == Some("body") {
                return append_token(&base, "requestBody");
            }
            if let Some(location) = &native.parameter_in
                && let Some(name) = change.details.get("name").and_then(Value::as_str)
            {
                if let Some(pointer) = parameter_pointer(to_view, method, path, name, location)
                    .or_else(|| parameter_pointer(from_view, method, path, name, location))
                {
                    return pointer;
                }
                return append_token(&base, "parameters");
            }
            return base;
        }
    }
    if let Some(component) = change.details.get("component").and_then(Value::as_str) {
        let base = schema_pointer(component);
        if let Some(pointer) = change
            .details
            .get("schema_change")
            .and_then(|schema_change| schema_change.get("pointer"))
            .and_then(Value::as_str)
        {
            return strip_schema_keywords(&format!("{base}{pointer}"));
        }
        return base;
    }
    String::new()
}

fn parameter_pointer(
    view: &SpecView,
    method: &str,
    path: &str,
    name: &str,
    location: &str,
) -> Option<String> {
    let key = OperationKey {
        method: method.to_ascii_uppercase(),
        path: path.to_owned(),
    };
    let operation = view.operations.get(&key)?;
    if let Some(index) = operation
        .get("parameters")
        .and_then(Value::as_array)
        .and_then(|parameters| {
            parameters
                .iter()
                .position(|parameter| parameter_matches(&view.doc, parameter, name, location))
        })
    {
        let base = route_pointer(method, path);
        return Some(append_token(
            &append_token(&base, "parameters"),
            &index.to_string(),
        ));
    }
    let path_item = view.path_item_parameters.get(&key)?;
    let index = path_item
        .values
        .iter()
        .position(|parameter| parameter_matches(&view.doc, parameter, name, location))?;
    Some(append_token(
        &append_token(&path_item.pointer, "parameters"),
        &index.to_string(),
    ))
}

fn parameter_matches(doc: &Value, parameter: &Value, name: &str, location: &str) -> bool {
    let parameter = resolve_json_ref(doc, parameter);
    parameter.get("name").and_then(Value::as_str) == Some(name)
        && parameter.get("in").and_then(Value::as_str) == Some(location)
}

fn vimanam_evidence_pointers(
    change: &VimanamDiffChange,
    pointer: &str,
    from_view: &SpecView,
    to_view: &SpecView,
) -> (String, String) {
    if change.kind == "operation_moved"
        && let Some(native) = &change.native
        && let (Some(method), Some(path)) = (&native.method, &native.path)
    {
        let after = route_pointer(method, path);
        let before = change
            .details
            .get("old_method")
            .and_then(Value::as_str)
            .zip(change.details.get("old_path").and_then(Value::as_str))
            .map(|(method, path)| route_pointer(method, path))
            .unwrap_or_else(|| after.clone());
        return (before, after);
    }
    // Parameter list indices can shift between revisions; look each side up
    // by name and location instead of reusing one index pointer.
    if let Some(native) = &change.native
        && let (Some(method), Some(path)) = (&native.method, &native.path)
        && let Some(location) = native.parameter_in.as_deref()
        && location != "body"
        && let Some(name) = change.details.get("name").and_then(Value::as_str)
    {
        let side_pointer = |view: &SpecView| {
            parameter_pointer(view, method, path, name, location)
                .unwrap_or_else(|| pointer.to_owned())
        };
        return (side_pointer(from_view), side_pointer(to_view));
    }
    (pointer.to_owned(), pointer.to_owned())
}

fn vimanam_before(change: &VimanamDiffChange) -> Option<String> {
    present_value(
        change
            .details
            .get("schema_change")
            .and_then(|value| value.get("before")),
    )
    .or_else(|| present_value(change.details.get("before")))
    .or_else(|| {
        change
            .kind
            .ends_with("_removed")
            .then(|| vimanam_entity_label(change))
            .flatten()
    })
}

fn vimanam_after(change: &VimanamDiffChange) -> Option<String> {
    present_value(
        change
            .details
            .get("schema_change")
            .and_then(|value| value.get("after")),
    )
    .or_else(|| present_value(change.details.get("after")))
    .or_else(|| {
        change
            .kind
            .ends_with("_added")
            .then(|| vimanam_entity_label(change))
            .flatten()
    })
    .or_else(|| {
        change
            .kind
            .ends_with("_changed")
            .then(|| vimanam_entity_label(change))
            .flatten()
    })
}

/// `status 404` or `verbose (in query, required=true)` for a Vimanam record.
fn vimanam_entity_label(change: &VimanamDiffChange) -> Option<String> {
    if let Some(status) = change.details.get("status").and_then(Value::as_str) {
        return Some(format!("status {status}"));
    }
    let name = change.details.get("name").and_then(Value::as_str)?;
    let location = change
        .details
        .get("location")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let required = change
        .details
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(format!("{name} (in {location}, required={required})"))
}

fn present_value(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(present) = value.get("present").and_then(Value::as_bool) {
        if !present {
            return Some("(absent)".to_owned());
        }
        return value.get("value").map(|value| compact_json(Some(value)));
    }
    Some(compact_json(Some(value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(value: Value) -> SpecView {
        SpecView::new(&value)
    }

    fn base_spec() -> Value {
        json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": {
                "/users/{id}": {
                    "get": {
                        "operationId": "getUser",
                        "parameters": [
                            { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
                        ],
                        "responses": {
                            "200": {
                                "description": "ok",
                                "content": { "application/json": { "schema": { "$ref": "#/components/schemas/User" } } }
                            }
                        }
                    }
                },
                "/users": {
                    "get": {
                        "operationId": "listUsers",
                        "responses": {
                            "200": {
                                "description": "ok",
                                "content": { "application/json": { "schema": { "$ref": "#/components/schemas/User" } } }
                            }
                        }
                    }
                }
            },
            "components": {
                "schemas": {
                    "User": {
                        "type": "object",
                        "required": ["id", "email"],
                        "properties": {
                            "id": { "type": "string" },
                            "email": { "type": "string" }
                        }
                    }
                }
            }
        })
    }

    #[test]
    fn identical_specs_have_no_changes() {
        let old = base_spec();
        let new = base_spec();
        let diff = native_diff(&spec(old), &spec(new));
        assert!(diff.changes.is_empty(), "{:?}", diff.changes);
        assert_eq!(diff.operations, Operations::default());
    }

    #[test]
    fn removed_component_property_is_breaking() {
        let old = base_spec();
        let mut new = base_spec();
        new["components"]["schemas"]["User"]["properties"]
            .as_object_mut()
            .expect("properties")
            .remove("email");
        new["components"]["schemas"]["User"]["required"] = json!(["id"]);
        let diff = native_diff(&spec(old), &spec(new));
        let change = diff
            .changes
            .iter()
            .find(|change| change.kind == "schema_property_removed")
            .expect("property removed");
        assert_eq!(change.severity, Severity::Breaking);
        assert_eq!(change.pointer, "/components/schemas/User/properties/email");
    }

    #[test]
    fn property_type_change_is_breaking() {
        let old = base_spec();
        let mut new = base_spec();
        new["components"]["schemas"]["User"]["properties"]["id"] = json!({ "type": "integer" });
        let diff = native_diff(&spec(old), &spec(new));
        let change = diff
            .changes
            .iter()
            .find(|change| change.kind == "schema_type_changed")
            .expect("type changed");
        assert_eq!(change.severity, Severity::Breaking);
        assert_eq!(change.pointer, "/components/schemas/User/properties/id");
    }

    #[test]
    fn new_required_parameter_is_breaking_and_optional_is_not() {
        let old = base_spec();
        let mut new = base_spec();
        new["paths"]["/users/{id}"]["get"]["parameters"]
            .as_array_mut()
            .expect("parameters")
            .push(json!({ "name": "verbose", "in": "query", "required": true, "schema": { "type": "boolean" } }));
        let diff = native_diff(&spec(old.clone()), &spec(new.clone()));
        let change = diff
            .changes
            .iter()
            .find(|change| change.kind == "parameter_added")
            .expect("parameter added");
        assert_eq!(change.severity, Severity::Breaking);
        assert_eq!(change.pointer, "/paths/GET ~1users~1{id}/parameters/1");

        new["paths"]["/users/{id}"]["get"]["parameters"][1]["required"] = json!(false);
        let diff = native_diff(&spec(old), &spec(new));
        let change = diff
            .changes
            .iter()
            .find(|change| change.kind == "parameter_added")
            .expect("parameter added");
        assert_eq!(change.severity, Severity::NonBreaking);
    }

    #[test]
    fn renamed_schema_is_paired_as_review() {
        let old = base_spec();
        let mut new = base_spec();
        let schema = new["components"]["schemas"]["User"].clone();
        new["components"]["schemas"]
            .as_object_mut()
            .expect("schemas")
            .remove("User");
        new["components"]["schemas"]["Account"] = schema;
        replace_schema_ref(&mut new, "User", "Account");
        let diff = native_diff(&spec(old), &spec(new));
        let rename = diff
            .changes
            .iter()
            .find(|change| change.kind == "schema_renamed")
            .expect("schema renamed");
        assert_eq!(rename.severity, Severity::Review);
        assert_eq!(rename.before.as_deref(), Some("User"));
        assert_eq!(rename.after.as_deref(), Some("Account"));
        assert_eq!(rename.pointer, "/components/schemas/Account");
    }

    fn replace_schema_ref(value: &mut Value, old: &str, new: &str) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    if key == "$ref"
                        && child.as_str().is_some_and(|reference| {
                            reference == format!("#/components/schemas/{old}")
                        })
                    {
                        *child = json!(format!("#/components/schemas/{new}"));
                    } else {
                        replace_schema_ref(child, old, new);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    replace_schema_ref(item, old, new);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn response_status_removed_and_added() {
        let old = base_spec();
        let mut new = base_spec();
        let responses = new["paths"]["/users"]["get"]["responses"]
            .as_object_mut()
            .expect("responses");
        responses.remove("200");
        responses.insert("201".to_owned(), json!({ "description": "created" }));
        let diff = native_diff(&spec(old), &spec(new));
        let removed = diff
            .changes
            .iter()
            .find(|change| change.kind == "response_removed")
            .expect("response removed");
        assert_eq!(removed.severity, Severity::Breaking);
        assert_eq!(removed.pointer, "/paths/GET ~1users/responses/200");
        let added = diff
            .changes
            .iter()
            .find(|change| change.kind == "response_added")
            .expect("response added");
        assert_eq!(added.severity, Severity::NonBreaking);
        assert_eq!(added.pointer, "/paths/GET ~1users/responses/201");
    }

    #[test]
    fn operation_move_is_paired_and_breaking() {
        let old = base_spec();
        let mut new = base_spec();
        let operation = new["paths"]
            .as_object_mut()
            .expect("paths")
            .remove("/users")
            .expect("users path");
        new["paths"]["/people"] = operation;
        let diff = native_diff(&spec(old), &spec(new));
        let moved = diff
            .changes
            .iter()
            .find(|change| change.kind == "operation_moved")
            .expect("operation moved");
        assert_eq!(moved.severity, Severity::Breaking);
        assert_eq!(moved.after.as_deref(), Some("GET /people"));
        assert!(
            !diff
                .changes
                .iter()
                .any(|change| change.kind == "operation_removed")
        );
    }

    #[test]
    fn evidence_lookup_strips_keywords_and_never_guesses_parents() {
        let elements = BTreeMap::from([
            (
                "/components/schemas/User/properties/id".to_owned(),
                EvidenceElement {
                    evidence: "cited".to_owned(),
                    citation: Some(EvidenceCitation {
                        file: "src/users.rs".to_owned(),
                        start_line: 6,
                        end_line: 6,
                    }),
                },
            ),
            (
                "/components/schemas/User/properties/choice".to_owned(),
                EvidenceElement {
                    evidence: "static".to_owned(),
                    citation: None,
                },
            ),
        ]);
        let (pointer, element) =
            lookup_evidence(&elements, "/components/schemas/User/properties/id/type")
                .expect("keyword stripped");
        assert_eq!(pointer, "/components/schemas/User/properties/id");
        assert_eq!(element.evidence, "cited");
        let (pointer, element) = lookup_evidence(
            &elements,
            "/components/schemas/User/properties/choice/oneOf/0/type",
        )
        .expect("schema array index and keywords stripped");
        assert_eq!(pointer, "/components/schemas/User/properties/choice");
        assert_eq!(element.evidence, "static");
        assert!(
            lookup_evidence(&elements, "/components/schemas/User/properties/missing").is_none()
        );
        // A parent pointer is not evidence for its missing child.
        assert!(lookup_evidence(&elements, "/components/schemas/User").is_none());
        // A property literally named `type` is not stripped away.
        assert_eq!(
            strip_schema_keywords("/components/schemas/User/properties/type"),
            "/components/schemas/User/properties/type"
        );
    }

    #[test]
    fn new_schema_keywords_strip_to_property_evidence() {
        for pointer in [
            "/components/schemas/User/properties/choice/oneOf",
            "/components/schemas/User/properties/choice/anyOf",
            "/components/schemas/User/properties/choice/allOf",
            "/components/schemas/User/properties/choice/not",
            "/components/schemas/User/properties/choice/const",
            "/components/schemas/User/properties/choice/discriminator",
            "/components/schemas/User/properties/choice/xml",
            "/components/schemas/User/properties/choice/x-fingerprint-unsupported",
            "/components/schemas/User/properties/choice/x-fingerprint-truncated-sha256",
        ] {
            assert_eq!(
                strip_schema_keywords(pointer),
                "/components/schemas/User/properties/choice",
                "{pointer}"
            );
        }
        for keyword in ["oneOf", "anyOf", "allOf", "prefixItems"] {
            let pointer = format!("/components/schemas/User/properties/choice/{keyword}/0/type");
            assert_eq!(
                strip_schema_keywords(&pointer),
                "/components/schemas/User/properties/choice",
                "{pointer}"
            );
        }
        assert_eq!(
            strip_schema_keywords("/components/schemas/User/properties/0/type"),
            "/components/schemas/User/properties/0",
            "a numeric property name is not a schema array index"
        );
        assert_eq!(
            strip_schema_keywords("/components/schemas/User/patternProperties/^x/type"),
            "/components/schemas/User/patternProperties/^x"
        );
        // A pattern literally named like a keyword is not stripped.
        assert_eq!(
            strip_schema_keywords("/components/schemas/User/patternProperties/type"),
            "/components/schemas/User/patternProperties/type"
        );
    }

    #[test]
    fn header_case_folding_is_scoped_to_the_header_name() {
        let elements = BTreeMap::from([(
            "/paths/GET ~1users/responses/200/headers/x-request-id".to_owned(),
            element("cited", "src/users.rs", 30),
        )]);
        let (matched, _) = lookup_evidence(
            &elements,
            "/paths/GET ~1users/responses/200/headers/X-Request-Id",
        )
        .expect("header name case folds");
        assert_eq!(
            matched,
            "/paths/GET ~1users/responses/200/headers/x-request-id"
        );
        assert!(
            lookup_evidence(
                &elements,
                "/paths/GET ~1Users/responses/200/headers/X-Request-Id"
            )
            .is_none(),
            "path case must not fold with the header-name token"
        );
    }

    #[test]
    fn header_case_folding_does_not_match_schema_properties() {
        let elements = BTreeMap::from([(
            "/components/schemas/X/properties/headers/type".to_owned(),
            element("cited", "src/models.rs", 12),
        )]);
        assert!(
            lookup_evidence(&elements, "/components/schemas/X/properties/headers/Type",).is_none(),
            "a schema property named headers is not a response header"
        );

        let elements = BTreeMap::from([(
            "/x-static-fallback/responses/200/headers/x-request-id".to_owned(),
            element("cited", "src/fallback.rs", 8),
        )]);
        assert!(
            lookup_evidence(
                &elements,
                "/x-static-fallback/responses/200/headers/X-Request-Id",
            )
            .is_some(),
            "static-fallback response headers retain case folding"
        );
    }

    #[test]
    fn vimanam_changes_map_to_nasca_pointers() {
        let document: VimanamDiffDocument = serde_json::from_value(json!({
            "generator": { "name": "vimanam", "version": "2.7.1" },
            "summary": {
                "operations_added": 0, "operations_removed": 0, "operations_changed": 1,
                "breaking": 2, "non_breaking": 1, "review": 0
            },
            "changes": [
                {
                    "id": "vc2_a",
                    "kind": "field_type_changed",
                    "severity": "breaking",
                    "native_kind": "component_schema_changed",
                    "native": { "method": null, "path": null, "parameter_in": null, "status": null,
                                "pointer": "/types/User/properties/id/type" },
                    "details": { "component": "User",
                                 "schema_change": { "pointer": "/properties/id/type",
                                                    "before": { "present": true, "value": "string" },
                                                    "after": { "present": true, "value": "integer" } } }
                },
                {
                    "id": "vc2_b",
                    "kind": "argument_added",
                    "severity": "breaking",
                    "native": { "method": "GET", "path": "/users", "parameter_in": "query", "status": null, "pointer": "" },
                    "details": { "name": "verbose", "location": "query", "required": true }
                }
            ]
        }))
        .expect("vimanam document");
        let view = spec(base_spec());
        let changes = map_vimanam_changes(&document, &view, &view);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].pointer, "/components/schemas/User/properties/id");
        assert_eq!(changes[0].before.as_deref(), Some("\"string\""));
        assert_eq!(changes[0].after.as_deref(), Some("\"integer\""));
        assert_eq!(changes[1].pointer, "/paths/GET ~1users/parameters");
        assert_eq!(changes[1].severity, Severity::Breaking);
    }

    #[test]
    fn markdown_renders_summary_and_change_groups() {
        let report = ChangeReport {
            from: RevisionInfo {
                reference: "main".to_owned(),
                commit: "aaaaaaaaaaaaaaaa".to_owned(),
            },
            to: RevisionInfo {
                reference: "HEAD".to_owned(),
                commit: "bbbbbbbbbbbbbbbb".to_owned(),
            },
            spec_path: Some("openapi.yaml".to_owned()),
            mode: ReportMode::Git,
            profile: ChangeProfile::Standard,
            engine: ENGINE_NASCA.to_owned(),
            vimanam_version: None,
            summary: ChangeSummary {
                breaking: 1,
                ..ChangeSummary::default()
            },
            sides: Sides::default(),
            changes: vec![
                Change::new(
                    "schema_property_removed",
                    Severity::Breaking,
                    "/components/schemas/User/properties/email",
                )
                .with_before("email: type=string"),
            ],
            port_gate: None,
            warnings: vec!["no evidence".to_owned()],
        };
        let markdown = report.render_markdown();
        assert!(markdown.contains("## Breaking (1)"), "{markdown}");
        assert!(markdown.contains("BREAKING"), "{markdown}");
        assert!(markdown.contains("schema_property_removed"), "{markdown}");
        assert!(
            markdown.contains("previous evidence: none stored"),
            "{markdown}"
        );
        assert!(markdown.contains("> warning: no evidence"), "{markdown}");
    }

    #[test]
    fn empty_report_markdown_is_explicit() {
        let report = ChangeReport {
            from: RevisionInfo {
                reference: "a".to_owned(),
                commit: "aaaaaaaa".to_owned(),
            },
            to: RevisionInfo {
                reference: "b".to_owned(),
                commit: "bbbbbbbb".to_owned(),
            },
            spec_path: None,
            mode: ReportMode::Git,
            profile: ChangeProfile::Standard,
            engine: ENGINE_NASCA.to_owned(),
            vimanam_version: None,
            summary: ChangeSummary::default(),
            sides: Sides::default(),
            changes: Vec::new(),
            port_gate: None,
            warnings: Vec::new(),
        };
        assert!(report.render_markdown().contains("No contract changes"));
    }

    #[test]
    fn normalized_paths_ignore_version_segments() {
        assert_eq!(
            normalized_path("/v1/users/{id}"),
            normalized_path("/v2/users/{id}")
        );
        assert_ne!(normalized_path("/v1/users"), normalized_path("/v1/people"));
    }

    fn element(grade: &str, file: &str, line: u32) -> EvidenceElement {
        EvidenceElement {
            evidence: grade.to_owned(),
            citation: Some(EvidenceCitation {
                file: file.to_owned(),
                start_line: line,
                end_line: line,
            }),
        }
    }

    #[test]
    fn parameter_index_shift_does_not_misattribute_evidence() {
        let old = base_spec();
        let mut new = base_spec();
        new["paths"]["/users/{id}"]["get"]["parameters"] = json!([
            { "name": "verbose", "in": "query", "required": true, "schema": { "type": "boolean" } },
            { "name": "id", "in": "path", "required": true, "schema": { "type": "integer" } }
        ]);
        let old_view = spec(old);
        let new_view = spec(new);
        let old_evidence = BTreeMap::from([(
            "/paths/GET ~1users~1{id}/parameters/0".to_owned(),
            element("cited", "src/server.rs", 12),
        )]);
        let new_evidence = BTreeMap::from([
            (
                "/paths/GET ~1users~1{id}/parameters/0".to_owned(),
                element("cited", "src/server.rs", 14),
            ),
            (
                "/paths/GET ~1users~1{id}/parameters/1".to_owned(),
                element("cited", "src/server.rs", 15),
            ),
        ]);
        let mut diff = native_diff(&old_view, &new_view);
        for change in &mut diff.changes {
            attach_evidence(change, &old_evidence, &new_evidence, &old_view, &new_view);
        }
        let added = diff
            .changes
            .iter()
            .find(|change| change.kind == "parameter_added")
            .expect("parameter added");
        assert_eq!(added.pointer, "/paths/GET ~1users~1{id}/parameters/0");
        assert!(added.evidence_before.is_none(), "{added:?}");
        assert_eq!(
            added
                .evidence_after
                .as_ref()
                .and_then(|evidence| evidence.citation.as_ref())
                .map(|citation| citation.start_line),
            Some(14)
        );
        let changed = diff
            .changes
            .iter()
            .find(|change| change.kind == "parameter_type_changed")
            .expect("id type changed");
        assert_eq!(changed.pointer, "/paths/GET ~1users~1{id}/parameters/1");
        assert_eq!(
            changed
                .evidence_before
                .as_ref()
                .and_then(|evidence| evidence.citation.as_ref())
                .map(|citation| citation.start_line),
            Some(12)
        );
        assert_eq!(
            changed
                .evidence_after
                .as_ref()
                .and_then(|evidence| evidence.citation.as_ref())
                .map(|citation| citation.start_line),
            Some(15)
        );
    }

    #[test]
    fn vimanam_parameter_index_shift_uses_per_side_pointers() {
        let old = base_spec();
        let mut new = base_spec();
        new["paths"]["/users/{id}"]["get"]["parameters"] = json!([
            { "name": "verbose", "in": "query", "required": true, "schema": { "type": "boolean" } },
            { "name": "id", "in": "path", "required": true, "schema": { "type": "integer" } }
        ]);
        let old_view = spec(old);
        let new_view = spec(new);
        let document: VimanamDiffDocument = serde_json::from_value(json!({
            "schema_version": 2,
            "changes": [
                {
                    "id": "vc2_added",
                    "kind": "argument_added",
                    "severity": "breaking",
                    "native": { "method": "GET", "path": "/users/{id}", "parameter_in": "query", "status": null, "pointer": "" },
                    "details": { "name": "verbose", "location": "query", "required": true }
                },
                {
                    "id": "vc2_changed",
                    "kind": "argument_changed",
                    "severity": "breaking",
                    "native": { "method": "GET", "path": "/users/{id}", "parameter_in": "path", "status": null, "pointer": "" },
                    "details": { "name": "id", "location": "path", "required": true }
                }
            ]
        }))
        .expect("document");
        let mut changes = map_vimanam_changes(&document, &old_view, &new_view);
        let old_evidence = BTreeMap::from([(
            "/paths/GET ~1users~1{id}/parameters/0".to_owned(),
            element("cited", "src/server.rs", 12),
        )]);
        let new_evidence = BTreeMap::from([
            (
                "/paths/GET ~1users~1{id}/parameters/0".to_owned(),
                element("cited", "src/server.rs", 14),
            ),
            (
                "/paths/GET ~1users~1{id}/parameters/1".to_owned(),
                element("cited", "src/server.rs", 15),
            ),
        ]);
        for change in &mut changes {
            attach_evidence(change, &old_evidence, &new_evidence, &old_view, &new_view);
        }
        let added = changes
            .iter()
            .find(|change| change.kind == "argument_added")
            .expect("argument added");
        assert_eq!(added.pointer, "/paths/GET ~1users~1{id}/parameters/0");
        assert!(added.evidence_before.is_none(), "{added:?}");
        assert_eq!(
            added
                .evidence_after
                .as_ref()
                .and_then(|evidence| evidence.citation.as_ref())
                .map(|citation| citation.start_line),
            Some(14)
        );
        let changed = changes
            .iter()
            .find(|change| change.kind == "argument_changed")
            .expect("argument changed");
        assert_eq!(changed.pointer, "/paths/GET ~1users~1{id}/parameters/1");
        assert_eq!(
            changed
                .evidence_before
                .as_ref()
                .and_then(|evidence| evidence.citation.as_ref())
                .map(|citation| citation.start_line),
            Some(12)
        );
        assert_eq!(
            changed
                .evidence_after
                .as_ref()
                .and_then(|evidence| evidence.citation.as_ref())
                .map(|citation| citation.start_line),
            Some(15)
        );
    }

    #[test]
    fn affected_operations_follow_component_refs_transitively() {
        let mut old = base_spec();
        old["components"]["schemas"]["Address"] = json!({
            "type": "object",
            "properties": { "street": { "type": "string" } }
        });
        old["components"]["schemas"]["User"]["properties"]["address"] =
            json!({ "$ref": "#/components/schemas/Address" });
        let mut new = old.clone();
        new["components"]["schemas"]
            .as_object_mut()
            .expect("schemas")
            .remove("Address");

        let old_view = spec(old);
        let new_view = spec(new);
        assert!(
            old_view
                .schema_uses
                .get("Address")
                .is_some_and(|uses| uses.len() == 2),
            "{:?}",
            old_view.schema_uses
        );
        let diff = native_diff(&old_view, &new_view);
        let removed = diff
            .changes
            .iter()
            .find(|change| {
                change.kind == "schema_removed" && change.pointer == "/components/schemas/Address"
            })
            .expect("Address removed");
        assert_eq!(removed.severity, Severity::Breaking, "{removed:?}");
        assert_eq!(
            removed.affected_operations,
            vec!["GET /users".to_owned(), "GET /users/{id}".to_owned()]
        );
    }

    #[test]
    fn operation_move_requires_the_same_method() {
        let old = json!({
            "paths": {
                "/v1/users": { "get": { "operationId": "same", "responses": {} } }
            }
        });
        let new = json!({
            "paths": {
                "/v2/users": { "post": { "operationId": "same", "responses": {} } }
            }
        });
        let diff = native_diff(&spec(old), &spec(new));
        assert!(
            !diff
                .changes
                .iter()
                .any(|change| change.kind == "operation_moved"),
            "{:?}",
            diff.changes
        );
        assert!(
            diff.changes
                .iter()
                .any(|change| change.kind == "operation_removed")
        );
        assert!(
            diff.changes
                .iter()
                .any(|change| change.kind == "operation_added")
        );
    }

    #[test]
    fn moved_operation_still_reports_internal_changes() {
        let old = json!({
            "paths": {
                "/v1/users": {
                    "get": {
                        "operationId": "same",
                        "parameters": [
                            { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
                        ],
                        "responses": {}
                    }
                }
            }
        });
        let new = json!({
            "paths": {
                "/v2/users": {
                    "get": {
                        "operationId": "same",
                        "parameters": [
                            { "name": "id", "in": "path", "required": true, "schema": { "type": "integer" } }
                        ],
                        "responses": {}
                    }
                }
            }
        });
        let diff = native_diff(&spec(old), &spec(new));
        let moved = diff
            .changes
            .iter()
            .find(|change| change.kind == "operation_moved")
            .expect("moved");
        assert_eq!(moved.severity, Severity::Breaking);
        let changed = diff
            .changes
            .iter()
            .find(|change| change.kind == "parameter_type_changed")
            .expect("internal change");
        assert_eq!(changed.pointer, "/paths/GET ~1v2~1users/parameters/0");
        assert_eq!(
            changed.pointer_before.as_deref(),
            Some("/paths/GET ~1v1~1users/parameters/0")
        );
        assert_eq!(diff.operations.changed, 1);
    }

    #[test]
    fn vimanam_contract_version_is_validated() {
        let v1 = br#"{"schema_version":1,"changes":[]}"#;
        let err = parse_vimanam_diff(v1).expect_err("v1 rejected");
        assert!(err.contains("expected 2"), "{err}");
        let missing = br#"{"changes":[]}"#;
        assert!(parse_vimanam_diff(missing).is_err());
        let v2 = br#"{"schema_version":2,"changes":[]}"#;
        assert!(parse_vimanam_diff(v2).is_ok());
    }

    #[test]
    fn rename_equivalence_ignores_unordered_required_and_enum() {
        let old = json!({
            "type": "object",
            "required": ["a", "b"],
            "properties": {
                "a": { "type": "string", "enum": ["x", "y"] },
                "b": { "type": "integer" }
            }
        });
        let new = json!({
            "type": "object",
            "required": ["b", "a"],
            "properties": {
                "a": { "type": "string", "enum": ["y", "x"] },
                "b": { "type": "integer" }
            }
        });
        assert!(schemas_equivalent(&Value::Null, &Value::Null, &old, &new));
    }

    #[test]
    fn deep_nesting_stops_at_the_cap_with_a_review_change() {
        let mut schema = json!({ "type": "string" });
        for index in (0..40).rev() {
            schema = json!({
                "type": "object",
                "properties": { format!("p{index}"): schema }
            });
        }
        let document = json!({
            "paths": {},
            "components": { "schemas": { "Deep": schema } }
        });
        let view = spec(document);
        let diff = native_diff(&view, &view);
        assert!(
            diff.changes
                .iter()
                .any(|change| change.kind == "schema_nesting_limit"
                    && change.severity == Severity::Review),
            "{:?}",
            diff.changes
                .iter()
                .map(|change| &change.kind)
                .collect::<Vec<_>>()
        );
    }
}
