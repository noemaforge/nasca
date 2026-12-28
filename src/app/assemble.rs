use super::assemble_io::{
    OutputSnapshot, build_assembly_outputs, build_updated_meta, check_foreign_outputs,
    commit_staged_assembled_outputs, output_dir_key, resolve_assemble_metadata,
    restore_output_on_error, stage_assembled_outputs,
};
use super::assemble_plan::{ApplyAssemblyOutcome, apply_assembly_plan_tx, plan_assembly};
use super::check::enqueue_hygiene_requeues_tx;
use super::error::AppError;
use super::workspace::App;
#[cfg(test)]
use super::workspace::run_after_assembly_plan_hook;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::completeness::{CompletenessSummary, derive_completeness};
use crate::core::dependency::{Dependency, DependencyStatus};
use crate::core::evidence::Evidence;
use crate::core::fragment::{Citation, RouteFragment, SchemaFragment};
use crate::examples::{ExamplesMode, ExamplesReport};
use crate::io::citation_reader::{DroppedElement, VerifiedElement};
use crate::io::openapi_emit::PointerEvidence;
use crate::io::store::{Store, format_timestamp, unix_now};
use crate::io::vimanam::HygieneFinding;

/// Output filename of the assembled OpenAPI 3.1.0 document.
pub const OPENAPI_FILENAME: &str = "openapi.yaml";

/// Output filename of the assembled JSON Pointer evidence sidecar.
pub const EVIDENCE_FILENAME: &str = "evidence.json";

/// One kept element persisted in a verified fragment's `evidence_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptElementRecord {
    /// Canonical RFC 6901 pointer spelling (see [`crate::io::pointer`]).
    pub pointer: String,
    /// Stable model spelling of the element kind (`operation`, `param`,
    /// `requestField`, `responseField`, `statusCode`, `header`, `security`,
    /// `description`).
    pub element_kind: String,
    /// Evidence grade spelling (`inferred`, `cited`, `static`,
    /// `observed:<n>`).
    pub evidence: String,
    /// Verified citation provenance, when the element carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
    /// Whether this element passed the citation gate at submission time
    /// (issue #131).
    ///
    /// `true` only when every citation fact held for an ordinary draft, or,
    /// for a `deterministic_static` structural element, when the property was
    /// adapter-declared and its citation was structurally valid (file, range,
    /// span cap, snippet). Records written before this field existed read as
    /// `false` (serde default), so a legacy row is always re-verified in full
    /// instead of being trusted through the unchanged-file shortcut.
    #[serde(default)]
    pub gate_verified: bool,
    /// Source dependencies beyond the cited span that the claim relies on
    /// (issue #103): referenced type definitions, handler helpers, `$ref`
    /// targets, serialized-field impls, module declarations. Omitted when
    /// empty; records written before dependencies existed read as an empty
    /// set. See [`Self::dependency_state`] to tell "none" from "unknown".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<Dependency>,
    /// Whether dependency derivation ran with complete task metadata.
    /// `None` on records written before dependencies existed (and on rows
    /// whose payload was unavailable): the set is unknown, not provably
    /// empty, matching issue #102's unknown-vs-none rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_status: Option<DependencyStatus>,
}

impl KeptElementRecord {
    pub(super) fn from_verified(element: &VerifiedElement) -> Self {
        let facts = element.check.facts;
        // `static` evidence is the deterministic-static structural exemption;
        // it is only trustworthy for the shortcut when the citation is at
        // least structurally valid (adapter declaration is enforced before
        // the exemption is granted). Every other grade required all facts.
        let gate_verified = if element.evidence == Evidence::Static {
            facts.file_exists && facts.range_valid && facts.span_within_cap && facts.snippet_matches
        } else {
            facts.all()
        };
        Self {
            pointer: element.pointer.clone(),
            element_kind: element.element_kind.as_str().to_owned(),
            evidence: element.evidence.as_str(),
            citation: element.citation.clone(),
            gate_verified,
            depends_on: Vec::new(),
            dependency_status: None,
        }
    }

    /// Derivation status of this element's dependency set: an explicit status
    /// when recorded, otherwise `Unknown` for backward-compatible legacy rows.
    #[must_use]
    pub fn dependency_state(&self) -> DependencyStatus {
        self.dependency_status.unwrap_or(DependencyStatus::Unknown)
    }
}

/// One dropped element reported by [`SubmitResult`] and appended to `drops`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropSummary {
    /// Canonical RFC 6901 pointer spelling of the dropped element.
    pub pointer: String,
    /// Stable model spelling of the element kind.
    pub element_kind: String,
    /// Exact core [`DropReason`] spelling (`fileMissing`, `rangeInvalid`,
    /// `spanTooWide`, `snippetMismatch`, `anchorMismatch`).
    pub drop_reason: String,
    /// Rejected citation, when the element was cited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

impl DropSummary {
    pub(super) fn from_dropped(dropped: &DroppedElement) -> Self {
        Self {
            pointer: dropped.pointer.clone(),
            element_kind: dropped.element_kind.as_str().to_owned(),
            drop_reason: dropped.drop_reason.as_str().to_owned(),
            citation: dropped.citation.clone(),
        }
    }
}

/// `evidence_json` document stored alongside a verified fragment.
///
/// Keeps the verified (kept) elements of one submission: canonical pointer,
/// element kind, evidence grade, and citation. Assembly reads it back into
/// [`PointerEvidence`] and uses the pointer set to prune dropped elements out
/// of the stored draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FragmentEvidence {
    /// Owning task id.
    pub task_id: String,
    /// Fragment kind (`schema` or `route`).
    pub kind: String,
    /// Canonical target key.
    pub target_key: String,
    /// Kept elements in verification order.
    pub kept: Vec<KeptElementRecord>,
}

/// Counts describing one assembled OpenAPI document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AssembleCounts {
    /// Distinct OpenAPI path keys emitted.
    pub paths: usize,
    /// Operation fragments emitted.
    pub operations: usize,
    /// Component schemas emitted.
    pub schemas: usize,
    /// Evidence sidecar element entries emitted.
    pub evidence_elements: usize,
}

/// Stable stale/requeue reason recorded when an element's own citation still
/// verifies but a declared dependency changed or disappeared (issue #103).
pub const REASON_DEPENDENCY_STALE: &str = "dependencyStale";

/// One stale citation detected by re-verifying stored fragments against the
/// working tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaleCitation {
    /// Canonical owning task id (`schema:<name>` or `route:<METHOD> <path>`).
    pub task_id: String,
    /// Canonical target key (schema name or `METHOD /path`).
    pub target_key: String,
    /// Canonical RFC 6901 pointer of the stale element.
    pub pointer: String,
    /// Stable model spelling of the element kind.
    pub element_kind: String,
    /// Exact [`DropReason`] spelling, or [`REASON_DEPENDENCY_STALE`] when the
    /// element's own citation verified but a dependency did not.
    pub drop_reason: String,
    /// The stored citation that no longer verifies (the element's own
    /// citation, or the changed dependency's citation when `drop_reason` is
    /// [`REASON_DEPENDENCY_STALE`]), when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
    /// Bounded/sanitized excerpt of the originally cited snippet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_snippet: Option<String>,
    /// Bounded/sanitized excerpt of the current source at the cited range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_snippet: Option<String>,
    /// The dependency that no longer verifies, when `drop_reason` is
    /// [`REASON_DEPENDENCY_STALE`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency: Option<Dependency>,
    /// Why that dependency went stale (`fileMissing`, `rangeInvalid`, or
    /// `contentMismatch`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_reason: Option<String>,
}

/// Evidence reset caused by a citation that still verifies after its lines
/// moved (snippet found elsewhere in the file); `observed:N` is reset to
/// `cited` and the citation is updated to the new range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedReset {
    /// Canonical owning task id.
    pub task_id: String,
    /// Canonical target key.
    pub target_key: String,
    /// Canonical RFC 6901 pointer of the reset element.
    pub pointer: String,
    /// Stable model spelling of the element kind.
    pub element_kind: String,
    /// Previous evidence spelling (for example `observed:2`).
    pub previous_evidence: String,
    /// New evidence spelling (`cited`).
    pub new_evidence: String,
    /// Previous citation (old line range).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_citation: Option<Citation>,
    /// Updated citation (relocated line range).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_citation: Option<Citation>,
}

/// Structured result of [`App::verify`] / `nasca verify`: the re-verification
/// outcome without writing any store or output files.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VerifyResult {
    /// Number of stored kept elements examined.
    pub checked_elements: usize,
    /// Number of stored kept elements that still verify.
    pub valid_elements: usize,
    /// Stale elements that assembly would drop (and requeue).
    pub stale: Vec<StaleCitation>,
    /// Relocated citations whose `observed:N` grade would reset to `cited`.
    pub observed_resets: Vec<ObservedReset>,
    /// Canonical task ids that would be requeued (one per affected task).
    pub requeued_tasks: Vec<String>,
    /// Requeue task row ids (`requeue:<target_key>`) that would be written.
    pub requeue_task_ids: Vec<String>,
    /// What the contract still leaves open, as `nasca report` counts it. It
    /// describes the stored workspace, so an element in [`Self::stale`] still
    /// counts as documented until `assemble` drops it.
    #[serde(default)]
    pub completeness: CompletenessSummary,
}

/// Options for [`App::assemble_with_options`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AssembleOptions {
    /// Attach `x-evidence` extensions directly in `openapi.yaml`.
    #[serde(default)]
    pub inline_evidence: bool,
    /// Fail with [`AppError::StaleCitations`] instead of warning/dropping when
    /// any stored citation no longer verifies.
    #[serde(default)]
    pub strict: bool,
    /// Output directory for `openapi.yaml` + `evidence.json`. Relative paths
    /// resolve against the repository root; `None` keeps the repository root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_dir: Option<PathBuf>,
    /// OpenAPI `info.title` override (falls back to persisted `meta.spec_title`,
    /// then the Cargo package name / repository directory name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// OpenAPI `info.version` override (falls back to persisted
    /// `meta.spec_version`, then `0.1.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
    /// OpenAPI `servers[].url` entries (non-empty overrides persisted
    /// `meta.servers_json`; each must be an absolute http/https URL).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub servers: Vec<String>,
    /// Overwrite existing `openapi.yaml`/`evidence.json` even when Nasca did
    /// not write them (no matching recorded output hash).
    #[serde(default)]
    pub force: bool,
    /// What to do with captured responses (falls back to the persisted
    /// `meta.examples_mode`; without either they are not shown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub examples: Option<ExamplesMode>,
}

/// Structured result of [`App::assemble`] / [`App::assemble_into`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssembleResult {
    /// Path of the written `openapi.yaml`.
    pub openapi_path: PathBuf,
    /// Path of the written `evidence.json` sidecar.
    pub evidence_path: PathBuf,
    /// Rendered OpenAPI 3.1.0 YAML (identical to the written file).
    pub yaml: String,
    /// Rendered evidence sidecar JSON (identical to the written file).
    pub evidence_json: String,
    /// Effective OpenAPI `info.title`.
    pub title: String,
    /// Effective OpenAPI `info.version`.
    pub api_version: String,
    /// Effective OpenAPI `servers[].url` entries (empty when omitted).
    pub servers: Vec<String>,
    /// Number of distinct OpenAPI path keys emitted.
    pub paths: usize,
    /// Number of operation fragments emitted.
    pub routes: usize,
    /// Number of schema fragments emitted.
    pub schemas: usize,
    /// Detailed emission counts.
    pub counts: AssembleCounts,
    /// Stale citations dropped during this assembly (empty when clean).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale: Vec<StaleCitation>,
    /// Observed grades reset because their citations moved (empty when clean).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observed_resets: Vec<ObservedReset>,
    /// Canonical task ids requeued during this assembly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requeued_tasks: Vec<String>,
    /// `requeue:<target_key>` task ids written during this assembly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requeue_task_ids: Vec<String>,
    /// Path-template findings (missing/undeclared/duplicate path parameters,
    /// colliding normalized templates, or an unexpressible template) whose
    /// routes were skipped during assembly and requeued. Empty when every
    /// emitted path/parameter set is valid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_findings: Vec<HygieneFinding>,
    /// `requeue:<target_key>` ids implied by [`Self::path_findings`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_requeue_task_ids: Vec<String>,
    /// What the contract still leaves open, as `nasca report` counts it after
    /// this assembly.
    #[serde(default)]
    pub completeness: CompletenessSummary,
    /// What was done with captured responses; absent when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub examples: Option<ExamplesReport>,
}

/// Re-verified workspace data for deterministic port brief generation.
///
/// `yaml` is emitted in memory solely to reuse the canonical OpenAPI emitter;
/// brief generation never reads a previously emitted `openapi.yaml` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedContract {
    /// Canonical OpenAPI YAML emitted from the effective verified fragments.
    pub yaml: String,
    /// Current git commit, or an empty string outside a git repository.
    pub commit: String,
    /// Effective shared schema fragments.
    pub schemas: Vec<SchemaFragment>,
    /// Effective route fragments.
    pub routes: Vec<RouteFragment>,
    /// Verified pointer evidence, including comment-stripped source snippets.
    pub evidence: Vec<PointerEvidence>,
}

impl App {
    /// Assemble the verified fragments into `openapi.yaml` and
    /// `evidence.json` at the repository root.
    ///
    /// See [`App::assemble_into`]; the repository root (pinned at
    /// [`App::init`]/[`App::open`]) is the default output directory.
    pub fn assemble(&self, inline_evidence: bool) -> Result<AssembleResult, AppError> {
        self.assemble_with_options(&AssembleOptions {
            inline_evidence,
            strict: false,
            ..AssembleOptions::default()
        })
    }

    /// Assemble with explicit [`AssembleOptions`] (inline evidence, strict
    /// stale-citation failure, output directory, metadata overrides, force).
    ///
    /// A relative `options.out_dir` resolves against the repository root. When
    /// omitted, outputs are written to the repository root (backward
    /// compatible default).
    pub fn assemble_with_options(
        &self,
        options: &AssembleOptions,
    ) -> Result<AssembleResult, AppError> {
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        let out_dir = match &options.out_dir {
            Some(out) if out.is_absolute() => out.clone(),
            Some(out) => repo_root.join(out),
            None => repo_root.clone(),
        };
        self.assemble_into_with_options(&out_dir, options)
    }

    /// Assemble the verified fragments into `openapi.yaml` and
    /// `evidence.json` in `out_dir`.
    ///
    /// # Re-verification against the working tree
    ///
    /// Before emission, every stored kept element is re-checked against the
    /// current source with the same citation gate rules used at submission
    /// (repo confinement, range, span cap, verbatim snippet, and the
    /// element-aware anchor over the detected adapters; description elements
    /// stay gated on their parent). The stored rows' verification provenance
    /// (`verified_commit`, `nasca_version`, `verified_at`) records when each
    /// fragment was originally verified.
    ///
    /// - An element whose citation no longer verifies is dropped from
    ///   assembly, logged in `drops`, and its canonical task is requeued via a
    ///   `requeue:<target_key>` task carrying the drop reason, pointer,
    ///   element kind, and bounded old/new source excerpts. When the stored
    ///   commit is an ancestor of `HEAD`, rows citing only files unchanged
    ///   since verification are skipped via `git diff`; any git failure or
    ///   uncommitted/untracked cited file falls back to full verification.
    /// - An element whose exact cited snippet still occurs in the same file at
    ///   a different line is relocated: its citation is updated to the new
    ///   lines and an `observed:N` grade is reset to `cited`.
    /// - With `options.strict`, any stale citation returns
    ///   [`AppError::StaleCitations`] before writing outputs or mutating the
    ///   store. Otherwise stale elements are warned about, dropped, and their
    ///   tasks requeued while the remaining valid elements assemble.
    ///
    /// The emitted `evidence.json` sidecar carries top-level
    /// `provenance: { commit, nasca_version, generated_at }` for the current
    /// working tree while stored rows retain their original verification
    /// provenance.
    ///
    /// # No fabrication
    ///
    /// Every stored `verified_fragments` row contributes the **full submitted
    /// draft** (`fragment_json`, kept for audit) and its kept-element
    /// evidence (`evidence_json`). Each draft is pruned to exactly the
    /// pointers that passed the citation gate before emission, so dropped
    /// elements can never re-enter the assembled spec through the stored
    /// draft. A route whose operation or every response was dropped is
    /// omitted entirely; a schema whose declaration was dropped is omitted
    /// entirely; a request body whose inline fields were all dropped is
    /// omitted (it no longer has a representable shape).
    ///
    /// # Partial workspaces
    ///
    /// Assembling works with partial results: schema-only workspaces emit
    /// `paths: {}` plus `components.schemas`, and route-only workspaces emit
    /// `paths` with no `components` section. An empty workspace assembles to
    /// an empty (but valid) OpenAPI 3.1.0 document.
    ///
    /// # Determinism
    ///
    /// The OpenAPI YAML and sidecar `elements` map are deterministic ([`emit`]
    /// sorts paths, methods, schemas, and sidecar keys), so repeated assembly
    /// of the same stored fragments produces byte-identical `openapi.yaml`
    /// and identical `evidence.json` except for the wall-clock
    /// `provenance.generated_at` timestamp of the assembly run.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::InvalidStoredFragment`] for an unparsable stored
    /// draft/evidence document or for a stored row whose `task_id`, `kind`,
    /// or `target_key` disagrees with the parsed fragment/evidence,
    /// [`AppError::Emit`] for emission failures (dangling `$ref` target,
    /// duplicate schema/operation, conflicting security scheme, inadmissible
    /// evidence), and [`AppError::Io`] if the output files cannot be written.
    /// `openapi.yaml` and `evidence.json` are written to sibling temporary
    /// files first and committed as a pair: existing regular-file outputs are
    /// backed up to sibling temp paths, the new files are renamed in, and any
    /// failure restores the old pair. No final files are written unless
    /// emission and both renames succeed, and temporary/backup files are
    /// cleaned up on failure.
    pub fn assemble_into(
        &self,
        out_dir: &Path,
        inline_evidence: bool,
    ) -> Result<AssembleResult, AppError> {
        self.assemble_into_with_options(
            out_dir,
            &AssembleOptions {
                inline_evidence,
                strict: false,
                ..AssembleOptions::default()
            },
        )
    }

    /// Assemble with explicit [`AssembleOptions`] into `out_dir`.
    ///
    /// Re-verification, git subprocesses, source reads, output staging, and
    /// output-pair commits all run **outside** the SQLite write lock over a
    /// snapshot of the stored rows and metadata. The `IMMEDIATE` transaction
    /// is short and database-only: it re-reads the current fragment rows and
    /// `meta`, verifies that every snapshot fingerprint (`updated_at`,
    /// `evidence_json`, and the other row fields) still matches, and applies
    /// row updates, drops, and requeues only when unchanged. On a concurrent
    /// modification it rolls back without mutating anything and retries the
    /// whole pass from a fresh snapshot; if the bounded retry budget is
    /// exhausted it returns [`AppError::ConcurrentModification`].
    ///
    /// Output temp files are staged and the backup/rename pair is committed
    /// before the short apply transaction. An output failure therefore leaves
    /// the store untouched and restores the previous pair. If the transaction
    /// fails or its commit fails, the output snapshot captured before assembly
    /// is restored (pre-existing pair bytes restored, newly created pair
    /// removed); a restore failure is appended to the returned error rather
    /// than swallowed.
    pub fn assemble_into_with_options(
        &self,
        out_dir: &Path,
        options: &AssembleOptions,
    ) -> Result<AssembleResult, AppError> {
        const MAX_ATTEMPTS: usize = 3;
        let repo_root = self
            .repo_root
            .clone()
            .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?;
        let store = self.require_store()?;
        let initial_meta = store.get_meta()?;
        // Validate metadata/overrides and the persisted server list before
        // touching outputs or the store.
        let _ = resolve_assemble_metadata(&repo_root, options, initial_meta.as_ref())?;
        let store_path = store.path().to_path_buf();
        let openapi_path = out_dir.join(OPENAPI_FILENAME);
        let evidence_path = out_dir.join(EVIDENCE_FILENAME);
        let out_dir_key = output_dir_key(out_dir);
        let output_snapshot = OutputSnapshot::capture(&openapi_path, &evidence_path)?;
        check_foreign_outputs(
            &output_snapshot,
            &out_dir_key,
            initial_meta.as_ref(),
            &openapi_path,
            &evidence_path,
            options.force,
        )?;
        let mut writer = Store::open(&store_path)?;
        let mut outputs_committed = false;
        let mut attempts = 0usize;
        loop {
            attempts += 1;
            let plan = match plan_assembly(store, &repo_root) {
                Ok(plan) => plan,
                Err(err) => {
                    return Err(restore_output_on_error(
                        err,
                        outputs_committed,
                        &output_snapshot,
                        &openapi_path,
                        &evidence_path,
                    ));
                }
            };
            #[cfg(test)]
            run_after_assembly_plan_hook();
            if options.strict && !plan.report.verify.stale.is_empty() {
                let err = AppError::StaleCitations {
                    count: plan.report.verify.stale.len(),
                    stale: plan.report.verify.stale.clone(),
                };
                return Err(restore_output_on_error(
                    err,
                    outputs_committed,
                    &output_snapshot,
                    &openapi_path,
                    &evidence_path,
                ));
            }
            let metadata =
                match resolve_assemble_metadata(&repo_root, options, plan.snapshot_meta.as_ref()) {
                    Ok(metadata) => metadata,
                    Err(err) => {
                        return Err(restore_output_on_error(
                            err,
                            outputs_committed,
                            &output_snapshot,
                            &openapi_path,
                            &evidence_path,
                        ));
                    }
                };
            let mut prepared =
                match build_assembly_outputs(&plan, options, &metadata, &repo_root, out_dir) {
                    Ok(prepared) => prepared,
                    Err(err) => {
                        return Err(restore_output_on_error(
                            err,
                            outputs_committed,
                            &output_snapshot,
                            &openapi_path,
                            &evidence_path,
                        ));
                    }
                };
            let staged =
                match stage_assembled_outputs(out_dir, &prepared.yaml, &prepared.evidence_json) {
                    Ok(staged) => staged,
                    Err(err) => {
                        return Err(restore_output_on_error(
                            err,
                            outputs_committed,
                            &output_snapshot,
                            &openapi_path,
                            &evidence_path,
                        ));
                    }
                };
            if let Err(err) =
                commit_staged_assembled_outputs(out_dir, &staged, &openapi_path, &evidence_path)
            {
                // If this was a retry, the commit helper restored the previous
                // attempt's pair; restore the original pre-assembly snapshot.
                return Err(restore_output_on_error(
                    err,
                    outputs_committed,
                    &output_snapshot,
                    &openapi_path,
                    &evidence_path,
                ));
            }
            outputs_committed = true;
            let now = format_timestamp(unix_now());
            let updated_meta = match build_updated_meta(
                &repo_root,
                plan.snapshot_meta.as_ref(),
                &metadata,
                &out_dir_key,
                &prepared.yaml,
                &prepared.evidence_json,
                &now,
            ) {
                Ok(meta) => meta,
                Err(err) => {
                    return Err(restore_output_on_error(
                        err,
                        outputs_committed,
                        &output_snapshot,
                        &openapi_path,
                        &evidence_path,
                    ));
                }
            };
            let tx_result = writer.with_transaction(|tx| {
                let outcome = apply_assembly_plan_tx(tx, &plan, &now)?;
                if outcome == ApplyAssemblyOutcome::Applied {
                    if !prepared.path_findings.is_empty() {
                        enqueue_hygiene_requeues_tx(tx, &prepared.path_findings)?;
                    }
                    tx.set_meta(&updated_meta)?;
                    let mut excerpts = None;
                    if metadata.examples == Some(ExamplesMode::Drop) {
                        tx.delete_captured_examples()?;
                        excerpts = Some(tx.delete_response_excerpts()?);
                    }
                    // Read here, so that a failure still restores the outputs.
                    return Ok(Some((
                        tx.list_tasks()?,
                        tx.list_verified_fragments()?,
                        tx.list_probe_runs()?,
                        excerpts,
                    )));
                }
                Ok(None)
            });
            match tx_result {
                Ok(Some((tasks, fragments, probe_runs, excerpts))) => {
                    // The assembly is done, so a store that is in use elsewhere
                    // is only reported.
                    let uncleared = metadata.examples == Some(ExamplesMode::Drop)
                        && writer.clear_deleted().is_err();
                    if let Some(report) = &mut prepared.examples {
                        report.excerpts = excerpts;
                        report.uncleared = uncleared;
                    }
                    let completeness =
                        derive_completeness(&tasks, &fragments, &probe_runs, Some(&updated_meta));
                    return Ok(prepared.into_result(completeness.summary()));
                }
                Ok(None) => {
                    if attempts < MAX_ATTEMPTS {
                        continue;
                    }
                    let err = AppError::ConcurrentModification {
                        attempts,
                        detail: format!(
                            "stored fragment rows or workspace metadata changed concurrently \
                             during all {attempts} assembly attempt(s); no updates were \
                             applied - retry assembly"
                        ),
                    };
                    return Err(restore_output_on_error(
                        err,
                        outputs_committed,
                        &output_snapshot,
                        &openapi_path,
                        &evidence_path,
                    ));
                }
                Err(err) => {
                    let err = AppError::from(err);
                    return Err(restore_output_on_error(
                        err,
                        outputs_committed,
                        &output_snapshot,
                        &openapi_path,
                        &evidence_path,
                    ));
                }
            }
        }
    }
}
