use std::collections::BTreeSet;
use std::fs;

use crate::adapters::AdapterRegistry;
use crate::core::evidence::{ElementKind, Evidence, is_admissible};
use crate::core::fingerprint::long_path_item;
use crate::core::fragment::ParameterLocation;
use crate::io::citation_reader::{
    AnchorLanguage, AnchorTarget, CitationReader, operation_anchor_matches_template,
    parameter_anchor_matches_in,
};
use crate::io::sha256::sha256_hex;
use crate::policy::git_head;

use super::anchors::{
    element_from_pointer, identifier_anchor_with_case_spellings, identifier_target_from_pointer,
};
use super::evidence::{parse_evidence, parse_grade};
use super::spec_walk::walk_spec;
use super::types::{
    ContractEvidence, StandaloneError, StandaloneObservedReset, StandaloneOptions,
    StandaloneProvenance, StandaloneReport, StandaloneStale,
};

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
                                Some(
                                    target @ AnchorTarget::Parameter {
                                        name,
                                        location: ParameterLocation::Cookie,
                                    },
                                ) => {
                                    let plain = AnchorTarget::identifier(name);
                                    reader.matches_target_in(
                                        &source, gate_kind, target, text, language, &rules,
                                    ) || {
                                        let identifier = rules
                                            .matches_in(gate_kind, &plain, text, language)
                                            || identifier_anchor_with_case_spellings(
                                                text, name, language,
                                            );
                                        parameter_anchor_matches_in(
                                            text,
                                            name,
                                            ParameterLocation::Cookie,
                                            identifier,
                                            language,
                                        )
                                    }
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
                                Some(target) => reader.matches_target_in(
                                    &source, gate_kind, target, text, language, &rules,
                                ),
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
/// gate ignores. Citations are not read here; [`run`] does that.
#[must_use]
/// Compare the elements of an OpenAPI document with an evidence sidecar.
///
/// `lookup` returns an entry's grade spelling and whether it has a citation.
/// Summaries and descriptions are left out: they are prose, which the port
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
