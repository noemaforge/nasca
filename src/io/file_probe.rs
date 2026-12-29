//! Golden fixture verifier and differential directory/plan comparator for
//! file-format contracts (issue #223).

mod compare;
mod verify;

use std::fmt;
use std::path::{Component, Path, PathBuf};

pub use self::compare::{
    FileCompareArtifactReport, FileComparePlan, FileCompareReport, FileProbeStep,
    FileProbeStepReport, compare_file_dirs, execute_file_probe_plan, load_file_probe_plan,
};
pub use self::verify::{
    CitationVerifyResult, FileVerifyArtifactReport, FileVerifyReport, load_file_contract,
    verify_files_dir,
};

/// Errors produced by file-format verification and differential probing.
#[derive(Debug)]
pub enum FileProbeError {
    /// Contract file missing, unreadable, or invalid.
    InvalidContract(String),
    /// Plan TOML missing, unreadable, or invalid.
    InvalidPlan(String),
    /// Unsafe path (absolute, `..`, or symlink escaping root).
    UnsafePath { path: String, reason: String },
    /// Filesystem or process I/O error.
    Io(String),
    /// Child process exited with an execution failure or non-zero status.
    CommandFailed(String),
}

impl FileProbeError {
    /// Stable error code for JSON error envelopes.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidContract(_) => "invalid_contract",
            Self::InvalidPlan(_) => "invalid_plan",
            Self::UnsafePath { .. } => "unsafe_path",
            Self::Io(_) => "io_error",
            Self::CommandFailed(_) => "command_failed",
        }
    }

    /// Suggested process exit code (`2` usage/bad input, `1` runtime).
    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::InvalidContract(_) | Self::InvalidPlan(_) | Self::UnsafePath { .. } => 2,
            Self::Io(_) | Self::CommandFailed(_) => 1,
        }
    }
}

impl fmt::Display for FileProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidContract(msg) => write!(f, "invalid file contract: {msg}"),
            Self::InvalidPlan(msg) => write!(f, "invalid file probe plan: {msg}"),
            Self::UnsafePath { path, reason } => write!(f, "unsafe path {path:?}: {reason}"),
            Self::Io(msg) => write!(f, "I/O error: {msg}"),
            Self::CommandFailed(msg) => write!(f, "probe command failed: {msg}"),
        }
    }
}

impl std::error::Error for FileProbeError {}

/// Safely resolve a relative path inside `root`, rejecting absolute paths,
/// `..` traversal, and symlinks resolving outside `root`.
///
/// Returns `Ok(None)` when the path does not exist inside `root`.
pub(crate) fn resolve_confined_file(
    root: &Path,
    relative: &str,
) -> Result<Option<PathBuf>, FileProbeError> {
    if relative.trim().is_empty() || relative.contains('\0') {
        return Err(FileProbeError::UnsafePath {
            path: relative.to_owned(),
            reason: "path must be non-empty and free of NUL bytes".to_owned(),
        });
    }
    let rel_path = Path::new(relative);
    if rel_path.is_absolute() {
        return Err(FileProbeError::UnsafePath {
            path: relative.to_owned(),
            reason: "absolute paths are forbidden".to_owned(),
        });
    }
    for comp in rel_path.components() {
        match comp {
            Component::ParentDir => {
                return Err(FileProbeError::UnsafePath {
                    path: relative.to_owned(),
                    reason: "'..' traversal is forbidden".to_owned(),
                });
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(FileProbeError::UnsafePath {
                    path: relative.to_owned(),
                    reason: "absolute paths are forbidden".to_owned(),
                });
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }

    let canon_root = std::fs::canonicalize(root).map_err(|err| {
        FileProbeError::Io(format!("failed to access root {}: {err}", root.display()))
    })?;
    let candidate = canon_root.join(rel_path);
    match std::fs::symlink_metadata(&candidate) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(FileProbeError::Io(format!(
                "failed to stat {}: {err}",
                candidate.display()
            )));
        }
    }
    let canon_target = match std::fs::canonicalize(&candidate) {
        Ok(p) => p,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // Dangling symlink: reject if unsafe.
            return Err(FileProbeError::UnsafePath {
                path: relative.to_owned(),
                reason: "dangling symlink".to_owned(),
            });
        }
        Err(err) => {
            return Err(FileProbeError::Io(format!(
                "failed to resolve {}: {err}",
                candidate.display()
            )));
        }
    };
    if !canon_target.starts_with(&canon_root) {
        return Err(FileProbeError::UnsafePath {
            path: relative.to_owned(),
            reason: format!(
                "resolved path {} escapes root {}",
                canon_target.display(),
                canon_root.display()
            ),
        });
    }
    if !canon_target.is_file() {
        return Err(FileProbeError::UnsafePath {
            path: relative.to_owned(),
            reason: "target is not a regular file".to_owned(),
        });
    }
    Ok(Some(canon_target))
}
