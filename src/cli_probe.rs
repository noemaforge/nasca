//! Differential CLI prober (issue #219).
//!
//! Executes a declarative TOML probe plan against an original CLI binary and
//! a ported CLI binary inside isolated working directories, compares exit
//! codes, stdout/stderr (exact, canonical JSON, or ignored), and output file
//! trees with SHA-256 digests, and monotonically reconciles command evidence
//! following Nasca's Lean `Evidence` / `Probe` laws.

mod compare;
mod plan;
mod reconcile;
mod runner;

use std::fmt;
use std::path::PathBuf;

pub use self::compare::{
    CliCompareReport, FileDiff, FileDiffKind, OutputDiff, StepDiff, compare_cli_binaries,
    compare_step_runs,
};
pub use self::plan::{
    CliProbePlan, CliProbeStep, DEFAULT_TIMEOUT_MS, OutputCompareMode, load_cli_probe_plan,
    parse_cli_probe_plan,
};
pub use self::reconcile::{
    CliEvidenceReconcileReport, CliEvidenceUpdate, CliMismatchKind, CliProbeMismatch,
    evidence_label, parse_evidence_label, reconcile_cli_evidence,
};
pub use self::runner::{StepExecution, run_cli_probe_step};

/// Error produced while loading, validating, or running a differential CLI
/// probe plan.
#[derive(Debug)]
pub enum CliProbeError {
    /// Failed to read or write a plan, fixture, working directory, or output
    /// file.
    Io {
        /// Path associated with the failing I/O operation.
        path: PathBuf,
        /// Underlying OS error.
        source: std::io::Error,
    },
    /// Failed to parse a TOML probe plan.
    ParsePlan {
        /// Path of the plan file, when loaded from disk.
        path: Option<PathBuf>,
        /// TOML deserialization error message.
        message: String,
    },
    /// A probe plan failed structural validation (for example empty or
    /// duplicate step IDs, zero timeout, or invalid `output_files` entries).
    InvalidPlan(String),
    /// A fixture or output path violated directory confinement or symlink
    /// safety checks.
    UnsafePath {
        /// Offending path.
        path: PathBuf,
        /// Explanation of why the path was rejected.
        reason: String,
    },
    /// Failed to spawn or wait on a target CLI binary.
    Spawn {
        /// Binary path.
        binary: PathBuf,
        /// Probe step identifier.
        step_id: String,
        /// Underlying OS error.
        source: std::io::Error,
    },
}

impl CliProbeError {
    /// Stable machine-readable error code for CLI reporting.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "io_error",
            Self::ParsePlan { .. } => "parse_plan_error",
            Self::InvalidPlan(_) => "invalid_plan",
            Self::UnsafePath { .. } => "unsafe_path",
            Self::Spawn { .. } => "spawn_error",
        }
    }
}

impl fmt::Display for CliProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "I/O error at {}: {source}", path.display())
            }
            Self::ParsePlan {
                path: Some(path),
                message,
            } => write!(
                f,
                "failed to parse CLI probe plan {}: {message}",
                path.display()
            ),
            Self::ParsePlan {
                path: None,
                message,
            } => write!(f, "failed to parse CLI probe plan: {message}"),
            Self::InvalidPlan(message) => write!(f, "invalid CLI probe plan: {message}"),
            Self::UnsafePath { path, reason } => {
                write!(f, "unsafe path {}: {reason}", path.display())
            }
            Self::Spawn {
                binary,
                step_id,
                source,
            } => write!(
                f,
                "failed to run binary {} for step {step_id:?}: {source}",
                binary.display()
            ),
        }
    }
}

impl std::error::Error for CliProbeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } | Self::Spawn { source, .. } => Some(source),
            Self::ParsePlan { .. } | Self::InvalidPlan(_) | Self::UnsafePath { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests;
