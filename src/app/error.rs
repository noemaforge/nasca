use super::assemble::StaleCitation;
use super::payload_types::PayloadError;
use std::fmt;
use std::path::PathBuf;

use crate::adapters::AdapterError;
use crate::adapters::fallback::RegisterRouteError;
use crate::core::fragment::{FragmentError, SourceKind};
use crate::io::citation_reader::CitationError;
use crate::io::openapi_emit::EmitError;
use crate::io::probe_runner::{ProbeError, ProbeRunError};
use crate::io::store::StoreError;
use crate::io::vimanam::VimanamError;

/// Structured error returned by the shared [`App`] service layer.
#[derive(Debug)]
pub enum AppError {
    /// The rules of the security review, which captured examples go through,
    /// could not be read.
    SecurityRules(Box<crate::security_review::SecurityReviewError>),
    /// State store error.
    Store(StoreError),
    /// Filesystem error (for example canonicalizing the repository root).
    Io(std::io::Error),
    /// JSON serialization error while recording metadata or payloads.
    Json(serde_json::Error),
    /// Task/claim payload validation error.
    Payload(PayloadError),
    /// Framework adapter discovery error.
    Adapter(AdapterError),
    /// An `--include` glob pattern is invalid.
    InvalidGlobPattern {
        /// Rejected pattern text.
        pattern: String,
        /// Human-readable reason.
        reason: String,
    },
    /// The app was constructed with [`App::new`] without opening a workspace.
    WorkspaceNotOpen {
        /// Repository root recorded on the app, if any.
        repo_root: Option<PathBuf>,
    },
    /// OpenAPI emission failed (for example a dangling `$ref` or a duplicate
    /// schema/operation).
    Emit(EmitError),
    /// The citation reader could not be constructed for the repository root.
    Citation(CitationError),
    /// A submitted fragment's canonical task id has no task row.
    TaskNotFound {
        /// Task id the fragment answers.
        task_id: String,
    },
    /// A submitted fragment's task is not currently claimed under the
    /// supplied `claim_id`.
    TaskNotClaimed {
        /// Task id the fragment answers.
        task_id: String,
        /// Claim id supplied with the submission.
        claim_id: String,
        /// Current task status (`pending`, `claimed`, `done`, `excluded`).
        status: String,
    },
    /// A renewal found no tasks still claimed under the supplied claim id
    /// (unknown, completed, released, or already reclaimed/expired).
    ClaimNotActive {
        /// Claim id supplied to renew.
        claim_id: String,
    },
    /// A submitted schema fragment's `source_kind` disagrees with the stored
    /// `SchemaTaskPayload.source_kind` of its claimed task.
    SourceKindMismatch {
        /// Canonical schema task id.
        task_id: String,
        /// Source kind recorded in the claimed task payload.
        expected: SourceKind,
        /// Source kind claimed by the submitted fragment.
        submitted: SourceKind,
    },
    /// A draft of an enum does not list the members that the adapter read.
    EnumMismatch {
        /// Canonical schema task id.
        task_id: String,
        /// What differs.
        reason: String,
    },
    /// A stored verified fragment or its `evidence_json` could not be parsed.
    InvalidStoredFragment {
        /// Task id of the offending stored row.
        task_id: String,
        /// Human-readable reason.
        reason: String,
    },
    /// A submitted fragment answers a canonical task that `nasca refresh`
    /// retired (`excluded` with a recorded reason such as `removed_since`);
    /// the route/schema no longer exists in source, so the submission is
    /// refused instead of resurrecting it.
    TaskRetired {
        /// Canonical task id.
        task_id: String,
        /// Recorded exclusion reason.
        reason: String,
    },
    /// Fallback route registration was rejected (invalid method/path,
    /// deterministic-route override, duplicate agent route, or failed
    /// citation gate).
    RegisterRoute(RegisterRouteError),
    /// A probe plan could not be loaded or validated (missing file, bad TOML,
    /// invalid steps, or a remote host refused by the safety policy).
    Probe(ProbeError),
    /// Probe execution failed before any HTTP request (for example a missing
    /// `[auth]` environment variable).
    ProbeRun(ProbeRunError),
    /// The external `vimanam surface` hygiene check failed to run or returned
    /// invalid Contract v2 JSON. Missing/old `vimanam` binaries degrade
    /// cleanly instead of returning this error.
    Check(VimanamError),
    /// `nasca assemble --strict` found stale citations; nothing was written.
    StaleCitations {
        /// Number of stale elements detected.
        count: usize,
        /// Deterministic stale-citation details (bounded snippets).
        stale: Vec<StaleCitation>,
    },
    /// Stored fragment rows or workspace metadata changed between the
    /// re-verification snapshot and the short transactional apply, even after
    /// the bounded retry budget was exhausted. Nothing was overwritten; retry
    /// assembly.
    ConcurrentModification {
        /// Number of optimistic apply attempts made before giving up.
        attempts: usize,
        /// Human-readable detail (may include output-restore context).
        detail: String,
    },
    /// An existing `openapi.yaml` or `evidence.json` in the target output
    /// directory was not written by Nasca (no recorded hash match), and
    /// `force` was not set.
    ForeignOutput {
        /// Path of the existing foreign output file.
        path: PathBuf,
    },
    /// A configured `servers[].url` value is not an absolute HTTP(S) URL or
    /// contains whitespace/control characters.
    InvalidServerUrl {
        /// Rejected URL text.
        url: String,
        /// Human-readable reason.
        reason: String,
    },
    /// An `assemble` metadata override (`title` or `api_version`) was empty
    /// or whitespace-only.
    BlankAssembleMetadata {
        /// Metadata field name (`title` or `api_version`).
        field: &'static str,
    },
    /// `probe --plan-from-spec` refused to overwrite an existing probe plan
    /// file without `force`.
    OutputExists {
        /// Path of the existing output file.
        path: PathBuf,
    },
    /// `nasca refresh` had no git base: neither `--since` nor a workspace pin
    /// (`meta.git_commit`) was available.
    RefreshBaseMissing {
        /// Repository root.
        repo_root: PathBuf,
    },
    /// A git reference supplied to (or pinned for) `nasca refresh` does not
    /// resolve to a commit in the repository.
    InvalidGitRef {
        /// Reference text as supplied.
        reference: String,
        /// Human-readable detail from git (or the resolution failure).
        detail: String,
    },
    /// The workspace root lies inside a git work tree that does not track it
    /// (ignored, unindexed for this read, an uninitialized submodule) or
    /// whose index could not be read (issue #153), so git is not read for
    /// this root.
    RepoRootUntracked(crate::io::git_repo::RootRefused),
    /// A git command failed for a reason other than an unresolvable
    /// reference.
    Git {
        /// The git operation (`diff`, `ls-files`, ...).
        operation: String,
        /// Git's message.
        message: String,
    },
}

impl AppError {
    /// Append `context` after this error while preserving the machine-readable
    /// error kind for the common assembly failure shapes (store, I/O,
    /// concurrent modification). Used when compensating output restore itself
    /// fails, so the restore failure is surfaced instead of swallowed.
    pub(super) fn with_appended_context(self, context: &str) -> Self {
        match self {
            Self::Store(err) => Self::Store(StoreError::InvalidValue(format!("{err}; {context}"))),
            Self::Io(err) => Self::Io(std::io::Error::new(err.kind(), format!("{err}; {context}"))),
            Self::ConcurrentModification { attempts, detail } => Self::ConcurrentModification {
                attempts,
                detail: format!("{detail}; {context}"),
            },
            other => Self::Io(std::io::Error::other(format!("{other}; {context}"))),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(err) => write!(f, "store error: {err}"),
            Self::Io(err) => write!(f, "io error: {err}"),
            Self::Json(err) => write!(f, "JSON error: {err}"),
            Self::Payload(err) => write!(f, "payload error: {err}"),
            Self::Adapter(err) => write!(f, "adapter error: {err}"),
            Self::InvalidGlobPattern { pattern, reason } => {
                write!(f, "invalid glob pattern {pattern:?}: {reason}")
            }
            Self::WorkspaceNotOpen { repo_root } => match repo_root {
                Some(root) => write!(
                    f,
                    "workspace for {} is not open; use App::open or App::init",
                    root.display()
                ),
                None => f.write_str("workspace is not open; use App::open or App::init"),
            },
            Self::Emit(err) => write!(f, "emit error: {err}"),
            Self::SecurityRules(err) => {
                write!(f, "captured examples need the security review: {err}")
            }
            Self::Citation(err) => write!(f, "citation reader error: {err}"),
            Self::TaskNotFound { task_id } => {
                write!(f, "no task row for fragment task_id {task_id:?}")
            }
            Self::TaskNotClaimed {
                task_id,
                claim_id,
                status,
            } => write!(
                f,
                "task {task_id:?} (status {status}) is not claimed by {claim_id:?}"
            ),
            Self::ClaimNotActive { claim_id } => write!(
                f,
                "claim {claim_id:?} has no claimed tasks (invalid or expired)"
            ),
            Self::SourceKindMismatch {
                task_id,
                expected,
                submitted,
            } => write!(
                f,
                "schema task {task_id:?} payload source_kind is {:?} but fragment submits source_kind {:?}",
                expected.as_str(),
                submitted.as_str()
            ),
            Self::EnumMismatch { task_id, reason } => {
                write!(f, "schema task {task_id:?} is an enum: {reason}")
            }
            Self::InvalidStoredFragment { task_id, reason } => {
                write!(f, "invalid stored fragment for task {task_id:?}: {reason}")
            }
            Self::TaskRetired { task_id, reason } => write!(
                f,
                "task {task_id:?} was retired by refresh (reason {reason:?}); \
                 re-discover the source before submitting"
            ),
            Self::RegisterRoute(err) => write!(f, "register route error: {err}"),
            Self::Probe(err) => write!(f, "probe error: {err}"),
            Self::ProbeRun(err) => write!(f, "probe run error: {err}"),
            Self::Check(err) => write!(f, "check error: {err}"),
            Self::StaleCitations { count, stale } => {
                write!(f, "{count} stale citation(s)")?;
                if let Some(first) = stale.first() {
                    write!(
                        f,
                        ": {} {} at {} ({})",
                        first.task_id, first.element_kind, first.pointer, first.drop_reason
                    )?;
                }
                Ok(())
            }
            Self::ConcurrentModification { detail, .. } => f.write_str(detail),
            Self::ForeignOutput { path } => write!(
                f,
                "refusing to overwrite existing output {} that Nasca did not write; \
                 pass --force (CLI) or set force: true (MCP) to overwrite it",
                path.display()
            ),
            Self::InvalidServerUrl { url, reason } => {
                write!(f, "invalid server URL {url:?}: {reason}")
            }
            Self::BlankAssembleMetadata { field } => {
                write!(
                    f,
                    "assemble {field} must not be blank (empty or whitespace-only)"
                )
            }
            Self::OutputExists { path } => write!(
                f,
                "refusing to overwrite existing probe plan {}; pass --force (CLI) \
                 or set force: true (MCP) to overwrite it",
                path.display()
            ),
            Self::RefreshBaseMissing { repo_root } => write!(
                f,
                "refresh needs a git base: pass --since <REF> or pin the workspace with \
                 `nasca init` first (workspace: {})",
                repo_root.display()
            ),
            Self::InvalidGitRef { reference, detail } => {
                write!(f, "invalid git reference {reference:?}: {detail}")
            }
            Self::RepoRootUntracked(err) => write!(f, "{err}"),
            Self::Git { operation, message } => write!(f, "git {operation} failed: {message}"),
        }
    }
}

impl std::error::Error for AppError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Store(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::Json(err) => Some(err),
            Self::Payload(err) => Some(err),
            Self::Adapter(err) => Some(err),
            Self::Emit(err) => Some(err),
            Self::SecurityRules(err) => Some(err),
            Self::Citation(err) => Some(err),
            Self::InvalidGlobPattern { .. }
            | Self::WorkspaceNotOpen { .. }
            | Self::TaskNotFound { .. }
            | Self::TaskNotClaimed { .. }
            | Self::ClaimNotActive { .. }
            | Self::SourceKindMismatch { .. }
            | Self::EnumMismatch { .. }
            | Self::InvalidStoredFragment { .. }
            | Self::TaskRetired { .. }
            | Self::StaleCitations { .. }
            | Self::ConcurrentModification { .. }
            | Self::ForeignOutput { .. }
            | Self::InvalidServerUrl { .. }
            | Self::BlankAssembleMetadata { .. }
            | Self::OutputExists { .. }
            | Self::RefreshBaseMissing { .. }
            | Self::InvalidGitRef { .. }
            | Self::Git { .. } => None,
            Self::RepoRootUntracked(err) => Some(err),
            Self::RegisterRoute(err) => Some(err),
            Self::Probe(err) => Some(err),
            Self::ProbeRun(err) => Some(err),
            Self::Check(err) => Some(err),
        }
    }
}

impl From<StoreError> for AppError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::ClaimNotActive { claim_id } => Self::ClaimNotActive { claim_id },
            other => Self::Store(other),
        }
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

impl From<PayloadError> for AppError {
    fn from(err: PayloadError) -> Self {
        Self::Payload(err)
    }
}

impl From<AdapterError> for AppError {
    fn from(err: AdapterError) -> Self {
        Self::Adapter(err)
    }
}

impl From<FragmentError> for AppError {
    fn from(err: FragmentError) -> Self {
        Self::Payload(PayloadError::Fragment(err))
    }
}

impl From<EmitError> for AppError {
    fn from(err: EmitError) -> Self {
        Self::Emit(err)
    }
}

impl From<CitationError> for AppError {
    fn from(err: CitationError) -> Self {
        Self::Citation(err)
    }
}

impl From<RegisterRouteError> for AppError {
    fn from(err: RegisterRouteError) -> Self {
        Self::RegisterRoute(err)
    }
}

impl From<VimanamError> for AppError {
    fn from(err: VimanamError) -> Self {
        Self::Check(err)
    }
}
