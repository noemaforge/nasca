//! `nasca lock`: pin a repository's contract in one committed file (issue
//! #146).
//!
//! The lockfile names the contract and its evidence sidecar and records their
//! digests. `nasca verify` and `nasca check` compare them whenever the
//! lockfile exists. The decisions are in [`crate::core::lock`].

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::{EVIDENCE_FILENAME, OPENAPI_FILENAME};
use crate::core::fingerprint::FINGERPRINT_VERSION;
use crate::core::lock::{
    Drift, Lock, LockState, Outcome, Working, check_lock, combined_exit, exit_code, write_lock,
};
use crate::io::sha256::sha256_hex;
use crate::io::strict_json;
use crate::signing::{from_hex, printable};
use crate::standalone::load_sidecar;

/// Name of the lockfile, at the repository root.
pub const LOCK_FILENAME: &str = "nasca.lock";

/// Version of the lockfile format.
pub const LOCK_FORMAT_VERSION: &str = "1.0";

/// The pinned contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedSpec {
    /// Path from the repository root, with `/`.
    pub path: String,
    /// SHA-256 of the file.
    pub sha256: String,
}

/// The pinned evidence sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedEvidence {
    /// Path from the repository root, with `/`.
    pub path: String,
    /// SHA-256 of the sidecar without its `provenance` object, as compact JSON
    /// with sorted keys.
    pub content_sha256: String,
}

/// `nasca.lock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockFile {
    /// Lockfile format version.
    pub format_version: String,
    /// The contract.
    pub spec: PinnedSpec,
    /// The evidence sidecar.
    pub evidence: PinnedEvidence,
    /// Fingerprint version of the Nasca that wrote the lock.
    pub fingerprint_version: u32,
    /// Source commit recorded in the sidecar. Not compared.
    pub commit: Option<String>,
    /// Nasca version that wrote the lock. Not compared.
    pub nasca_version: String,
}

impl LockFile {
    fn lock(&self) -> Lock<String> {
        Lock {
            spec: self.spec.sha256.clone(),
            evidence: self.evidence.content_sha256.clone(),
            fingerprint_version: self.fingerprint_version,
            commit: self.commit.clone(),
            nasca_version: self.nasca_version.clone(),
        }
    }

    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let value = strict_json::parse(bytes).map_err(|err| err.to_string())?;
        if let Some(version) = value.get("format_version").and_then(Value::as_str)
            && version != LOCK_FORMAT_VERSION
        {
            return Err(format!(
                "format version {version:?} is not supported (expected {LOCK_FORMAT_VERSION:?})"
            ));
        }
        let lock: Self = serde_json::from_value(value).map_err(|err| err.to_string())?;
        for path in [&lock.spec.path, &lock.evidence.path] {
            if !is_repository_path(path) {
                return Err(format!("{path:?} is not a path inside the repository"));
            }
        }
        for digest in [&lock.spec.sha256, &lock.evidence.content_sha256] {
            if from_hex::<32>(digest).is_none() {
                return Err(format!("{digest:?} is not a SHA-256"));
            }
        }
        Ok(lock)
    }
}

/// One difference from the lockfile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LockDrift {
    /// `spec`, `evidence` or `fingerprintVersion`.
    pub item: &'static str,
    /// The pinned file; absent for the fingerprint version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Pinned digest or version.
    pub expected: String,
    /// Current digest or version; null when the file cannot be read.
    pub actual: Option<String>,
    /// Why the file cannot be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// Result of comparing the working files with the lockfile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LockReport {
    /// The lockfile.
    pub lockfile: PathBuf,
    /// `matched`, `drifted`, `missingLock` or `invalidLock`.
    pub status: &'static str,
    /// Why the lockfile cannot be used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// What differs, in order of failure priority.
    pub drifts: Vec<LockDrift>,
    /// Exit code of the comparison alone.
    pub exit_code: i32,
    #[serde(skip)]
    outcome: Outcome,
}

impl LockReport {
    /// Exit code of a command that has its own result and this one.
    #[must_use]
    pub fn combined_exit(&self, own: i32) -> i32 {
        combined_exit(own, &self.outcome)
    }

    /// Human-readable lines.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = format!("lock: {} ({})", self.status, self.lockfile.display());
        if let Some(problem) = &self.problem {
            out.push_str(": ");
            out.push_str(problem);
        }
        out.push('\n');
        for drift in &self.drifts {
            out.push_str(&format!(
                "  {}{}: pinned {}, found {}\n",
                drift.item,
                drift
                    .path
                    .as_ref()
                    .map(|path| format!(" {path}"))
                    .unwrap_or_default(),
                drift.expected,
                drift
                    .actual
                    .as_deref()
                    .or(drift.problem.as_deref())
                    .unwrap_or("nothing"),
            ));
        }
        if !self.drifts.is_empty() {
            out.push_str("  if the change is intended, run `nasca lock` and commit the result\n");
        }
        out
    }
}

/// Failure to write a lockfile.
#[derive(Debug)]
pub enum LockError {
    /// A file cannot be pinned.
    Input {
        /// The file.
        path: PathBuf,
        /// Why.
        message: String,
    },
    /// The lockfile cannot be written.
    Io(std::io::Error),
}

impl LockError {
    /// Stable CLI error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Input { .. } => "lock_input",
            Self::Io(_) => "io_error",
        }
    }
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input { path, message } => {
                write!(f, "cannot lock {}: {message}", path.display())
            }
            Self::Io(err) => write!(f, "cannot write {LOCK_FILENAME}: {err}"),
        }
    }
}

impl std::error::Error for LockError {}

/// Pin a contract and its sidecar in `nasca.lock` at the repository root,
/// replacing an existing lock.
///
/// # Errors
///
/// Refuses a file that is missing, invalid or outside the repository.
pub fn write(
    repo: &Path,
    spec: Option<&Path>,
    evidence: Option<&Path>,
) -> Result<LockFile, LockError> {
    let spec = spec.map_or_else(|| repo.join(OPENAPI_FILENAME), Path::to_path_buf);
    let evidence =
        evidence.map_or_else(|| spec.with_file_name(EVIDENCE_FILENAME), Path::to_path_buf);
    let input = |path: &Path, message: String| LockError::Input {
        path: path.to_path_buf(),
        message,
    };
    let spec_path = repository_path(repo, &spec).map_err(|message| input(&spec, message))?;
    let evidence_path =
        repository_path(repo, &evidence).map_err(|message| input(&evidence, message))?;

    let spec_digest = read_spec(&spec).map_err(|message| input(&spec, message))?;
    let (evidence_digest, commit) =
        read_evidence(&evidence).map_err(|message| input(&evidence, message))?;
    check_sidecar(&evidence).map_err(|message| input(&evidence, message))?;
    let working = Working {
        spec: Some(spec_digest),
        evidence: Some(evidence_digest),
        fingerprint_version: FINGERPRINT_VERSION,
    };
    let lock = write_lock(&working, commit, env!("CARGO_PKG_VERSION").to_owned())
        .ok_or_else(|| input(&spec, "the file does not exist".to_owned()))?;
    let file = LockFile {
        format_version: LOCK_FORMAT_VERSION.to_owned(),
        spec: PinnedSpec {
            path: spec_path,
            sha256: lock.spec,
        },
        evidence: PinnedEvidence {
            path: evidence_path,
            content_sha256: lock.evidence,
        },
        fingerprint_version: lock.fingerprint_version,
        commit: lock.commit,
        nasca_version: lock.nasca_version,
    };
    let mut json = serde_json::to_string_pretty(&file).map_err(|err| LockError::Io(err.into()))?;
    json.push('\n');
    let target = repo.join(LOCK_FILENAME);
    let staged = repo.join(format!(".{LOCK_FILENAME}.tmp-{}", std::process::id()));
    let written = fs::write(&staged, json).and_then(|()| fs::rename(&staged, &target));
    if written.is_err() {
        let _ = fs::remove_file(&staged);
    }
    written.map_err(LockError::Io)?;
    Ok(file)
}

/// Compare the pinned files with `nasca.lock` at the repository root. `None`
/// when there is no lockfile and `required` (`--locked`) is false.
#[must_use]
pub fn check(repo: &Path, required: bool) -> Option<LockReport> {
    let lockfile = repo.join(LOCK_FILENAME);
    let mut problem = None;
    let mut pinned = None;
    let state = match fs::read(&lockfile) {
        Ok(bytes) => match LockFile::parse(&bytes) {
            Ok(file) => {
                let lock = file.lock();
                pinned = Some(file);
                LockState::Present(lock)
            }
            Err(message) => {
                problem = Some(printable(&message));
                LockState::Invalid
            }
        },
        // A dangling link is a broken lockfile, not a missing one.
        Err(err)
            if err.kind() == std::io::ErrorKind::NotFound
                && fs::symlink_metadata(&lockfile).is_err() =>
        {
            LockState::Absent
        }
        Err(err) => {
            problem = Some(err.to_string());
            LockState::Invalid
        }
    };
    let (spec, evidence) = pinned.as_ref().map_or_else(
        || (Err(String::new()), Err(String::new())),
        |file| {
            (
                read_spec(&repo.join(&file.spec.path)),
                read_evidence(&repo.join(&file.evidence.path)).map(|(digest, _)| digest),
            )
        },
    );
    let working = Working {
        spec: spec.clone().ok(),
        evidence: evidence.clone().ok(),
        fingerprint_version: FINGERPRINT_VERSION,
    };
    let outcome = check_lock(required, &state, &working);
    let mut drifts = Vec::new();
    let status = match &outcome {
        Outcome::NotLocked => return None,
        Outcome::Matched => "matched",
        Outcome::MissingLock => {
            problem = Some("--locked needs a lockfile; `nasca lock` writes one".to_owned());
            "missingLock"
        }
        Outcome::InvalidLock => "invalidLock",
        Outcome::Drifted(found) => {
            if let Some(file) = &pinned {
                drifts = found
                    .iter()
                    .map(|drift| describe(*drift, file, &spec, &evidence))
                    .collect();
            }
            "drifted"
        }
    };
    Some(LockReport {
        lockfile,
        status,
        problem,
        drifts,
        exit_code: exit_code(&outcome),
        outcome,
    })
}

fn describe(
    drift: Drift,
    file: &LockFile,
    spec: &Result<String, String>,
    evidence: &Result<String, String>,
) -> LockDrift {
    let of_file =
        |item, path: &String, expected: &String, found: &Result<String, String>| LockDrift {
            item,
            path: Some(path.clone()),
            expected: expected.clone(),
            actual: found.clone().ok(),
            problem: found.clone().err(),
        };
    match drift {
        Drift::Spec => of_file("spec", &file.spec.path, &file.spec.sha256, spec),
        Drift::Evidence => of_file(
            "evidence",
            &file.evidence.path,
            &file.evidence.content_sha256,
            evidence,
        ),
        Drift::FingerprintVersion => LockDrift {
            item: "fingerprintVersion",
            path: None,
            expected: file.fingerprint_version.to_string(),
            actual: Some(FINGERPRINT_VERSION.to_string()),
            problem: None,
        },
    }
}

fn read_spec(path: &Path) -> Result<String, String> {
    fs::read(path)
        .map(|bytes| sha256_hex(&bytes))
        .map_err(|err| err.to_string())
}

/// Refuse to pin a sidecar that `nasca verify` would reject.
fn check_sidecar(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|err| err.to_string())?;
    match load_sidecar(&bytes, path) {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(errors)) => Err(format!("not a valid sidecar: {}", errors.join("; "))),
        Err(err) => Err(err.to_string()),
    }
}

/// The digest of a sidecar without its provenance, and the commit it records.
fn read_evidence(path: &Path) -> Result<(String, Option<String>), String> {
    let bytes = fs::read(path).map_err(|err| err.to_string())?;
    let mut value = strict_json::parse(&bytes).map_err(|err| err.to_string())?;
    let provenance = value
        .as_object_mut()
        .ok_or_else(|| "evidence must be a JSON object".to_owned())?
        .remove("provenance");
    let commit = provenance
        .as_ref()
        .and_then(|provenance| provenance.get("commit"))
        .and_then(Value::as_str)
        .filter(|commit| !commit.is_empty())
        .map(str::to_owned);
    Ok((
        sha256_hex(strict_json::canonical(&value).as_bytes()),
        commit,
    ))
}

/// Whether a lockfile path is relative, stays below the root and has one
/// spelling on every platform.
fn is_repository_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':'])
        // Joiners and the like are allowed: names in some scripts need them.
        && !path.contains(|c: char| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// The path of an existing file from the repository root, as given. A link in
/// it stays in the lockfile, so the check follows the link again.
fn repository_path(repo: &Path, path: &Path) -> Result<String, String> {
    let resolve = |path: &Path| fs::canonicalize(path).map_err(|err| err.to_string());
    let outside = || "the file is outside the repository".to_owned();
    let root = resolve(repo)?;
    if !resolve(path)?.starts_with(&root) {
        return Err(outside());
    }
    let full = std::path::absolute(path).map_err(|err| err.to_string())?;
    let above = full
        .ancestors()
        .skip(1)
        .find(|ancestor| resolve(ancestor).is_ok_and(|resolved| resolved == root))
        .ok_or_else(outside)?;
    let relative = full.strip_prefix(above).map_err(|_| outside())?;
    let mut parts = Vec::new();
    for component in relative.components() {
        parts.push(
            component
                .as_os_str()
                .to_str()
                .ok_or("the path is not valid UTF-8")?,
        );
    }
    let relative = parts.join("/");
    if is_repository_path(&relative) {
        Ok(relative)
    } else {
        Err(format!("the path {relative:?} cannot be recorded"))
    }
}
