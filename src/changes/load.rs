use super::diff::SpecView;
use super::evidence::{EvidenceElement, LoadedEvidence, parse_evidence};
use super::report::short_commit;
use super::types::{
    ChangeProfile, ChangesError, ChangesOptions, EVIDENCE_FILENAME, SCRATCH_DIR, SideInfo,
};
use crate::app::{App, AppError, AssembleOptions};
use crate::core::fingerprint::check_path_items;
use crate::fingerprint::{FINGERPRINT_FILENAME, FingerprintDocument};
use crate::io::git_repo::GitRepo;
use crate::io::sha256::sha256_hex;
use crate::io::store::backup_workspace_read_only;
use crate::standalone::SidecarProblems;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// Git, scratch worktrees, and revision materialization
// ---------------------------------------------------------------------------

/// Which side of the comparison is being loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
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

pub(super) fn resolve_ref(repo: &GitRepo, reference: &str) -> Result<String, ChangesError> {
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
pub(super) fn working_tree_dirty(repo: &GitRepo) -> Result<bool, ChangesError> {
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
pub(super) struct Scratch {
    repo: GitRepo,
    root: PathBuf,
}

impl Scratch {
    pub(super) fn new(repo_root: &Path, repo: &GitRepo) -> Result<Self, ChangesError> {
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
pub(super) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(super) fn new(prefix: &str) -> Result<Self, ChangesError> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    pub(super) fn path(&self) -> &Path {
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

pub(super) struct LoadedSide {
    pub(super) spec: Value,
    pub(super) evidence: BTreeMap<String, EvidenceElement>,
    /// Structural problems of the sidecar.
    pub(super) evidence_problems: SidecarProblems,
    /// Why some entries could not be read, if any. Only the port profile
    /// goes on without them, and only on the port's side.
    pub(super) evidence_unreadable: Option<ChangesError>,
    pub(super) evidence_present: bool,
    pub(super) evidence_path_label: String,
    pub(super) fingerprint: Option<FingerprintDocument>,
    /// Digest of the exact spec bytes read on this side, used to validate a
    /// brief manifest's revision pin without changing serialized side info.
    pub(super) spec_digest: Option<String>,
    pub(super) info: SideInfo,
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

pub(super) fn load_plain_side(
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
pub(super) fn load_side(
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

pub(super) fn validate_spec_path(path: &Path) -> Result<(), ChangesError> {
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

pub(super) fn normalize_relative(path: &Path) -> PathBuf {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part),
            _ => None,
        })
        .collect()
}

pub(super) fn read_blob(
    repo: &GitRepo,
    commit: &str,
    path: &Path,
) -> Result<Option<Vec<u8>>, ChangesError> {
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
    let invalid = |message: String| ChangesError::Yaml {
        source: source.to_owned(),
        message,
    };
    let spec = serde_yaml_ng::from_str(text).map_err(|err| invalid(err.to_string()))?;
    check_path_items(&spec).map_err(invalid)?;
    Ok(spec)
}

fn empty_spec() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": { "title": "Empty contract", "version": "0.0.0" },
        "paths": {},
    })
}
