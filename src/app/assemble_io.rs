use super::assemble::{AssembleCounts, AssembleOptions, EVIDENCE_FILENAME, OPENAPI_FILENAME};
use super::assemble_plan::{
    AssemblyPlan, EffectiveFragments, PreparedAssembly, collect_effective_fragments,
};
use super::error::AppError;
use super::payload_types::NASCA_VERSION;
use super::report::sidecar_element_count;
use super::workspace::git_head;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::core::evidence::{decide_example, with_examples};
use crate::examples::{ExamplesMode, ExamplesReport, read_captured};
use crate::io::openapi_emit::{
    EmitInput, EvidenceProvenance, SecurityScheme, emit, validate_server_url,
};
use crate::io::pointer::is_static_fallback_route;
use crate::io::probe_plan::DEFAULT_PROBE_PLAN_FILENAME;
use crate::io::sha256::sha256_hex;
use crate::io::store::{Meta, StoreError, format_timestamp, unix_now};
use crate::semantic_checks::collect_nullable_pointers;

static ASSEMBLE_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Process-local lock around the short filesystem rename/restore critical
/// sections so concurrent in-process assemblies cannot interleave backup and
/// target renames. The SQLite write lock is never held across these file
/// operations; this lock only orders the output-pair commit/restore steps.
static ASSEMBLE_OUTPUT_LOCK: Mutex<()> = Mutex::new(());

fn temporary_sibling(out_dir: &Path, filename: &str) -> PathBuf {
    let seq = ASSEMBLE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    out_dir.join(format!(".{filename}.tmp-{}-{seq}", std::process::id()))
}

fn temporary_backup(out_dir: &Path, filename: &str) -> PathBuf {
    let seq = ASSEMBLE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    out_dir.join(format!(".{filename}.bak-{}-{seq}", std::process::id()))
}

/// Fail fast when a generated probe plan target is a directory or already
/// exists without `force`.
pub(super) fn check_probe_plan_output_path(path: &Path, force: bool) -> Result<(), AppError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                return Err(AppError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("probe plan output path {} is a directory", path.display()),
                )));
            }
            if !force {
                return Err(AppError::OutputExists {
                    path: path.to_path_buf(),
                });
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AppError::Io(std::io::Error::new(
            err.kind(),
            format!(
                "failed to inspect probe plan output {}: {err}",
                path.display()
            ),
        ))),
    }
}

/// Atomically write a generated probe plan.
///
/// Without `force`, the final commit is a no-clobber hard link from the
/// sibling temp file, so a race that creates the target after the early check
/// still fails with [`AppError::OutputExists`] instead of overwriting it.
/// With `force`, the temp file is atomically renamed over the target.
pub(super) fn write_probe_plan_atomic(
    path: &Path,
    contents: &str,
    force: bool,
) -> Result<bool, AppError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(DEFAULT_PROBE_PLAN_FILENAME);
    let seq = ASSEMBLE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{filename}.tmp-{}-{seq}", std::process::id()));

    let _guard = ASSEMBLE_OUTPUT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let existed = match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                return Err(AppError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("probe plan output path {} is a directory", path.display()),
                )));
            }
            if !force {
                return Err(AppError::OutputExists {
                    path: path.to_path_buf(),
                });
            }
            true
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => {
            return Err(AppError::Io(std::io::Error::new(
                err.kind(),
                format!(
                    "failed to inspect probe plan output {}: {err}",
                    path.display()
                ),
            )));
        }
    };

    if let Err(err) = fs::write(&tmp_path, contents.as_bytes()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    if force {
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
    } else if let Err(err) = fs::hard_link(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            return Err(AppError::OutputExists {
                path: path.to_path_buf(),
            });
        }
        return Err(err.into());
    } else {
        let _ = fs::remove_file(&tmp_path);
    }
    Ok(existed)
}

/// Commit both assembled outputs as an all-or-nothing pair.
///
/// Existing regular-file targets are moved to sibling backup paths before the
/// new files are renamed into place. If either rename fails, the newly placed
/// file (if any) is removed and the backups are restored, so the previous
/// `openapi.yaml`/`evidence.json` pair is preserved. Non-file targets (for
/// example a directory blocking `evidence.json`) are left in place untouched
/// so the rename fails and rolls back. All temporary and backup paths are
/// cleaned up on success and on the rollback paths.
pub(super) fn commit_assembled_outputs(
    out_dir: &Path,
    openapi_tmp: &Path,
    evidence_tmp: &Path,
    openapi_path: &Path,
    evidence_path: &Path,
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let _guard = ASSEMBLE_OUTPUT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let openapi_backup = temporary_backup(out_dir, OPENAPI_FILENAME);
    let evidence_backup = temporary_backup(out_dir, EVIDENCE_FILENAME);
    let mut openapi_backed_up = false;
    let mut evidence_backed_up = false;

    // Back up existing regular-file outputs. Leave non-file blockers
    // untouched so the final rename fails instead of moving/deleting them.
    if openapi_path.is_file() {
        if let Err(err) = rename(openapi_path, &openapi_backup) {
            let _ = fs::remove_file(openapi_tmp);
            let _ = fs::remove_file(evidence_tmp);
            return Err(err);
        }
        openapi_backed_up = true;
    }
    if evidence_path.is_file() {
        if let Err(err) = rename(evidence_path, &evidence_backup) {
            if openapi_backed_up {
                let _ = rename(&openapi_backup, openapi_path);
            }
            let _ = fs::remove_file(openapi_tmp);
            let _ = fs::remove_file(evidence_tmp);
            return Err(err);
        }
        evidence_backed_up = true;
    }

    if let Err(err) = rename(openapi_tmp, openapi_path) {
        if openapi_backed_up {
            let _ = rename(&openapi_backup, openapi_path);
        }
        if evidence_backed_up {
            let _ = rename(&evidence_backup, evidence_path);
        }
        let _ = fs::remove_file(openapi_tmp);
        let _ = fs::remove_file(evidence_tmp);
        return Err(err);
    }

    if let Err(err) = rename(evidence_tmp, evidence_path) {
        // Compensate: remove the just-placed openapi output and restore both
        // backups so the old pair is intact.
        let _ = fs::remove_file(openapi_path);
        if openapi_backed_up {
            let _ = rename(&openapi_backup, openapi_path);
        }
        if evidence_backed_up {
            let _ = rename(&evidence_backup, evidence_path);
        }
        let _ = fs::remove_file(openapi_tmp);
        let _ = fs::remove_file(evidence_tmp);
        return Err(err);
    }

    if openapi_backed_up {
        let _ = fs::remove_file(&openapi_backup);
    }
    if evidence_backed_up {
        let _ = fs::remove_file(&evidence_backup);
    }
    Ok(())
}

/// Sibling temporary files holding the assembled output pair until the pair
/// is committed into place outside the SQLite write lock.
pub(super) struct StagedOutputs {
    pub(super) openapi_tmp: PathBuf,
    pub(super) evidence_tmp: PathBuf,
}

impl StagedOutputs {
    fn cleanup(&self) {
        let _ = fs::remove_file(&self.openapi_tmp);
        let _ = fs::remove_file(&self.evidence_tmp);
    }
}

/// Write both assembled outputs to sibling temp files outside the store
/// transaction; commit them into place only once both writes succeed.
pub(super) fn stage_assembled_outputs(
    out_dir: &Path,
    yaml: &str,
    evidence_json: &str,
) -> Result<StagedOutputs, AppError> {
    fs::create_dir_all(out_dir)?;
    let staged = StagedOutputs {
        openapi_tmp: temporary_sibling(out_dir, OPENAPI_FILENAME),
        evidence_tmp: temporary_sibling(out_dir, EVIDENCE_FILENAME),
    };
    if let Err(err) = fs::write(&staged.openapi_tmp, yaml.as_bytes()) {
        staged.cleanup();
        return Err(err.into());
    }
    if let Err(err) = fs::write(&staged.evidence_tmp, evidence_json.as_bytes()) {
        staged.cleanup();
        return Err(err.into());
    }
    Ok(staged)
}

/// Commit a staged output pair atomically with backup/restore rollback,
/// cleaning up temporary files on failure.
pub(super) fn commit_staged_assembled_outputs(
    out_dir: &Path,
    staged: &StagedOutputs,
    openapi_path: &Path,
    evidence_path: &Path,
) -> Result<(), AppError> {
    let mut rename = |from: &Path, to: &Path| fs::rename(from, to);
    if let Err(err) = commit_assembled_outputs(
        out_dir,
        &staged.openapi_tmp,
        &staged.evidence_tmp,
        openapi_path,
        evidence_path,
        &mut rename,
    ) {
        staged.cleanup();
        return Err(err.into());
    }
    Ok(())
}

/// Default OpenAPI `info.version` when neither a flag nor workspace metadata
/// supplies one.
pub const DEFAULT_API_VERSION: &str = "0.1.0";

/// Default OpenAPI `info.title` when neither a flag, metadata, Cargo package
/// name, nor repository directory name supplies one.
pub const DEFAULT_OPENAPI_TITLE: &str = "Nasca API";

/// Effective OpenAPI metadata resolved for one assembly pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AssembleMetadata {
    pub(super) title: String,
    pub(super) api_version: String,
    pub(super) servers: Vec<String>,
    pub(super) examples: Option<ExamplesMode>,
}

/// Parse `[package].name` from `<repo>/Cargo.toml`, when present and valid.
fn cargo_package_name(repo_root: &Path) -> Option<String> {
    #[derive(Deserialize)]
    struct Manifest {
        package: Option<PackageSection>,
    }
    #[derive(Deserialize)]
    struct PackageSection {
        name: Option<String>,
    }
    let text = fs::read_to_string(repo_root.join("Cargo.toml")).ok()?;
    let manifest: Manifest = toml::from_str(&text).ok()?;
    let name = manifest.package?.name?;
    let trimmed = name.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn default_openapi_title(repo_root: &Path) -> String {
    cargo_package_name(repo_root)
        .or_else(|| {
            repo_root
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| DEFAULT_OPENAPI_TITLE.to_owned())
}

fn parse_meta_servers(meta: Option<&Meta>) -> Vec<String> {
    meta.and_then(|meta| meta.servers_json.as_deref())
        .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
        .unwrap_or_default()
}

fn reject_blank_assemble_metadata(field: &'static str, value: &str) -> Result<(), AppError> {
    if value.trim().is_empty() {
        return Err(AppError::BlankAssembleMetadata { field });
    }
    Ok(())
}

pub(super) fn resolve_assemble_metadata(
    repo_root: &Path,
    options: &AssembleOptions,
    meta: Option<&Meta>,
) -> Result<AssembleMetadata, AppError> {
    let title = options
        .title
        .clone()
        .or_else(|| meta.and_then(|meta| meta.spec_title.clone()))
        .unwrap_or_else(|| default_openapi_title(repo_root));
    reject_blank_assemble_metadata("title", &title)?;
    let api_version = options
        .api_version
        .clone()
        .or_else(|| meta.and_then(|meta| meta.spec_version.clone()))
        .unwrap_or_else(|| DEFAULT_API_VERSION.to_owned());
    reject_blank_assemble_metadata("api_version", &api_version)?;
    let servers = if options.servers.is_empty() {
        parse_meta_servers(meta)
    } else {
        options.servers.clone()
    };
    for url in &servers {
        validate_server_url(url).map_err(|reason| AppError::InvalidServerUrl {
            url: url.clone(),
            reason,
        })?;
    }
    let stored = meta.and_then(|meta| meta.examples_mode.as_deref());
    let examples = match (options.examples, stored) {
        (Some(mode), _) => Some(mode),
        (None, None) => None,
        // `drop` is done once, so it is never stored.
        (None, Some("redact")) => Some(ExamplesMode::Redact),
        (None, Some("skip")) => Some(ExamplesMode::Skip),
        (None, Some(other)) => {
            return Err(AppError::Store(StoreError::InvalidValue(format!(
                "unknown examples mode {other:?}"
            ))));
        }
    };
    Ok(AssembleMetadata {
        title,
        api_version,
        servers,
        examples,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct EmittedOutputRecord {
    #[serde(default)]
    pub(super) openapi_sha256: String,
    #[serde(default)]
    pub(super) evidence_sha256: String,
}

fn parse_emitted_outputs(meta: Option<&Meta>) -> BTreeMap<String, EmittedOutputRecord> {
    meta.and_then(|meta| meta.emitted_outputs_json.as_deref())
        .and_then(|raw| serde_json::from_str::<BTreeMap<String, EmittedOutputRecord>>(raw).ok())
        .unwrap_or_default()
}

fn normalize_path_lexically(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push("..");
                }
            }
            Component::RootDir | Component::Prefix(_) => normalized.push(component.as_os_str()),
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

/// Stable key for an output directory in `meta.emitted_outputs_json`:
/// absolute, lexically normalized, with the deepest existing ancestor
/// canonicalized so symlinked temp/repo paths resolve consistently.
pub(super) fn output_dir_key(out_dir: &Path) -> String {
    let absolute = if out_dir.is_absolute() {
        out_dir.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(out_dir))
            .unwrap_or_else(|_| out_dir.to_path_buf())
    };
    let absolute = normalize_path_lexically(&absolute);
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = absolute.as_path();
    let mut resolved = absolute.clone();
    loop {
        if let Ok(canonical) = fs::canonicalize(cursor) {
            let mut path = canonical;
            for part in suffix.iter().rev() {
                path.push(part);
            }
            resolved = path;
            break;
        }
        let Some(name) = cursor.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent;
    }
    resolved.to_string_lossy().into_owned()
}

pub(super) fn check_foreign_outputs(
    snapshot: &OutputSnapshot,
    out_dir_key: &str,
    meta: Option<&Meta>,
    openapi_path: &Path,
    evidence_path: &Path,
    force: bool,
) -> Result<(), AppError> {
    if force {
        return Ok(());
    }
    let recorded = parse_emitted_outputs(meta);
    let record = recorded.get(out_dir_key);
    let check = |entry: &OutputSnapshotEntry, path: &Path, expected: Option<&str>| {
        let OutputSnapshotEntry::Existing(bytes) = entry else {
            return Ok(());
        };
        let sha256 = sha256_hex(bytes);
        if expected.is_some_and(|expected| !expected.is_empty() && expected == sha256) {
            return Ok(());
        }
        Err(AppError::ForeignOutput {
            path: path.to_path_buf(),
        })
    };
    check(
        &snapshot.openapi,
        openapi_path,
        record.map(|record| record.openapi_sha256.as_str()),
    )?;
    check(
        &snapshot.evidence,
        evidence_path,
        record.map(|record| record.evidence_sha256.as_str()),
    )?;
    Ok(())
}

pub(super) fn build_updated_meta(
    repo_root: &Path,
    snapshot_meta: Option<&Meta>,
    metadata: &AssembleMetadata,
    out_dir_key: &str,
    yaml: &str,
    evidence_json: &str,
    now: &str,
) -> Result<Meta, AppError> {
    let mut meta = match snapshot_meta.cloned() {
        Some(meta) => meta,
        None => Meta {
            repo_path: repo_root.to_string_lossy().into_owned(),
            git_commit: git_head(repo_root),
            adapters_json: "[]".to_owned(),
            created_at: now.to_owned(),
            ..Meta::default()
        },
    };
    let mut outputs = parse_emitted_outputs(snapshot_meta);
    outputs.insert(
        out_dir_key.to_owned(),
        EmittedOutputRecord {
            openapi_sha256: sha256_hex(yaml.as_bytes()),
            evidence_sha256: sha256_hex(evidence_json.as_bytes()),
        },
    );
    meta.spec_title = Some(metadata.title.clone());
    meta.spec_version = Some(metadata.api_version.clone());
    meta.servers_json = Some(serde_json::to_string(&metadata.servers)?);
    meta.emitted_outputs_json = Some(serde_json::to_string(&outputs)?);
    meta.examples_mode = metadata
        .examples
        .filter(|mode| *mode != ExamplesMode::Drop)
        .map(|mode| mode.as_str().to_owned());
    Ok(meta)
}

/// Build the OpenAPI YAML and evidence sidecar strings from a re-verification
/// report without touching the filesystem or store.
pub(super) fn build_assembly_outputs(
    plan: &AssemblyPlan,
    options: &AssembleOptions,
    metadata: &AssembleMetadata,
    repo_root: &Path,
    out_dir: &Path,
) -> Result<PreparedAssembly, AppError> {
    let report = &plan.report;
    let EffectiveFragments {
        schemas,
        routes,
        evidence,
        path_findings,
    } = collect_effective_fragments(report)?;
    // Drafted `nullable` flags become JSON Schema 2020-12 type arrays in the
    // emitted document (issue #101); the pointer set is derived from exactly
    // the fragments being emitted.
    let nullable_pointers = collect_nullable_pointers(&schemas, &routes);
    let security_schemes: Vec<SecurityScheme> = routes
        .iter()
        .filter_map(|route| route.security.as_ref())
        .map(SecurityScheme::from_draft)
        .collect();
    let provenance = EvidenceProvenance {
        commit: git_head(repo_root),
        nasca_version: NASCA_VERSION.to_owned(),
        generated_at: format_timestamp(unix_now()),
    };
    let input = EmitInput::new(&schemas, &routes, &evidence)
        .with_security_schemes(&security_schemes)
        .with_title(metadata.title.clone())
        .with_version(metadata.api_version.clone())
        .with_servers(metadata.servers.clone())
        .with_inline_evidence(options.inline_evidence)
        .with_nullable_pointers(nullable_pointers)
        .with_provenance(provenance);
    let mut output = emit(&input)?;
    let captured = &plan.snapshot_captured;
    let mut decisions = Vec::new();
    if let Some(policy) = metadata.examples.and_then(ExamplesMode::policy)
        && !captured.is_empty()
    {
        // Each time from the captured bodies, so that a change of the contract or
        // of the rules counts for them too.
        let rules = crate::security_review::Rules::load(repo_root, None)
            .map_err(|err| AppError::SecurityRules(Box::new(err)))?;
        let contract: serde_json::Value = serde_yaml_ng::from_str(&output.yaml).map_err(|err| {
            AppError::Io(std::io::Error::other(format!(
                "the assembled contract cannot be read back: {err}"
            )))
        })?;
        decisions = read_captured(&contract, &rules, captured)
            .iter()
            .map(|captured| decide_example(policy, captured))
            .collect();
        let examples = with_examples(&decisions);
        output = emit(&input.with_examples(&examples))?;
    }
    let examples = ExamplesReport::of(metadata.examples, captured.len(), &decisions);

    let path_keys: BTreeSet<&str> = routes
        .iter()
        .filter(|route| !is_static_fallback_route(route))
        .map(|route| route.path.as_str())
        .collect();
    let paths = path_keys.len();
    let operations = routes.len();
    let schema_count = schemas.len();
    let evidence_elements = sidecar_element_count(&output.evidence_json)?;

    Ok(PreparedAssembly {
        openapi_path: out_dir.join(OPENAPI_FILENAME),
        evidence_path: out_dir.join(EVIDENCE_FILENAME),
        yaml: output.yaml,
        evidence_json: output.evidence_json,
        title: metadata.title.clone(),
        api_version: metadata.api_version.clone(),
        servers: metadata.servers.clone(),
        paths,
        routes: operations,
        schemas: schema_count,
        counts: AssembleCounts {
            paths,
            operations,
            schemas: schema_count,
            evidence_elements,
        },
        stale: report.verify.stale.clone(),
        observed_resets: report.verify.observed_resets.clone(),
        requeued_tasks: report.verify.requeued_tasks.clone(),
        requeue_task_ids: report.verify.requeue_task_ids.clone(),
        path_findings,
        examples,
    })
}

/// Captured state of one pre-existing output path before assembly.
#[derive(Debug)]
pub(super) enum OutputSnapshotEntry {
    /// No regular file existed at capture time (including a missing path or a
    /// non-file blocker, which commit leaves untouched and restore skips).
    Missing,
    /// A regular file existed; its exact bytes are retained for restoration.
    Existing(Vec<u8>),
}

/// Previous output pair contents captured before an assembly so a failed
/// store commit can compensate by restoring (or removing newly created)
/// output files.
#[derive(Debug)]
pub(super) struct OutputSnapshot {
    pub(super) openapi: OutputSnapshotEntry,
    pub(super) evidence: OutputSnapshotEntry,
}

impl OutputSnapshot {
    /// Capture both output paths, distinguishing a missing output (or
    /// non-file blocker) from an existing file that exists but cannot be
    /// read. Any inspection/read failure returns an error before assembly
    /// mutates the store or commits outputs.
    pub(super) fn capture(openapi_path: &Path, evidence_path: &Path) -> Result<Self, AppError> {
        fn capture_entry(path: &Path) -> Result<OutputSnapshotEntry, AppError> {
            let metadata = match fs::metadata(path) {
                Ok(metadata) => metadata,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(OutputSnapshotEntry::Missing);
                }
                Err(err) => {
                    return Err(AppError::Io(std::io::Error::new(
                        err.kind(),
                        format!(
                            "failed to inspect existing output {}: {err}",
                            path.display()
                        ),
                    )));
                }
            };
            if !metadata.is_file() {
                return Ok(OutputSnapshotEntry::Missing);
            }
            let bytes = fs::read(path).map_err(|err| {
                AppError::Io(std::io::Error::new(
                    err.kind(),
                    format!("failed to read existing output {}: {err}", path.display()),
                ))
            })?;
            Ok(OutputSnapshotEntry::Existing(bytes))
        }
        Ok(Self {
            openapi: capture_entry(openapi_path)?,
            evidence: capture_entry(evidence_path)?,
        })
    }

    /// Best-effort restore of the captured pair, returning every failure with
    /// the affected path so callers can append it to the original error
    /// instead of swallowing it.
    pub(super) fn restore(&self, openapi_path: &Path, evidence_path: &Path) -> Result<(), String> {
        let _guard = ASSEMBLE_OUTPUT_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        fn restore_entry(path: &Path, entry: &OutputSnapshotEntry) -> std::io::Result<()> {
            match entry {
                OutputSnapshotEntry::Existing(bytes) => fs::write(path, bytes),
                OutputSnapshotEntry::Missing => match fs::metadata(path) {
                    Ok(metadata) if metadata.is_file() => fs::remove_file(path),
                    Ok(_) => Ok(()),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(err) => Err(err),
                },
            }
        }
        let mut failures = Vec::new();
        if let Err(err) = restore_entry(openapi_path, &self.openapi) {
            failures.push(format!("{}: {err}", openapi_path.display()));
        }
        if let Err(err) = restore_entry(evidence_path, &self.evidence) {
            failures.push(format!("{}: {err}", evidence_path.display()));
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }
}

/// Restore the pre-assembly output snapshot after a post-commit failure,
/// appending any restore failure to the original error instead of swallowing
/// it.
pub(super) fn restore_output_on_error(
    err: AppError,
    outputs_committed: bool,
    snapshot: &OutputSnapshot,
    openapi_path: &Path,
    evidence_path: &Path,
) -> AppError {
    if !outputs_committed {
        return err;
    }
    match snapshot.restore(openapi_path, evidence_path) {
        Ok(()) => err,
        Err(restore_error) => err.with_appended_context(&format!(
            "failed to restore previous output files: {restore_error}"
        )),
    }
}
