//! Atomic writes of multi-file bundles (`nasca port brief`, `nasca export`).

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Failure to write a bundle.
#[derive(Debug)]
pub enum BundleDirError {
    /// The output directory is not safe to populate.
    Output {
        /// Requested directory.
        path: PathBuf,
        /// Why it was refused.
        message: String,
    },
    /// Filesystem failure.
    Io(std::io::Error),
}

impl fmt::Display for BundleDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Output { path, message } => {
                write!(f, "cannot write to {}: {message}", path.display())
            }
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for BundleDirError {}

impl From<std::io::Error> for BundleDirError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// Write `files` (relative path to contents) to a new or empty directory.
///
/// Files are staged in a sibling temporary directory and renamed into place,
/// so a failed write never leaves a partial bundle behind.
///
/// # Errors
///
/// Refuses a symbolic link, a file, and a directory that is not empty.
pub fn write_new_dir(out: &Path, files: &BTreeMap<String, String>) -> Result<(), BundleDirError> {
    let refuse = |message: &str| BundleDirError::Output {
        path: out.to_path_buf(),
        message: message.to_owned(),
    };
    let out_exists = match fs::symlink_metadata(out) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(refuse("output path must not be a symbolic link"));
            }
            if !metadata.is_dir() {
                return Err(refuse("output exists and is not a directory"));
            }
            if fs::read_dir(out)?.next().is_some() {
                return Err(refuse(
                    "output directory must be empty so files from an earlier run cannot survive",
                ));
            }
            true
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(err.into()),
    };
    let parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Some(file_name) = out.file_name() else {
        return Err(refuse("output path must name a directory"));
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let stage = parent.join(format!(
        ".{}.tmp-{}-{nanos}",
        file_name.to_string_lossy(),
        std::process::id()
    ));
    fs::create_dir_all(&stage)?;
    let result = (|| {
        for (relative, contents) in files {
            let path = stage.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&path, contents)?;
        }
        if out_exists {
            fs::remove_dir(out)?;
        }
        fs::rename(&stage, out)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    Ok(result?)
}
