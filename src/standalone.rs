//! Portable verification of an assembled `openapi.yaml` + `evidence.json`
//! pair without the original workspace (issue #110).
//!
//! `nasca verify --spec openapi.yaml --evidence evidence.json --repo .`
//! re-checks everything that can be established from the two emitted files and
//! the source checkout alone: no `.nasca/state.db` is opened or required.
//!
//! # What is rechecked
//!
//! - **Sidecar structure**: the evidence document is validated against the
//!   invariants of `schemas/evidence-v1.schema.json` (required fields, format
//!   major version, `$schema` URL, pointer spelling, evidence grade grammar,
//!   citation shape and the two invariants JSON Schema cannot express:
//!   `end_line >= start_line` and the 16-line span cap). The published schema
//!   is enforced in full by the test suite (`jsonschema` is a dev-dependency
//!   only), so this is a structural mirror, not a second implementation of the
//!   schema.
//! - **Spec-to-evidence consistency**: every element the emitted OpenAPI
//!   document can express (operations, parameters, request bodies, responses,
//!   headers, inline fields, schema declarations and their property/item
//!   trees, security requirements and schemes, and the static fallback
//!   extension) must have an evidence entry, and every evidence pointer must
//!   name a real element of the document.
//! - **Citations against the working tree**: for each cited element the file
//!   must be repo-confined, the line range must exist, the span must stay
//!   within the cap, and the rule-5 anchor for the element kind derived from
//!   the pointer must match the cited span. Anchor tables come from the
//!   adapters that detect the checkout, exactly as at submission time.
//!   Because the sidecar records wire names, identifier anchors are retried
//!   under the common serde `rename_all` spellings, and an operation path may
//!   match a mounted router's non-root suffix.
//! - **Provenance**: the sidecar's recorded commit is compared with the
//!   checkout's `HEAD`.
//!
//! # What is not rechecked
//!
//! `evidence.json` intentionally omits citation snippets (only `file`,
//! `start_line`, and `end_line` are recorded), so snippet equality cannot be
//! proven. Portable verification establishes that the cited range exists and
//! that the element anchor is present in it - not that the span text is
//! unchanged since the citation was recorded. Runtime `observed:N` grades
//! cannot be reproduced without a new probe; they are reported (with their
//! recorded counts) and demoted to the citation-backed grade for this gate.
//! Claims that need stored facts absent from the sidecar (draft text, task
//! payloads, probe transcripts) are out of scope.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::adapters::AdapterRegistry;
use crate::core::bundle::member;
use crate::core::evidence::{ElementKind, Evidence, is_admissible};
use crate::core::fingerprint::{layers, long_path_item, too_many_layers};
use crate::core::fragment::{Bound, Constraint, EnumValue, ParameterLocation};
use crate::io::citation_reader::{
    AnchorLanguage, AnchorTarget, CitationReader, MAX_SPAN_LINE_DIFF, identifier_anchor_matches_in,
    operation_anchor_matches_template, parameter_anchor_matches_in,
};
use crate::io::openapi_emit::{EVIDENCE_SCHEMA_URL, EvidenceProvenance, OBSERVED_EXAMPLE};
use crate::io::pointer::{
    STATIC_FALLBACK_POINTER, append_token, enum_value_pointer, response_body_status, route_pointer,
    schema_pointer, security_scheme_pointer, unescape_token,
};
use crate::io::sha256::sha256_hex;
use crate::policy::git_head;

/// HTTP method keys recognized in an OpenAPI path item (lowercase YAML keys).
const HTTP_METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// Options for [`run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandaloneOptions {
    /// Path to the assembled OpenAPI document (`openapi.yaml`).
    pub spec: PathBuf,
    /// Path to the assembled evidence sidecar (`evidence.json`).
    pub evidence: PathBuf,
    /// Checkout the citations are verified against.
    pub repo: PathBuf,
    /// Fail on stale citations, missing or orphaned evidence pointers, and a
    /// provenance commit mismatch with `HEAD`. Without it the report is
    /// printed and only an invalid evidence document fails the command.
    pub strict: bool,
}

/// Failure reading or parsing the inputs of a standalone verification.
#[derive(Debug)]
pub enum StandaloneError {
    /// Reading a file or the repository root failed.
    Io {
        /// Path that failed.
        path: PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
    /// `openapi.yaml` is not valid YAML.
    SpecYaml {
        /// Spec path.
        path: PathBuf,
        /// Parser message.
        message: String,
    },
    /// `evidence.json` is not valid JSON.
    EvidenceJson {
        /// Evidence path.
        path: PathBuf,
        /// Parser message.
        message: String,
    },
    /// The repository root cannot be used for citation confinement.
    RepoRoot {
        /// Repository root.
        path: PathBuf,
        /// Why it is unusable.
        message: String,
    },
}

impl fmt::Display for StandaloneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Self::SpecYaml { path, message } => {
                write!(f, "invalid OpenAPI YAML at {}: {message}", path.display())
            }
            Self::EvidenceJson { path, message } => {
                write!(f, "invalid evidence.json at {}: {message}", path.display())
            }
            Self::RepoRoot { path, message } => {
                write!(f, "invalid repository root {}: {message}", path.display())
            }
        }
    }
}

impl std::error::Error for StandaloneError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Citation recorded in `evidence.json`: no snippet, by contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceCitation {
    /// Repository-relative cited file.
    pub file: String,
    /// First cited line (1-based, inclusive).
    pub start_line: u32,
    /// Last cited line (1-based, inclusive).
    pub end_line: u32,
}

/// One verified element recorded in `evidence.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceElement {
    /// Evidence grade spelling (`inferred`, `cited`, `static`, `observed:N`).
    pub evidence: String,
    /// Citation provenance, when the element carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<EvidenceCitation>,
    /// Declared dependencies beyond the citation (issue #103): extra source
    /// spans the element's claim relies on. Empty for sidecars written before
    /// dependencies were tracked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<crate::core::dependency::Dependency>,
}

/// Provenance comparison between the sidecar and the checkout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandaloneProvenance {
    /// Commit recorded in `evidence.json` (empty commits become `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_commit: Option<String>,
    /// `HEAD` of the checkout, when it is a git repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Whether the recorded commit equals `HEAD`; `None` when either side is
    /// unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches_head: Option<bool>,
    /// Nasca version that assembled the sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nasca_version: Option<String>,
    /// Assembly timestamp recorded in the sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at: Option<String>,
}

/// One cited element that no longer verifies against the working tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandaloneStale {
    /// Canonical RFC 6901 pointer.
    pub pointer: String,
    /// Element kind derived from the pointer (`operation`, `parameter`,
    /// `schemaProperty`, ...).
    pub element_kind: String,
    /// Recorded evidence grade.
    pub evidence: String,
    /// Failure reason: a [`crate::core::citation::DropReason`] spelling
    /// (`fileMissing`, `rangeInvalid`, `spanTooWide`, `anchorMismatch`), or
    /// `missingCitation` / `inadmissibleEvidence`.
    pub reason: String,
    /// Human-readable detail for the first failing rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Recorded citation, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<EvidenceCitation>,
}

/// One runtime observation the standalone gate cannot reproduce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandaloneObservedReset {
    /// Canonical RFC 6901 pointer.
    pub pointer: String,
    /// Element kind derived from the pointer.
    pub element_kind: String,
    /// Recorded grade (for example `observed:12`).
    pub previous_evidence: String,
    /// Grade retained by this gate when the citation still verifies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_evidence: Option<String>,
    /// Why the observation was not reproduced: `probeNotReproduced`,
    /// `staleCitation`, or `missingCitation`.
    pub reason: String,
}

/// Result of one standalone verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandaloneReport {
    /// Always `standalone` (distinguishes this report from the workspace
    /// [`crate::app::VerifyResult`]).
    pub mode: String,
    /// OpenAPI document path as given.
    pub spec: PathBuf,
    /// Evidence sidecar path as given.
    pub evidence: PathBuf,
    /// Checkout the citations were verified against.
    pub repo: PathBuf,
    /// Whether `--strict` was requested.
    pub strict: bool,
    /// SHA-256 of the OpenAPI document bytes.
    pub spec_sha256: String,
    /// SHA-256 of the evidence sidecar bytes.
    pub evidence_sha256: String,
    /// Recorded commit versus checkout `HEAD`.
    pub provenance: StandaloneProvenance,
    /// Evidence entries examined.
    pub checked: usize,
    /// Entries that are neither stale nor orphaned.
    pub valid: usize,
    /// Cited elements that no longer verify.
    pub stale: Vec<StandaloneStale>,
    /// Spec elements with no evidence entry.
    pub missing_evidence: Vec<String>,
    /// Evidence entries that name no element of the spec.
    pub orphan_evidence: Vec<String>,
    /// Runtime observations that were reported and demoted.
    pub observed_resets: Vec<StandaloneObservedReset>,
    /// Structural problems in the sidecar (mirroring the published schema).
    pub evidence_errors: Vec<String>,
    /// Process exit code this report implies.
    pub exit_code: i32,
}

impl StandaloneReport {
    /// Whether every checked claim passed and no problem was reported.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.exit_code == 0
    }

    /// Whether the report lists any stale claim, coverage problem, or
    /// structural evidence error (regardless of the exit code).
    #[must_use]
    pub fn has_findings(&self) -> bool {
        !self.stale.is_empty()
            || !self.missing_evidence.is_empty()
            || !self.orphan_evidence.is_empty()
            || !self.evidence_errors.is_empty()
    }
}

/// Verify an assembled spec/evidence pair against a checkout without opening
/// a workspace.
///
/// The report is returned for both pass and fail outcomes; `Err` is reserved
/// for inputs that cannot be read or parsed at all (a structurally invalid
/// sidecar is reported in [`StandaloneReport::evidence_errors`] instead).
///
/// # Errors
///
/// Returns [`StandaloneError`] when a file cannot be read, the spec is not
/// YAML, the evidence sidecar is not JSON, or the checkout cannot be used as
/// the citation root.
pub fn run(options: &StandaloneOptions) -> Result<StandaloneReport, StandaloneError> {
    let spec_bytes = fs::read(&options.spec).map_err(|source| StandaloneError::Io {
        path: options.spec.clone(),
        source,
    })?;
    let evidence_bytes = fs::read(&options.evidence).map_err(|source| StandaloneError::Io {
        path: options.evidence.clone(),
        source,
    })?;

    let spec_text = String::from_utf8_lossy(&spec_bytes);
    let spec: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&spec_text).map_err(|err| StandaloneError::SpecYaml {
            path: options.spec.clone(),
            message: err.to_string(),
        })?;

    let parsed = parse_evidence(&evidence_bytes, &options.evidence)?;

    let walk = walk_spec(&spec);
    if let Some(path) = &walk.too_long {
        return Err(StandaloneError::SpecYaml {
            path: options.spec.clone(),
            message: long_path_item(path),
        });
    }

    let head = {
        let head = git_head(&options.repo);
        (!head.is_empty()).then_some(head)
    };
    let recorded_commit = parsed
        .provenance
        .as_ref()
        .map(|provenance| provenance.commit.clone())
        .filter(|commit| !commit.is_empty());
    let matches_head = match (&recorded_commit, &head) {
        (Some(recorded), Some(head)) => Some(recorded == head),
        _ => None,
    };
    let provenance = StandaloneProvenance {
        recorded_commit,
        head,
        matches_head,
        nasca_version: parsed
            .provenance
            .as_ref()
            .map(|provenance| provenance.nasca_version.clone()),
        generated_at: parsed
            .provenance
            .as_ref()
            .map(|provenance| provenance.generated_at.clone()),
    };

    let mut report = StandaloneReport {
        mode: "standalone".to_owned(),
        spec: options.spec.clone(),
        evidence: options.evidence.clone(),
        repo: options.repo.clone(),
        strict: options.strict,
        spec_sha256: sha256_hex(&spec_bytes),
        evidence_sha256: sha256_hex(&evidence_bytes),
        provenance,
        checked: 0,
        valid: 0,
        stale: Vec::new(),
        missing_evidence: Vec::new(),
        orphan_evidence: Vec::new(),
        observed_resets: Vec::new(),
        evidence_errors: parsed.all_errors(),
        exit_code: 0,
    };

    if parsed.fatal {
        report.exit_code = 1;
        return Ok(report);
    }

    // Spec-to-evidence consistency. Raw pointer keys count as present even
    // when their entry failed validation (that error is reported separately).
    report.missing_evidence = walk
        .required
        .keys()
        .filter(|pointer| !parsed.present.contains(*pointer))
        .cloned()
        .collect();
    report.orphan_evidence = parsed
        .elements
        .keys()
        .filter(|pointer| !walk.allowed.contains_key(*pointer))
        .cloned()
        .collect();
    let orphans: BTreeSet<&String> = report.orphan_evidence.iter().collect();

    // Citation re-verification against the checkout.
    let reader = CitationReader::new(&options.repo).map_err(|err| StandaloneError::RepoRoot {
        path: options.repo.clone(),
        message: err.to_string(),
    })?;
    let registry = AdapterRegistry::with_builtin_adapters();
    let combined_rules = registry.detected_anchor_rules(&options.repo);
    let rules = combined_rules.rules();

    for (pointer, element) in &parsed.elements {
        report.checked += 1;
        let spec_element = walk
            .allowed
            .get(pointer)
            .cloned()
            .or_else(|| element_from_pointer(pointer));
        let (label, gate_kind, target) = match &spec_element {
            Some(element) => (
                element.label.to_owned(),
                element.gate_kind,
                element.target.clone(),
            ),
            None => (
                "unknown".to_owned(),
                ElementKind::RequestField,
                identifier_target_from_pointer(pointer),
            ),
        };
        let grade = parse_grade(&element.evidence);
        let mut stale: Option<StandaloneStale> = None;

        if let Some(grade) = grade
            && !is_admissible(gate_kind, grade)
        {
            stale = Some(StandaloneStale {
                pointer: pointer.clone(),
                element_kind: label.clone(),
                evidence: element.evidence.clone(),
                reason: "inadmissibleEvidence".to_owned(),
                detail: Some(format!(
                    "{} evidence is inadmissible for {label}",
                    element.evidence
                )),
                citation: element.citation.clone(),
            });
        }

        if stale.is_none() {
            match &element.citation {
                Some(citation) => {
                    let source = crate::core::fragment::Citation {
                        file: citation.file.clone(),
                        start_line: citation.start_line,
                        end_line: citation.end_line,
                        snippet: String::new(),
                    };
                    let check = match &target {
                        Some(AnchorTarget::Operation { method, path }) => {
                            let predicate = |text: &str, language: AnchorLanguage| {
                                operation_anchor_matches_template(text, method, path, language)
                            };
                            reader.verify_operation_citation_without_snippet(
                                &source,
                                method,
                                path,
                                Some(&predicate),
                            )
                        }
                        _ => {
                            let predicate = |text: &str, language: AnchorLanguage| match &target {
                                Some(target @ AnchorTarget::Identifier(name)) => {
                                    rules.matches_in(gate_kind, target, text, language)
                                        || identifier_anchor_with_case_spellings(
                                            text, name, language,
                                        )
                                }
                                Some(AnchorTarget::Parameter { name, location }) => {
                                    let plain = AnchorTarget::identifier(name);
                                    let identifier = rules
                                        .matches_in(gate_kind, &plain, text, language)
                                        || identifier_anchor_with_case_spellings(
                                            text, name, language,
                                        );
                                    parameter_anchor_matches_in(
                                        text, name, *location, identifier, language,
                                    )
                                }
                                Some(target) => {
                                    let constraint = reader.constraint_text(&source, target);
                                    let text = constraint.as_deref().unwrap_or(text);
                                    rules.matches_in(gate_kind, target, text, language)
                                }
                                None => true,
                            };
                            reader.verify_citation_without_snippet(&source, Some(&predicate))
                        }
                    };
                    if let Some(reason) = check.drop_reason() {
                        stale = Some(StandaloneStale {
                            pointer: pointer.clone(),
                            element_kind: label.clone(),
                            evidence: element.evidence.clone(),
                            reason: reason.as_str().to_owned(),
                            detail: check.failure.as_ref().map(ToString::to_string),
                            citation: Some(citation.clone()),
                        });
                    }
                }
                None => {
                    if element.evidence != "inferred" {
                        stale = Some(StandaloneStale {
                            pointer: pointer.clone(),
                            element_kind: label.clone(),
                            evidence: element.evidence.clone(),
                            reason: "missingCitation".to_owned(),
                            detail: Some(
                                "non-inferred evidence without a citation cannot be re-verified"
                                    .to_owned(),
                            ),
                            citation: None,
                        });
                    }
                }
            }
        }

        // Declared dependencies must still exist at their recorded spans: an
        // element's own citation can verify while a shared type, handler, or
        // module it relies on moved or vanished (issue #103).
        if stale.is_none() {
            let repo_root = reader.repo_root();
            for dependency in &element.depends_on {
                // Resolve symlinks before reading and require the target to
                // stay under the canonical checkout: a sidecar path must not
                // escape the repository (review L6).
                let problem = match fs::canonicalize(repo_root.join(&dependency.file)) {
                    Ok(resolved) if !resolved.starts_with(repo_root) => {
                        Some(format!("{} escapes the repository", dependency.file))
                    }
                    Ok(resolved) if !resolved.is_file() => {
                        Some(format!("{} is not a regular file", dependency.file))
                    }
                    Ok(resolved) => match dependency.span() {
                        Some((start, end)) => {
                            let lines = fs::read_to_string(&resolved)
                                .map(|text| text.lines().count() as u32)
                                .unwrap_or(0);
                            if start < 1 || end < start || start > lines || end > lines {
                                Some(format!(
                                    "{}:{start}-{end} is outside the file",
                                    dependency.file
                                ))
                            } else {
                                None
                            }
                        }
                        None => None,
                    },
                    Err(_) => Some(format!("{} is missing", dependency.file)),
                };
                if let Some(detail) = problem {
                    stale = Some(StandaloneStale {
                        pointer: pointer.clone(),
                        element_kind: label.clone(),
                        evidence: element.evidence.clone(),
                        reason: "dependencyStale".to_owned(),
                        detail: Some(detail),
                        citation: element.citation.clone(),
                    });
                    break;
                }
            }
        }

        if let Some(Evidence::Observed(_)) = grade {
            let (new_evidence, reason) = match (&stale, &element.citation) {
                (Some(_), _) => (None, "staleCitation"),
                (None, Some(_)) => (Some("cited".to_owned()), "probeNotReproduced"),
                (None, None) => (None, "missingCitation"),
            };
            report.observed_resets.push(StandaloneObservedReset {
                pointer: pointer.clone(),
                element_kind: label.clone(),
                previous_evidence: element.evidence.clone(),
                new_evidence,
                reason: reason.to_owned(),
            });
        }

        if let Some(stale) = stale {
            report.stale.push(stale);
        }
    }

    let problem_pointers: BTreeSet<&String> = report
        .stale
        .iter()
        .map(|stale| &stale.pointer)
        .chain(orphans)
        .collect();
    report.valid = report.checked.saturating_sub(problem_pointers.len());

    // A captured example and its record belong together. Without any record the
    // examples of the contract are somebody's own, which claim nothing.
    if let Some(recorded) = &parsed.examples {
        let missing = walk.examples.difference(recorded).cloned();
        report.missing_evidence.extend(missing);
        let orphans = recorded.difference(&walk.examples).cloned();
        report.orphan_evidence.extend(orphans);
    }

    let hard_failure = !report.evidence_errors.is_empty();
    let strict_failure = options.strict
        && (!report.stale.is_empty()
            || !report.missing_evidence.is_empty()
            || !report.orphan_evidence.is_empty()
            || report.provenance.matches_head == Some(false));
    report.exit_code = i32::from(hard_failure || strict_failure);
    Ok(report)
}

// ---------------------------------------------------------------------------
// Evidence document parsing and structural validation
// ---------------------------------------------------------------------------

struct ParsedEvidence {
    provenance: Option<EvidenceProvenance>,
    elements: BTreeMap<String, EvidenceElement>,
    /// Every pointer key present in the raw document, including entries that
    /// failed structural validation (so coverage does not report them as
    /// missing on top of their validation error).
    present: BTreeSet<String>,
    /// The pointers of the recorded examples, when the document has a list.
    examples: Option<BTreeSet<String>>,
    /// Problems of the document itself.
    errors: Vec<String>,
    /// Problems of each malformed entry.
    malformed: BTreeMap<String, Vec<String>>,
    /// A root-level problem means nothing else in the document can be
    /// trusted; element-level problems are reported and the rest kept.
    fatal: bool,
}

impl ParsedEvidence {
    fn all_errors(&self) -> Vec<String> {
        self.errors
            .iter()
            .chain(self.malformed.values().flatten())
            .cloned()
            .collect()
    }
}

/// The structural problems of a sidecar, which need no source to find.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SidecarProblems {
    /// Problems of the document itself.
    pub(crate) document: Vec<String>,
    /// Problems of each malformed entry, by its key.
    pub(crate) entries: BTreeMap<String, Vec<String>>,
}

/// Check a sidecar against the rules of the published schema.
pub(crate) fn sidecar_problems(value: &serde_json::Value) -> SidecarProblems {
    let parsed = validate_evidence(value);
    SidecarProblems {
        document: parsed.errors,
        entries: parsed.malformed,
    }
}

fn parse_evidence(bytes: &[u8], path: &Path) -> Result<ParsedEvidence, StandaloneError> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|err| StandaloneError::EvidenceJson {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?;
    Ok(validate_evidence(&value))
}

/// A structurally valid evidence sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sidecar {
    /// Recorded provenance, when present.
    pub(crate) provenance: Option<EvidenceProvenance>,
    /// Entries by canonical pointer.
    pub(crate) elements: BTreeMap<String, EvidenceElement>,
}

/// Parse a sidecar. The inner error lists every structural problem.
pub(crate) fn load_sidecar(
    bytes: &[u8],
    path: &Path,
) -> Result<Result<Sidecar, Vec<String>>, StandaloneError> {
    let parsed = parse_evidence(bytes, path)?;
    let errors = parsed.all_errors();
    Ok(if errors.is_empty() {
        Ok(Sidecar {
            provenance: parsed.provenance,
            elements: parsed.elements,
        })
    } else {
        Err(errors)
    })
}

fn validate_evidence(value: &serde_json::Value) -> ParsedEvidence {
    let mut parsed = ParsedEvidence {
        provenance: None,
        elements: BTreeMap::new(),
        present: BTreeSet::new(),
        examples: None,
        errors: Vec::new(),
        malformed: BTreeMap::new(),
        fatal: false,
    };
    let Some(root) = value.as_object() else {
        parsed
            .errors
            .push("evidence.json root must be an object".to_owned());
        parsed.fatal = true;
        return parsed;
    };

    const ROOT_KEYS: [&str; 6] = [
        "openapi",
        "format_version",
        "$schema",
        "provenance",
        "elements",
        "examples",
    ];
    for key in root.keys() {
        if !ROOT_KEYS.contains(&key.as_str()) {
            parsed.errors.push(format!("unknown root property {key:?}"));
        }
    }
    match root.get("openapi") {
        Some(serde_json::Value::String(openapi)) if openapi == "3.1.0" => {}
        Some(serde_json::Value::String(openapi)) => {
            parsed
                .errors
                .push(format!("openapi must be \"3.1.0\", got {openapi:?}"));
            parsed.fatal = true;
        }
        _ => {
            parsed.errors.push("openapi is required".to_owned());
            parsed.fatal = true;
        }
    }
    match root
        .get("format_version")
        .and_then(serde_json::Value::as_str)
    {
        Some(version) if valid_format_version(version) => {
            if !version.starts_with("1.") {
                parsed.errors.push(format!(
                    "unsupported evidence format_version {version:?}: this build reads 1.x"
                ));
                parsed.fatal = true;
            }
        }
        Some(version) => {
            parsed.errors.push(format!(
                "format_version {version:?} does not match MAJOR.MINOR"
            ));
            parsed.fatal = true;
        }
        None => {
            parsed.errors.push("format_version is required".to_owned());
            parsed.fatal = true;
        }
    }
    match root.get("$schema").and_then(serde_json::Value::as_str) {
        Some(url) if url == EVIDENCE_SCHEMA_URL => {}
        Some(url) => {
            parsed.errors.push(format!(
                "$schema must be {EVIDENCE_SCHEMA_URL:?}, got {url:?}"
            ));
            parsed.fatal = true;
        }
        None => {
            parsed.errors.push("$schema is required".to_owned());
            parsed.fatal = true;
        }
    }

    if let Some(provenance) = root.get("provenance") {
        parsed.provenance = validate_provenance(provenance, &mut parsed.errors);
    }

    match root.get("elements") {
        Some(serde_json::Value::Object(elements)) => {
            for (pointer, entry) in elements {
                parsed.present.insert(pointer.clone());
                match validate_element(pointer, entry) {
                    Ok(element) => {
                        parsed.elements.insert(pointer.clone(), element);
                    }
                    Err(errors) => {
                        parsed.malformed.insert(pointer.clone(), errors);
                    }
                }
            }
        }
        Some(_) => {
            parsed.errors.push("elements must be an object".to_owned());
            parsed.fatal = true;
        }
        None => {
            parsed.errors.push("elements is required".to_owned());
            parsed.fatal = true;
        }
    }
    if let Some(examples) = root.get("examples") {
        parsed.examples = Some(validate_examples(examples, &mut parsed.errors));
    }
    parsed
}

/// The pointers of the captured examples that a sidecar has a record of
/// (issue #148).
fn validate_examples(value: &serde_json::Value, errors: &mut Vec<String>) -> BTreeSet<String> {
    let mut pointers = BTreeSet::new();
    let Some(examples) = value.as_array() else {
        errors.push("examples must be an array".to_owned());
        return pointers;
    };
    for (index, example) in examples.iter().enumerate() {
        let at = format!("examples[{index}]");
        let Some(object) = example.as_object() else {
            errors.push(format!("{at} must be an object"));
            continue;
        };
        const KEYS: [&str; 6] = [
            "pointer",
            "step",
            "run",
            "captured_at",
            "evidence",
            "hidden",
        ];
        for key in object.keys() {
            if !KEYS.contains(&key.as_str()) {
                errors.push(format!("{at} has unknown property {key:?}"));
            }
        }
        let text = |key: &str| object.get(key).and_then(serde_json::Value::as_str);
        if text("evidence") != Some(OBSERVED_EXAMPLE) {
            errors.push(format!("{at}.evidence must be {OBSERVED_EXAMPLE:?}"));
        }
        if !text("captured_at").is_some_and(valid_timestamp) {
            errors.push(format!("{at}.captured_at must be YYYY-MM-DDTHH:MM:SSZ"));
        }
        if !object
            .get("run")
            .and_then(serde_json::Value::as_i64)
            .is_some_and(|run| run >= 1)
        {
            errors.push(format!("{at}.run must be an integer of at least 1"));
        }
        if let Some(hidden) = object.get("hidden")
            && let Err(err) =
                serde_json::from_value::<Vec<crate::examples::HiddenValue>>(hidden.clone())
        {
            errors.push(format!("{at}.hidden: {err}"));
        }
        let pointer = text("pointer").filter(|pointer| valid_evidence_pointer(pointer));
        let step = text("step").filter(|step| !step.is_empty());
        match (pointer, step) {
            (Some(pointer), Some(step)) => {
                if !pointers.insert(example_pointer(pointer, step)) {
                    errors.push(format!("{at} is a second record of the same example"));
                }
            }
            _ => errors.push(format!(
                "{at} needs the canonical pointer of a response and the name of a step"
            )),
        }
    }
    pointers
}

/// The pointer of an example of a response.
fn example_pointer(response: &str, name: &str) -> String {
    append_token(&append_token(response, "examples"), name)
}

fn validate_provenance(
    value: &serde_json::Value,
    errors: &mut Vec<String>,
) -> Option<EvidenceProvenance> {
    let Some(object) = value.as_object() else {
        errors.push("provenance must be an object".to_owned());
        return None;
    };
    const PROVENANCE_KEYS: [&str; 3] = ["commit", "nasca_version", "generated_at"];
    for key in object.keys() {
        if !PROVENANCE_KEYS.contains(&key.as_str()) {
            errors.push(format!("unknown provenance property {key:?}"));
        }
    }
    let commit = object.get("commit").and_then(serde_json::Value::as_str);
    let nasca_version = object
        .get("nasca_version")
        .and_then(serde_json::Value::as_str);
    let generated_at = object
        .get("generated_at")
        .and_then(serde_json::Value::as_str);
    match commit {
        Some(commit) if valid_commit(commit) => {}
        Some(commit) => errors.push(format!(
            "provenance.commit {commit:?} must be empty or 40/64 lowercase hex"
        )),
        None => errors.push("provenance.commit is required".to_owned()),
    }
    match nasca_version {
        Some(version) if valid_semver(version) => {}
        Some(version) => {
            errors.push(format!(
                "provenance.nasca_version {version:?} is not SemVer"
            ));
        }
        None => errors.push("provenance.nasca_version is required".to_owned()),
    }
    match generated_at {
        Some(timestamp) if valid_timestamp(timestamp) => {}
        Some(timestamp) => errors.push(format!(
            "provenance.generated_at {timestamp:?} must be YYYY-MM-DDTHH:MM:SSZ"
        )),
        None => errors.push("provenance.generated_at is required".to_owned()),
    }
    Some(EvidenceProvenance {
        commit: commit.unwrap_or_default().to_owned(),
        nasca_version: nasca_version.unwrap_or_default().to_owned(),
        generated_at: generated_at.unwrap_or_default().to_owned(),
    })
}

fn validate_element(
    pointer: &str,
    value: &serde_json::Value,
) -> Result<EvidenceElement, Vec<String>> {
    let mut errors = Vec::new();
    if !valid_evidence_pointer(pointer) {
        errors.push(format!(
            "elements key {pointer:?} is not a canonical RFC 6901 pointer under \
             /paths, /components/schemas, /components/securitySchemes or /x-static-fallback"
        ));
    }
    let Some(object) = value.as_object() else {
        errors.push(format!("elements[{pointer:?}] must be an object"));
        return Err(errors);
    };
    for key in object.keys() {
        if key != "evidence" && key != "citation" && key != "depends_on" {
            errors.push(format!(
                "elements[{pointer:?}] has unknown property {key:?}"
            ));
        }
    }
    let evidence = match object.get("evidence").and_then(serde_json::Value::as_str) {
        Some(evidence) if parse_grade(evidence).is_some() => evidence.to_owned(),
        Some(evidence) => {
            errors.push(format!(
                "elements[{pointer:?}].evidence {evidence:?} is not one of \
                 inferred, cited, static, observed:N (N >= 1)"
            ));
            String::new()
        }
        None => {
            errors.push(format!("elements[{pointer:?}].evidence is required"));
            String::new()
        }
    };
    let citation = match object.get("citation") {
        Some(citation) => match validate_citation(pointer, citation) {
            Ok(citation) => Some(citation),
            Err(citation_errors) => {
                errors.extend(citation_errors);
                None
            }
        },
        None => None,
    };
    let depends_on = match object.get("depends_on") {
        Some(dependencies) => match validate_dependencies(pointer, dependencies) {
            Ok(dependencies) => dependencies,
            Err(dependency_errors) => {
                errors.extend(dependency_errors);
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    if errors.is_empty() {
        Ok(EvidenceElement {
            evidence,
            citation,
            depends_on,
        })
    } else {
        Err(errors)
    }
}

/// Validate the `depends_on` array of one evidence element (issue #103).
fn validate_dependencies(
    pointer: &str,
    value: &serde_json::Value,
) -> Result<Vec<crate::core::dependency::Dependency>, Vec<String>> {
    use crate::core::dependency::{Dependency, DependencyKind};

    let Some(items) = value.as_array() else {
        return Err(vec![format!(
            "elements[{pointer:?}].depends_on must be an array"
        )]);
    };
    let mut errors = Vec::new();
    let mut dependencies = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let at = format!("elements[{pointer:?}].depends_on[{index}]");
        let Some(object) = item.as_object() else {
            errors.push(format!("{at} must be an object"));
            continue;
        };
        for key in object.keys() {
            if !["file", "start_line", "end_line", "kind", "name"].contains(&key.as_str()) {
                errors.push(format!("{at} has unknown property {key:?}"));
            }
        }
        match object.get("kind").and_then(serde_json::Value::as_str) {
            Some(kind) if DependencyKind::parse(kind).is_some() => {}
            Some(kind) => errors.push(format!("{at}.kind {kind:?} is not a dependency kind")),
            None => errors.push(format!("{at}.kind is required")),
        }
        match serde_json::from_value::<Dependency>(item.clone()) {
            Ok(dependency) if !dependency.is_valid() => errors.push(format!(
                "{at} has an invalid file/range ({}:{:?}-{:?})",
                dependency.file, dependency.start_line, dependency.end_line
            )),
            // The checkout is the trust boundary: a sidecar may only name
            // relative, non-escaping paths.
            Ok(dependency)
                if Path::new(&dependency.file).is_absolute()
                    || Path::new(&dependency.file)
                        .components()
                        .any(|component| !matches!(component, std::path::Component::Normal(_))) =>
            {
                errors.push(format!(
                    "{at}.file {:?} must be a relative path without parent traversal",
                    dependency.file
                ));
            }
            Ok(dependency) => dependencies.push(dependency),
            Err(err) => errors.push(format!("{at}: {err}")),
        }
    }
    if errors.is_empty() {
        Ok(dependencies)
    } else {
        Err(errors)
    }
}

fn validate_citation(
    pointer: &str,
    value: &serde_json::Value,
) -> Result<EvidenceCitation, Vec<String>> {
    let mut errors = Vec::new();
    let Some(object) = value.as_object() else {
        return Err(vec![format!(
            "elements[{pointer:?}].citation must be an object"
        )]);
    };
    for key in object.keys() {
        if !["file", "start_line", "end_line"].contains(&key.as_str()) {
            errors.push(format!(
                "elements[{pointer:?}].citation has unknown property {key:?}"
            ));
        }
    }
    let file = object.get("file").and_then(serde_json::Value::as_str);
    match file {
        Some(file) if !file.is_empty() => {}
        Some(_) => errors.push(format!(
            "elements[{pointer:?}].citation.file must not be empty"
        )),
        None => errors.push(format!("elements[{pointer:?}].citation.file is required")),
    }
    if let Some(file) = file.filter(|file| !file.is_empty()) {
        // Mirror the dependency-path check: a citation is resolved under the
        // checkout, so an absolute or traversing path would escape it (and
        // would become an absolute/escaping SARIF artifactLocation).
        let path = Path::new(file);
        if path.is_absolute()
            || path
                .components()
                .any(|component| !matches!(component, std::path::Component::Normal(_)))
        {
            errors.push(format!(
                "elements[{pointer:?}].citation.file {file:?} must be a relative path without parent traversal"
            ));
        }
    }
    let start = object.get("start_line").and_then(serde_json::Value::as_u64);
    let end = object.get("end_line").and_then(serde_json::Value::as_u64);
    match start {
        Some(start) if start >= 1 && start <= u64::from(u32::MAX) => {}
        Some(start) => errors.push(format!(
            "elements[{pointer:?}].citation.start_line {start} must be >= 1 and fit in u32"
        )),
        None => errors.push(format!(
            "elements[{pointer:?}].citation.start_line is required"
        )),
    }
    match (start, end) {
        (Some(start), Some(end)) if end >= start => {
            if end - start > u64::from(MAX_SPAN_LINE_DIFF) {
                errors.push(format!(
                    "elements[{pointer:?}].citation spans {} lines; the cap is {} lines of \
                     difference",
                    end - start,
                    MAX_SPAN_LINE_DIFF
                ));
            }
        }
        (Some(start), Some(end)) => errors.push(format!(
            "elements[{pointer:?}].citation.end_line {end} is before start_line {start}"
        )),
        (_, None) => errors.push(format!(
            "elements[{pointer:?}].citation.end_line is required"
        )),
        (None, Some(_)) => {}
    }
    if errors.is_empty() {
        Ok(EvidenceCitation {
            file: file.unwrap_or_default().to_owned(),
            start_line: u32::try_from(start.unwrap_or(1)).unwrap_or(u32::MAX),
            end_line: u32::try_from(end.unwrap_or(1)).unwrap_or(u32::MAX),
        })
    } else {
        Err(errors)
    }
}

fn valid_format_version(version: &str) -> bool {
    let Some((major, minor)) = version.split_once('.') else {
        return false;
    };
    !major.is_empty()
        && !minor.is_empty()
        && major.bytes().all(|byte| byte.is_ascii_digit())
        && minor.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_commit(commit: &str) -> bool {
    commit.is_empty()
        || ((commit.len() == 40 || commit.len() == 64)
            && commit
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
}

fn valid_semver(version: &str) -> bool {
    let core_end = version.find(['-', '+']).unwrap_or(version.len());
    let (core, rest) = version.split_at(core_end);
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3
        || !parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    let tail = &rest[1..];
    !tail.is_empty()
        && tail
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '+'))
}

fn valid_timestamp(timestamp: &str) -> bool {
    let bytes = timestamp.as_bytes();
    bytes.len() == 20
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[19] == b'Z'
        && bytes.iter().enumerate().all(|(index, byte)| {
            matches!(index, 4 | 7 | 10 | 13 | 16 | 19) || byte.is_ascii_digit()
        })
}

fn valid_evidence_pointer(pointer: &str) -> bool {
    const PREFIXES: [&str; 4] = [
        "/components/schemas",
        "/components/securitySchemes",
        "/paths",
        "/x-static-fallback",
    ];
    if !PREFIXES
        .iter()
        .any(|prefix| pointer == *prefix || pointer.starts_with(&format!("{prefix}/")))
    {
        return false;
    }
    pointer
        .strip_prefix('/')
        .is_none_or(|rest| rest.split('/').all(valid_pointer_token))
}

fn valid_pointer_token(token: &str) -> bool {
    !token.is_empty() && {
        let mut chars = token.chars();
        while let Some(ch) = chars.next() {
            if ch == '~' {
                if !matches!(chars.next(), Some('0' | '1')) {
                    return false;
                }
            } else if ch == '/' {
                return false;
            }
        }
        true
    }
}

fn parse_grade(value: &str) -> Option<Evidence> {
    match value {
        "inferred" => Some(Evidence::Inferred),
        "cited" => Some(Evidence::Cited),
        "static" => Some(Evidence::Static),
        _ => value
            .strip_prefix("observed:")
            .and_then(|count| {
                if count.is_empty()
                    || count.starts_with('0')
                    || !count.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return None;
                }
                count.parse::<u32>().ok()
            })
            .filter(|count| *count >= 1)
            .map(Evidence::Observed),
    }
}

// ---------------------------------------------------------------------------
// OpenAPI walk: the element set the emitted document expresses
// ---------------------------------------------------------------------------

/// One element an OpenAPI document expresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContractElement {
    /// Canonical pointer.
    pub(crate) pointer: String,
    /// Element kind (`operation`, `parameter`, `schemaProperty`, ...).
    pub(crate) kind: &'static str,
    /// Whether it must have evidence.
    pub(crate) required: bool,
}

/// Every element of an OpenAPI document that can have evidence, by pointer.
pub(crate) fn contract_elements(spec: &serde_yaml_ng::Value) -> Vec<ContractElement> {
    let walk = walk_spec(spec);
    walk.allowed
        .into_iter()
        .map(|(pointer, element)| ContractElement {
            required: walk.required.contains_key(&pointer),
            kind: element.label,
            pointer,
        })
        .collect()
}

/// Whether a contract's elements are supported by an evidence sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContractEvidence {
    /// Structural elements that need evidence, as sorted canonical pointers.
    pub required: Vec<String>,
    /// Required elements with an admissible entry that carries its citation.
    pub covered: Vec<String>,
}

/// Compare the elements of an OpenAPI document with an evidence sidecar.
///
/// `lookup` returns an entry's grade spelling and whether it has a citation.
/// Summaries and descriptions are left out: they are prose, which the port
/// gate ignores. Citations are not read here; [`run`] does that.
#[must_use]
pub fn contract_evidence<'a>(
    spec: &serde_yaml_ng::Value,
    lookup: impl Fn(&str) -> Option<(&'a str, bool)>,
) -> ContractEvidence {
    let mut result = ContractEvidence::default();
    for (pointer, element) in walk_spec(spec).required {
        if element.gate_kind == ElementKind::Description {
            continue;
        }
        let supported = lookup(&pointer).is_some_and(|(grade, cited)| {
            parse_grade(grade).is_some_and(|parsed| {
                is_admissible(element.gate_kind, parsed) && (cited || parsed == Evidence::Inferred)
            })
        });
        if supported {
            result.covered.push(pointer.clone());
        }
        result.required.push(pointer);
    }
    result
}

/// One element discovered in the emitted OpenAPI document.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SpecElement {
    /// Report label (`operation`, `parameter`, `schemaProperty`, ...).
    label: &'static str,
    /// Element kind used by the citation gate.
    gate_kind: ElementKind,
    /// Anchor the cited span must contain; `None` checks the range only.
    target: Option<AnchorTarget>,
}

#[derive(Debug, Default)]
struct SpecWalk {
    required: BTreeMap<String, SpecElement>,
    allowed: BTreeMap<String, SpecElement>,
    /// Pointers of the examples of responses.
    examples: BTreeSet<String>,
    /// A path whose item was not read to its end.
    too_long: Option<String>,
}

impl SpecWalk {
    fn require(&mut self, pointer: String, element: SpecElement) {
        self.allowed.insert(pointer.clone(), element.clone());
        self.required.insert(pointer, element);
    }

    fn allow(&mut self, pointer: String, element: SpecElement) {
        self.allowed.insert(pointer, element);
    }
}

fn walk_spec(spec: &serde_yaml_ng::Value) -> SpecWalk {
    let mut walk = SpecWalk::default();
    let Some(root) = spec.as_mapping() else {
        return walk;
    };

    let key_headers = api_key_headers(spec);
    if let Some(paths) = root.get("paths").and_then(serde_yaml_ng::Value::as_mapping) {
        for (path_key, item) in paths {
            let Some(path) = path_key.as_str() else {
                continue;
            };
            let layers = layers(item, |layer| local_ref_target(spec, layer));
            if too_many_layers(&layers) {
                walk.too_long = Some(path.to_owned());
            }
            for method in HTTP_METHODS {
                let upper = method.to_ascii_uppercase();
                let base = route_pointer(&upper, path);
                for operation in operations_of(&layers, method) {
                    walk_operation(&mut walk, &base, &upper, path, operation, &key_headers);
                }
            }
        }
    }

    if let Some(fallback) = root.get(STATIC_FALLBACK_POINTER.trim_start_matches('/'))
        && fallback.is_mapping()
    {
        let method = fallback
            .get("method")
            .and_then(serde_yaml_ng::Value::as_str)
            .unwrap_or("GET")
            .to_owned();
        let path = fallback
            .get("path")
            .and_then(serde_yaml_ng::Value::as_str)
            .unwrap_or("/*")
            .to_owned();
        walk_operation(
            &mut walk,
            STATIC_FALLBACK_POINTER,
            &method,
            &path,
            fallback,
            &key_headers,
        );
    }

    if let Some(components) = root
        .get("components")
        .and_then(serde_yaml_ng::Value::as_mapping)
    {
        if let Some(schemas) = components
            .get("schemas")
            .and_then(serde_yaml_ng::Value::as_mapping)
        {
            for (name_key, schema) in schemas {
                let Some(name) = name_key.as_str() else {
                    continue;
                };
                let pointer = schema_pointer(name);
                walk_schema_node(
                    &mut walk,
                    &pointer,
                    schema,
                    "schema",
                    ElementKind::RequestField,
                );
            }
        }
        if let Some(schemes) = components
            .get("securitySchemes")
            .and_then(serde_yaml_ng::Value::as_mapping)
        {
            for name_key in schemes.keys() {
                let Some(name) = name_key.as_str() else {
                    continue;
                };
                walk.require(
                    security_scheme_pointer(name),
                    SpecElement {
                        label: "securityScheme",
                        gate_kind: ElementKind::Security,
                        target: Some(match key_headers.get(name) {
                            Some(header) => AnchorTarget::api_key(*header),
                            None => AnchorTarget::security(),
                        }),
                    },
                );
            }
        }
    }
    walk
}

/// The operations of a path item, given its layers, that a sidecar names with one
/// method. A method in capitals is not OpenAPI and no other command reads it, but
/// it needs evidence all the same. The operation that the others read is the last.
fn operations_of<'a>(
    layers: &[&'a serde_yaml_ng::Value],
    method: &str,
) -> Vec<&'a serde_yaml_ng::Value> {
    let mut found: Vec<_> = layers
        .iter()
        .filter_map(|layer| layer.as_mapping())
        .flatten()
        .filter(|(key, _)| {
            key.as_str()
                .is_some_and(|key| key != method && key.eq_ignore_ascii_case(method))
        })
        .map(|(_, operation)| operation)
        .collect();
    // As `path_item_member` does.
    found.extend(
        member(layers, |layer| {
            layer.get(method).filter(|value| value.is_mapping())
        })
        .or_else(|| member(layers, |layer| layer.get(method))),
    );
    found
}

/// The member of a mapping whose key is `name` in JSON, where the keys `1` and
/// `true` are texts. Another spelling, such as `0x10`, counts as its value.
fn json_member<'a>(
    value: &'a serde_yaml_ng::Value,
    name: &str,
) -> Option<&'a serde_yaml_ng::Value> {
    let named = |key: &serde_yaml_ng::Value| match key {
        serde_yaml_ng::Value::Number(number) => number.to_string() == name,
        serde_yaml_ng::Value::Bool(flag) => flag.to_string() == name,
        _ => false,
    };
    value.get(name).or_else(|| {
        let mut members = value.as_mapping()?.iter();
        members.find_map(|(key, member)| named(key).then_some(member))
    })
}

/// What the `$ref` of a value leads to in this document.
fn local_ref_target<'a>(
    spec: &'a serde_yaml_ng::Value,
    value: &serde_yaml_ng::Value,
) -> Option<&'a serde_yaml_ng::Value> {
    let pointer = value.get("$ref")?.as_str()?.strip_prefix('#')?;
    if pointer.is_empty() {
        return Some(spec);
    }
    pointer
        .strip_prefix('/')?
        .split('/')
        .try_fold(spec, |value, token| {
            let token = unescape_token(token).ok()?;
            match value {
                serde_yaml_ng::Value::Sequence(items) => items.get(token.parse::<usize>().ok()?),
                _ => json_member(value, &token),
            }
        })
}

/// The header of every declared API key that is sent in one, by scheme name.
fn api_key_headers(spec: &serde_yaml_ng::Value) -> BTreeMap<&str, &str> {
    let schemes = spec
        .get("components")
        .and_then(|components| components.get("securitySchemes"))
        .and_then(serde_yaml_ng::Value::as_mapping);
    schemes
        .into_iter()
        .flatten()
        .filter_map(|(name, scheme)| {
            let text = |key: &str| scheme.get(key).and_then(serde_yaml_ng::Value::as_str);
            (text("type") == Some("apiKey") && text("in") == Some("header"))
                .then(|| Some((name.as_str()?, text("name")?)))
                .flatten()
        })
        .collect()
}

/// What the citation of an operation's `security` must show. One citation can
/// show that a header is read only for one scheme, so more than one need a
/// guard.
fn security_target(
    security: &serde_yaml_ng::Value,
    key_headers: &BTreeMap<&str, &str>,
) -> AnchorTarget {
    let mut names = security
        .as_sequence()
        .into_iter()
        .flatten()
        .filter_map(serde_yaml_ng::Value::as_mapping)
        .flat_map(|requirement| requirement.keys());
    match (names.next().and_then(|name| name.as_str()), names.next()) {
        (Some(name), None) => match key_headers.get(name) {
            Some(header) => AnchorTarget::api_key(*header),
            None => AnchorTarget::security(),
        },
        _ => AnchorTarget::security(),
    }
}

fn walk_operation(
    walk: &mut SpecWalk,
    base: &str,
    method: &str,
    path: &str,
    operation: &serde_yaml_ng::Value,
    key_headers: &BTreeMap<&str, &str>,
) {
    walk.require(
        base.to_owned(),
        SpecElement {
            label: "operation",
            gate_kind: ElementKind::Operation,
            target: Some(AnchorTarget::operation(method, path)),
        },
    );
    if operation.get("summary").is_some() {
        walk.require(description_pointer(base, "summary"), description_element());
    }
    if operation.get("description").is_some() {
        walk.require(
            description_pointer(base, "description"),
            description_element(),
        );
    }

    if let Some(parameters) = operation
        .get("parameters")
        .and_then(serde_yaml_ng::Value::as_sequence)
    {
        for (index, parameter) in parameters.iter().enumerate() {
            let pointer = append_token(&append_token(base, "parameters"), &index.to_string());
            let name = parameter
                .get("name")
                .and_then(serde_yaml_ng::Value::as_str)
                .unwrap_or_default();
            let location = parameter
                .get("in")
                .and_then(serde_yaml_ng::Value::as_str)
                .and_then(|location| ParameterLocation::parse(location).ok());
            walk.require(
                pointer.clone(),
                SpecElement {
                    label: "parameter",
                    gate_kind: ElementKind::Param,
                    target: Some(match location {
                        Some(location) => AnchorTarget::parameter(name, location),
                        None => AnchorTarget::identifier(name),
                    }),
                },
            );
            if parameter.get("description").is_some() {
                walk.require(
                    description_pointer(&pointer, "description"),
                    description_element(),
                );
            }
            // The `pattern` of a parameter comes from its path and is uncited.
            if let Some(schema) = parameter.get("schema") {
                walk_constraints(walk, &pointer, name, schema, ElementKind::Param);
            }
        }
    }

    if let Some(body) = operation.get("requestBody") {
        let pointer = append_token(base, "requestBody");
        walk.require(
            pointer.clone(),
            SpecElement {
                label: "requestBody",
                gate_kind: ElementKind::RequestField,
                target: schema_ref_target(body),
            },
        );
        if body.get("description").is_some() {
            walk.require(
                description_pointer(&pointer, "description"),
                description_element(),
            );
        }
        walk_content_schemas(
            walk,
            &pointer,
            body,
            "requestField",
            ElementKind::RequestField,
        );
    }

    if let Some(responses) = operation
        .get("responses")
        .and_then(serde_yaml_ng::Value::as_mapping)
    {
        for (status_key, response) in responses {
            let Some(status) = status_key.as_str() else {
                continue;
            };
            let pointer = append_token(&append_token(base, "responses"), status);
            walk.require(
                pointer.clone(),
                SpecElement {
                    label: "response",
                    gate_kind: ElementKind::StatusCode,
                    target: exact_status_target(status),
                },
            );
            // A response `description` is always emitted (the drafted text or
            // the HTTP reason phrase), so an evidence entry for it is allowed
            // but never required: only a drafted description was recorded.
            if response.get("description").is_some() {
                walk.allow(
                    description_pointer(&pointer, "description"),
                    description_element(),
                );
            }
            if let Some(headers) = response
                .get("headers")
                .and_then(serde_yaml_ng::Value::as_mapping)
            {
                for (header_key, header) in headers {
                    let Some(name) = header_key.as_str() else {
                        continue;
                    };
                    let header_pointer = append_token(&append_token(&pointer, "headers"), name);
                    walk.require(
                        header_pointer.clone(),
                        SpecElement {
                            label: "header",
                            gate_kind: ElementKind::Header,
                            target: Some(AnchorTarget::identifier(pointer_anchor_identifier(
                                &header_pointer,
                            ))),
                        },
                    );
                    if header.get("description").is_some() {
                        walk.require(
                            description_pointer(&header_pointer, "description"),
                            description_element(),
                        );
                    }
                    if let Some(schema) = header.get("schema") {
                        walk_schema_children(
                            walk,
                            &header_pointer,
                            schema,
                            "headerField",
                            ElementKind::Header,
                        );
                    }
                }
            }
            let content = response
                .get("content")
                .and_then(serde_yaml_ng::Value::as_mapping);
            for media in content.into_iter().flat_map(|content| content.values()) {
                let examples = media
                    .get("examples")
                    .and_then(serde_yaml_ng::Value::as_mapping);
                for name in examples.into_iter().flat_map(|examples| examples.keys()) {
                    walk.examples
                        .extend(name.as_str().map(|name| example_pointer(&pointer, name)));
                }
            }
            walk_content_schemas(
                walk,
                &pointer,
                response,
                "responseField",
                ElementKind::ResponseField,
            );
        }
    }

    if let Some(security) = operation.get("security") {
        walk.require(
            append_token(base, "security"),
            SpecElement {
                label: "security",
                gate_kind: ElementKind::Security,
                target: Some(security_target(security, key_headers)),
            },
        );
    }
}

fn walk_content_schemas(
    walk: &mut SpecWalk,
    pointer: &str,
    object: &serde_yaml_ng::Value,
    label: &'static str,
    kind: ElementKind,
) {
    let Some(content) = object
        .get("content")
        .and_then(serde_yaml_ng::Value::as_mapping)
    else {
        return;
    };
    for media in content.values() {
        if let Some(schema) = media.get("schema") {
            walk_schema_children(walk, pointer, schema, label, kind);
        }
    }
}

fn walk_schema_node(
    walk: &mut SpecWalk,
    pointer: &str,
    node: &serde_yaml_ng::Value,
    label: &'static str,
    kind: ElementKind,
) {
    // The entries of a list response have no name: the citation shows their
    // shared schema, or else the response.
    let target = match response_body_status(pointer) {
        Some((status, _)) => ref_name(node)
            .map(AnchorTarget::identifier)
            .or_else(|| exact_status_target(&status)),
        None => Some(AnchorTarget::identifier(pointer_anchor_identifier(pointer))),
    };
    walk.require(
        pointer.to_owned(),
        SpecElement {
            label,
            gate_kind: kind,
            target,
        },
    );
    if node.get("description").is_some() {
        walk.require(
            description_pointer(pointer, "description"),
            description_element(),
        );
    }
    walk_schema_children(walk, pointer, node, label, kind);
}

fn walk_schema_children(
    walk: &mut SpecWalk,
    pointer: &str,
    node: &serde_yaml_ng::Value,
    label: &'static str,
    kind: ElementKind,
) {
    let child_label = match label {
        "schema" => "schemaProperty",
        "header" => "headerField",
        other => other,
    };
    let name = pointer_anchor_identifier(pointer);
    walk_constraints(walk, pointer, &name, node, kind);
    if let Some(pattern) = node.get("pattern") {
        let pattern = pattern.as_str().unwrap_or_default().to_owned();
        walk.require(
            append_token(pointer, "pattern"),
            constraint_element(
                kind,
                &name,
                response_body_status(pointer)
                    .is_none()
                    .then_some(Constraint::Pattern(pattern)),
            ),
        );
    }
    if let Some(properties) = node
        .get("properties")
        .and_then(serde_yaml_ng::Value::as_mapping)
    {
        let properties_pointer = append_token(pointer, "properties");
        for (name_key, property) in properties {
            let Some(name) = name_key.as_str() else {
                continue;
            };
            let property_pointer = append_token(&properties_pointer, name);
            walk_schema_node(walk, &property_pointer, property, child_label, kind);
        }
    }
    if let Some(items) = node.get("items") {
        let items_pointer = append_token(pointer, "items");
        walk_schema_node(walk, &items_pointer, items, child_label, kind);
    }
}

/// Require the evidence of every allowed value and every bound of the element
/// called `name` at `pointer`. The `null` that goes with a nullable type is not
/// evidence of its own.
fn walk_constraints(
    walk: &mut SpecWalk,
    pointer: &str,
    name: &str,
    node: &serde_yaml_ng::Value,
    kind: ElementKind,
) {
    // A status is no name that could tie a constraint to a response body.
    let named = response_body_status(pointer).is_none();
    let nullable = node
        .get("type")
        .and_then(serde_yaml_ng::Value::as_sequence)
        .is_some_and(|types| types.iter().any(|kind| kind.as_str() == Some("null")));
    let values = node.get("enum").and_then(serde_yaml_ng::Value::as_sequence);
    for (index, value) in values.into_iter().flatten().enumerate() {
        if value.is_null() && nullable {
            continue;
        }
        let value = serde_json::to_value(value)
            .ok()
            .and_then(|value| serde_json::from_value::<EnumValue>(value).ok())
            .filter(|_| named);
        walk.require(
            enum_value_pointer(pointer, index),
            constraint_element(kind, name, value.map(Constraint::Value)),
        );
    }
    for bound in Bound::ALL {
        let Some(value) = node.get(bound.keyword()) else {
            continue;
        };
        let value = serde_json::to_value(value)
            .ok()
            .and_then(|value| value.as_number().cloned())
            .filter(|_| named);
        walk.require(
            append_token(pointer, bound.keyword()),
            constraint_element(
                kind,
                name,
                value.map(|value| Constraint::Bound(bound, value)),
            ),
        );
    }
}

/// `constraint` is `None` for a value that no citation can show.
fn constraint_element(
    gate_kind: ElementKind,
    name: &str,
    constraint: Option<Constraint>,
) -> SpecElement {
    SpecElement {
        label: "constraint",
        gate_kind,
        target: Some(match constraint {
            Some(constraint) => AnchorTarget::Constraint {
                constraint,
                names: vec![name.to_owned()],
            },
            None => AnchorTarget::StatusCode(0),
        }),
    }
}

fn description_element() -> SpecElement {
    SpecElement {
        label: "description",
        gate_kind: ElementKind::Description,
        target: None,
    }
}

fn description_pointer(parent: &str, token: &str) -> String {
    append_token(parent, token)
}

fn exact_status_target(status: &str) -> Option<AnchorTarget> {
    if status.len() != 3 || !status.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    status
        .parse::<u16>()
        .ok()
        .filter(|code| (100..=599).contains(code))
        .map(AnchorTarget::status_code)
}

fn schema_ref_target(object: &serde_yaml_ng::Value) -> Option<AnchorTarget> {
    let schema = object.get("content").and_then(|content| {
        content
            .as_mapping()
            .and_then(|content| content.values().next())
            .and_then(|media| media.get("schema"))
    })?;
    ref_name(schema).map(AnchorTarget::identifier)
}

/// The name of the shared schema that `schema` refers to.
fn ref_name(schema: &serde_yaml_ng::Value) -> Option<String> {
    let reference = schema.get("$ref").and_then(serde_yaml_ng::Value::as_str)?;
    let token = reference.rsplit('/').next()?;
    let name = unescape_token(token).unwrap_or_else(|_| token.to_owned());
    (!name.is_empty()).then_some(name)
}

/// Identifier anchor for a pointer: the last reference token, walking back
/// over trailing `/items` array markers. A token literally named `items`
/// directly beneath a structural parent is a real name, not a marker.
fn pointer_anchor_identifier(pointer: &str) -> String {
    const STRUCTURAL_PARENTS: [&str; 6] = [
        "properties",
        "schemas",
        "headers",
        "responses",
        "parameters",
        "securitySchemes",
    ];
    let tokens: Vec<&str> = pointer.split('/').collect();
    let mut index = tokens.len().saturating_sub(1);
    while index > 0
        && tokens.get(index) == Some(&"items")
        && !tokens
            .get(index - 1)
            .is_some_and(|parent| STRUCTURAL_PARENTS.contains(parent))
    {
        index -= 1;
    }
    let raw = tokens.get(index).copied().unwrap_or("");
    unescape_token(raw).unwrap_or_else(|_| raw.to_owned())
}

fn identifier_target_from_pointer(pointer: &str) -> Option<AnchorTarget> {
    let identifier = pointer_anchor_identifier(pointer);
    (!identifier.is_empty()).then(|| AnchorTarget::identifier(identifier))
}

/// Identifier anchor with a serde-rename fallback.
///
/// `evidence.json` records the emitted wire name while the source may declare
/// a differently-cased identifier (`everyone` for `Everyone`,
/// `build_shelter` for `BuildShelter`). Without the draft's type metadata the
/// exact name is tried first, then the common `rename_all` spellings.
fn identifier_anchor_with_case_spellings(text: &str, name: &str, language: AnchorLanguage) -> bool {
    identifier_anchor_matches_in(text, name, language)
        || serde_rename_spellings(name)
            .iter()
            .any(|candidate| identifier_anchor_matches_in(text, candidate, language))
}

/// Alternative identifier spellings produced by serde's common
/// `rename_all` conventions: PascalCase, camelCase, SCREAMING_SNAKE_CASE,
/// kebab-case, and snake_case (the input spelling is excluded). Words come
/// from `_`/`-` separators *and* camelCase/PascalCase case boundaries, so a
/// wire name like `runId` also retries the declared `run_id` spelling (an
/// uppercase run followed by a lowercase letter ends a word: `HTTPServer`
/// splits into `HTTP` + `Server`).
fn serde_rename_spellings(name: &str) -> Vec<String> {
    let words = split_rename_words(name);
    if words.is_empty() {
        return Vec::new();
    }
    let capitalized = |word: &str| {
        let mut chars = word.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
            None => String::new(),
        }
    };
    let pascal: String = words.iter().map(|word| capitalized(word)).collect();
    let camel = {
        let mut chars = pascal.chars();
        match chars.next() {
            Some(first) => first.to_lowercase().chain(chars).collect::<String>(),
            None => String::new(),
        }
    };
    let mut spellings = vec![
        pascal,
        camel,
        words.join("_").to_uppercase(),
        words.join("-").to_lowercase(),
        words.join("_").to_lowercase(),
    ];
    spellings.retain(|spelling| spelling != name);
    spellings.sort();
    spellings.dedup();
    spellings
}

/// Words of a serialized name: split on `_`/`-` separators and on
/// camelCase/PascalCase case boundaries. A lowercase-to-uppercase
/// transition starts a new word, and an uppercase run followed by a
/// lowercase letter ends the previous word (`IDs` -> [`I`, `Ds`]).
fn split_rename_words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut chars = name.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '_' || ch == '-' {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        let is_upper = ch.is_uppercase();
        let boundary = !current.is_empty()
            && is_upper
            && (current
                .chars()
                .next_back()
                .is_some_and(|last| last.is_lowercase())
                || chars.peek().is_some_and(|next| next.is_lowercase()));
        if boundary {
            words.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Best-effort element classification for an evidence pointer that is not an
/// element of the parsed spec (an orphan): enough to still re-check its
/// citation and report a reason.
fn element_from_pointer(pointer: &str) -> Option<SpecElement> {
    let tokens: Vec<&str> = pointer
        .split('/')
        .filter(|token| !token.is_empty())
        .collect();
    let first = *tokens.first()?;
    let last = *tokens.last()?;

    if first == "paths" && tokens.len() == 2 {
        let operation = unescape_token(tokens[1]).unwrap_or_default();
        let mut parts = operation.split_whitespace();
        let method = parts.next()?.to_owned();
        let path = parts.next()?.to_owned();
        return Some(SpecElement {
            label: "operation",
            gate_kind: ElementKind::Operation,
            target: Some(AnchorTarget::operation(method, path)),
        });
    }
    if first == "x-static-fallback" && tokens.len() == 1 {
        return Some(SpecElement {
            label: "operation",
            gate_kind: ElementKind::Operation,
            target: Some(AnchorTarget::operation("GET", "/*")),
        });
    }
    if first == "components" && tokens.get(1) == Some(&"securitySchemes") {
        return Some(SpecElement {
            label: "securityScheme",
            gate_kind: ElementKind::Security,
            target: Some(AnchorTarget::security()),
        });
    }
    if last == "description" || last == "summary" {
        return Some(description_element());
    }
    if first == "components" && tokens.get(1) == Some(&"schemas") {
        return Some(SpecElement {
            label: if tokens.len() > 3 {
                "schemaProperty"
            } else {
                "schema"
            },
            gate_kind: ElementKind::RequestField,
            target: identifier_target_from_pointer(pointer),
        });
    }

    let has = |token: &str| tokens.contains(&token);
    let (label, gate_kind, target) = if has("responses") && last.parse::<u16>().is_ok() {
        (
            "response",
            ElementKind::StatusCode,
            last.parse::<u16>().ok().map(AnchorTarget::status_code),
        )
    } else if has("headers") {
        (
            "header",
            ElementKind::Header,
            identifier_target_from_pointer(pointer),
        )
    } else if has("security") {
        (
            "security",
            ElementKind::Security,
            Some(AnchorTarget::security()),
        )
    } else if has("parameters") {
        (
            "parameter",
            ElementKind::Param,
            identifier_target_from_pointer(pointer),
        )
    } else if has("requestBody") || has("responses") {
        (
            "field",
            ElementKind::RequestField,
            identifier_target_from_pointer(pointer),
        )
    } else {
        ("unknown", ElementKind::RequestField, None)
    };
    Some(SpecElement {
        label,
        gate_kind,
        target,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(yaml: &str) -> SpecWalk {
        let spec: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).expect("yaml");
        walk_spec(&spec)
    }

    #[test]
    fn pointer_and_grade_grammar_mirror_the_published_schema() {
        for valid in [
            "/paths",
            "/paths/GET ~1api~1runs",
            "/components/schemas/Run",
            "/components/schemas/Run/properties/weird~1name~0x",
            "/components/securitySchemes/bearer",
            "/x-static-fallback/responses/200",
        ] {
            assert!(valid_evidence_pointer(valid), "{valid}");
        }
        for invalid in [
            "/openapi",
            "/paths/",
            "/paths//x",
            "/paths/a~2b",
            "/components/parameters/x",
        ] {
            assert!(!valid_evidence_pointer(invalid), "{invalid}");
        }

        assert_eq!(parse_grade("inferred"), Some(Evidence::Inferred));
        assert_eq!(parse_grade("static"), Some(Evidence::Static));
        assert_eq!(parse_grade("observed:3"), Some(Evidence::Observed(3)));
        for invalid in ["observed:0", "observed:01", "observed:", "bogus", ""] {
            assert_eq!(parse_grade(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn walk_covers_operations_schemas_and_optional_response_descriptions() {
        let walk = walk(
            r##"
openapi: "3.1.0"
paths:
  "/api/runs":
    post:
      summary: Create a run.
      parameters:
        - name: limit
          in: query
          description: Page size.
      requestBody:
        description: Run parameters.
        content:
          application/json:
            schema:
              type: object
              properties:
                seed:
                  type: integer
                  description: Seed value.
      responses:
        "201":
          description: Created.
          headers:
            X-Rate:
              schema:
                type: array
                items:
                  type: string
          content:
            application/json:
              schema:
                type: object
                properties:
                  id:
                    type: string
      security:
        - bearer: []
components:
  schemas:
    Run:
      description: A run.
      properties:
        tags:
          type: array
          items:
            type: string
  securitySchemes:
    bearer:
      type: http
      scheme: bearer
x-static-fallback:
  method: GET
  path: "/*"
  responses:
    "200":
      description: OK
"##,
        );
        for required in [
            "/paths/POST ~1api~1runs",
            "/paths/POST ~1api~1runs/summary",
            "/paths/POST ~1api~1runs/parameters/0",
            "/paths/POST ~1api~1runs/parameters/0/description",
            "/paths/POST ~1api~1runs/requestBody",
            "/paths/POST ~1api~1runs/requestBody/description",
            "/paths/POST ~1api~1runs/requestBody/properties/seed",
            "/paths/POST ~1api~1runs/requestBody/properties/seed/description",
            "/paths/POST ~1api~1runs/responses/201",
            "/paths/POST ~1api~1runs/responses/201/headers/X-Rate",
            "/paths/POST ~1api~1runs/responses/201/headers/X-Rate/items",
            "/paths/POST ~1api~1runs/responses/201/properties/id",
            "/paths/POST ~1api~1runs/security",
            "/components/schemas/Run",
            "/components/schemas/Run/description",
            "/components/schemas/Run/properties/tags",
            "/components/schemas/Run/properties/tags/items",
            "/components/securitySchemes/bearer",
            "/x-static-fallback",
            "/x-static-fallback/responses/200",
        ] {
            assert!(walk.required.contains_key(required), "missing {required}");
        }
        // The response description always exists in YAML (drafted text or
        // reason phrase), so an evidence entry for it is allowed but not
        // required.
        assert!(
            walk.allowed
                .contains_key("/paths/POST ~1api~1runs/responses/201/description")
        );
        assert!(
            !walk
                .required
                .contains_key("/paths/POST ~1api~1runs/responses/201/description")
        );
    }

    #[test]
    fn evidence_validation_rejects_span_cap_and_pointer_violations() {
        let value = serde_json::json!({
            "openapi": "3.1.0",
            "format_version": "1.0",
            "$schema": EVIDENCE_SCHEMA_URL,
            "elements": {
                "/paths/GET ~1ok": {
                    "evidence": "cited",
                    "citation": {"file": "src/lib.rs", "start_line": 5, "end_line": 30}
                },
                "/not-a-pointer": {"evidence": "cited"},
                "/paths/GET ~1bad": {"evidence": "observed:0"}
            }
        });
        let parsed = validate_evidence(&value);
        assert!(!parsed.fatal);
        assert!(parsed.elements.is_empty());
        let errors = parsed.all_errors();
        assert!(
            errors.iter().any(|error| error.contains("cap")),
            "{:?}",
            errors
        );
        assert!(
            errors.iter().any(|error| error.contains("not a canonical")),
            "{:?}",
            errors
        );
        assert!(
            errors.iter().any(|error| error.contains("observed:0")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn serde_rename_spellings_cover_common_conventions() {
        let spellings = serde_rename_spellings("build_shelter");
        for expected in [
            "BuildShelter",
            "buildShelter",
            "BUILD_SHELTER",
            "build-shelter",
        ] {
            assert!(spellings.contains(&expected.to_owned()), "{spellings:?}");
        }
        assert!(!spellings.contains(&"build_shelter".to_owned()));
        assert_eq!(
            serde_rename_spellings("everyone"),
            vec!["EVERYONE".to_owned(), "Everyone".to_owned()]
        );
        // camelCase wire names retry the declared snake_case spelling.
        let spellings = serde_rename_spellings("runId");
        for expected in ["run_id", "run-id", "RunId", "RUN_ID"] {
            assert!(spellings.contains(&expected.to_owned()), "{spellings:?}");
        }
        // Acronym runs split before the final lowercase letter.
        let spellings = serde_rename_spellings("httpServer");
        for expected in ["http_server", "HttpServer", "HTTP_SERVER", "http-server"] {
            assert!(spellings.contains(&expected.to_owned()), "{spellings:?}");
        }
        assert!(serde_rename_spellings("characterIDs").contains(&"CharacterIDs".to_owned()));
    }

    #[test]
    fn orphan_pointer_classification_still_anchors_by_kind() {
        let operation = element_from_pointer("/paths/GET ~1ghost").expect("operation");
        assert_eq!(operation.label, "operation");
        assert_eq!(
            operation.target,
            Some(AnchorTarget::operation("GET", "/ghost"))
        );

        let property = element_from_pointer("/components/schemas/Run/properties/tags/items")
            .expect("schema property");
        assert_eq!(property.label, "schemaProperty");
        assert_eq!(property.target, Some(AnchorTarget::identifier("tags")));

        let response = element_from_pointer("/paths/GET ~1x/responses/404").expect("response");
        assert_eq!(response.label, "response");
        assert_eq!(response.target, Some(AnchorTarget::status_code(404)));

        let fallback_response =
            element_from_pointer("/x-static-fallback/responses/200").expect("fallback response");
        assert_eq!(fallback_response.label, "response");
        assert_eq!(
            fallback_response.target,
            Some(AnchorTarget::status_code(200))
        );

        let description =
            element_from_pointer("/components/schemas/Run/description").expect("description");
        assert_eq!(description.label, "description");
        assert_eq!(description.target, None);
    }

    #[test]
    fn citation_file_must_be_relative_without_traversal() {
        for file in [
            "/etc/passwd",
            "../secret.rs",
            "src/../../x.rs",
            "./src/lib.rs",
        ] {
            let value = serde_json::json!({
                "file": file,
                "start_line": 1,
                "end_line": 1
            });
            let errors = validate_citation("/paths/~1x/get", &value)
                .expect_err("non-relative citation file is rejected");
            assert!(
                errors
                    .iter()
                    .any(|error| error.contains("relative path without parent traversal")),
                "{file}: {errors:?}"
            );
        }
        let value = serde_json::json!({
            "file": "src/lib.rs",
            "start_line": 1,
            "end_line": 1
        });
        assert!(validate_citation("/paths/~1x/get", &value).is_ok());
    }
}
