use super::diff::SpecView;
use super::evidence::attach_evidence;
use super::load::LoadedSide;
use super::report::{Change, ChangeReport, PortGateSummary};
use super::types::{
    ChangeProfile, ChangeSummary, ChangesError, ChangesOptions, ENGINE_NASCA, ReportMode,
    RevisionInfo, Severity, Sides,
};
use super::vimanam::parameter_pointer;
use crate::brief::{BriefManifest, operation_schema_closure};
use crate::core::brief::manifest_contains;
use crate::core::port_gate::{
    PortEvidence, PortFlags, PortGrade, classify_delta, decide_gate, evidence_gap,
    evidence_missing_fails, skew_accepted, skew_fails, uncovered,
};
use crate::core::schema_places::{ContractSide, align_fingerprints};
use crate::fingerprint::{
    FingerprintDeltaClass, FingerprintDocument, changed_fields_between, diff_fingerprints,
    fingerprint,
};
use crate::io::pointer::{route_pointer, schema_pointer};
use crate::standalone::{StandaloneOptions, contract_evidence};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_port_report(
    options: &ChangesOptions,
    from_side: LoadedSide,
    to_side: LoadedSide,
    from_info: RevisionInfo,
    to_info: RevisionInfo,
    mode: ReportMode,
    spec_path: Option<String>,
    mut warnings: Vec<String>,
) -> Result<ChangeReport, ChangesError> {
    let from_view = SpecView::new(&from_side.spec);
    let to_view = SpecView::new(&to_side.spec);
    let mut from_fingerprint = from_side
        .fingerprint
        .clone()
        .unwrap_or_else(|| fingerprint(&from_side.spec));
    let mut to_fingerprint = to_side
        .fingerprint
        .clone()
        .unwrap_or_else(|| fingerprint(&to_side.spec));
    let mut brief_manifest = None;
    let mut evidence_scope = None;
    let mut operation_scope = None;
    let mut out_of_scope_operations = Vec::new();
    if let Some(dir) = &options.briefs {
        let manifest = BriefManifest::read(dir).map_err(|err| match err {
            crate::brief::BriefError::Manifest { path, message } => {
                ChangesError::Briefs { path, message }
            }
            other => ChangesError::Briefs {
                path: dir.join("manifest.json"),
                message: other.to_string(),
            },
        })?;
        if from_fingerprint.fingerprint != manifest.fingerprint_version {
            return Err(ChangesError::Briefs {
                path: dir.join("manifest.json"),
                message: format!(
                    "manifest fingerprint version {} does not match the original side version {}",
                    manifest.fingerprint_version, from_fingerprint.fingerprint
                ),
            });
        }
        if let Some(actual) = from_side
            .spec_digest
            .as_deref()
            .or(from_side.info.spec_sha256.as_deref())
            && manifest.spec_sha256 != actual
        {
            return Err(ChangesError::Briefs {
                path: dir.join("manifest.json"),
                message: format!(
                    "manifest spec_sha256 {} does not match the original side spec digest {}",
                    manifest.spec_sha256, actual
                ),
            });
        }
        if mode == ReportMode::Git
            && !manifest.commit.is_empty()
            && manifest.commit != from_info.commit
        {
            return Err(ChangesError::Briefs {
                path: dir.join("manifest.json"),
                message: format!(
                    "manifest commit {} does not match the original side commit {}",
                    manifest.commit, from_info.commit
                ),
            });
        }
        for operation in &manifest.operations {
            if from_fingerprint
                .operation(&operation.method, &operation.path)
                .is_none()
            {
                return Err(ChangesError::Briefs {
                    path: dir.join("manifest.json"),
                    message: format!(
                        "manifest operation {} {} is absent from the original side contract",
                        operation.method, operation.path
                    ),
                });
            }
        }
        let scope: BTreeSet<(String, String)> = manifest
            .operations
            .iter()
            .map(|operation| (operation.method.clone(), operation.path.clone()))
            .collect();
        out_of_scope_operations = from_fingerprint
            .operations
            .iter()
            .chain(&to_fingerprint.operations)
            .filter(|operation| {
                !manifest_contains(&scope, &(operation.method.clone(), operation.path.clone()))
            })
            .map(|operation| (operation.method.clone(), operation.path.clone()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut schema_scope = BTreeSet::new();
        for document in [&from_fingerprint, &to_fingerprint] {
            for operation in &document.operations {
                if manifest_contains(&scope, &(operation.method.clone(), operation.path.clone())) {
                    schema_scope.extend(operation_schema_closure(document, operation));
                }
            }
        }
        from_fingerprint = scoped_fingerprint(&from_fingerprint, &scope, &schema_scope);
        to_fingerprint = scoped_fingerprint(&to_fingerprint, &scope, &schema_scope);
        evidence_scope = Some(
            scope
                .iter()
                .map(|(method, path)| route_pointer(method, path))
                .chain(schema_scope.iter().map(|name| schema_pointer(name)))
                .collect::<BTreeSet<_>>(),
        );
        operation_scope = Some(scope);
        brief_manifest = Some(manifest);
    }

    let flags = PortFlags {
        allow_added: options.allow_added,
        allow_missing: options.allow_missing,
        skip_evidence: options.skip_evidence,
        accept_skew: options.accept_fingerprint_skew,
    };
    let mut changes: Vec<Change> = Vec::new();
    let mut added = 0usize;
    let mut missing = 0usize;
    let mut changed = 0usize;
    let mut drift_failed = false;
    // A port in a language without an adapter writes out the schemas that the
    // original refers to, so a reference and an inline schema are compared by
    // what they say (issue #190).
    let side = |contract, fingerprint| ContractSide {
        contract,
        fingerprint,
    };
    let aligned = align_fingerprints(
        side(&from_side.spec, &from_fingerprint),
        side(&to_side.spec, &to_fingerprint),
        operation_scope.as_ref(),
    );
    let (from_schemas, to_schemas) = aligned
        .as_ref()
        .map_or((&from_fingerprint, &to_fingerprint), |(from, to)| {
            (from, to)
        });
    let deltas = diff_fingerprints(from_schemas, to_schemas);
    if aligned.is_none() && !deltas.is_empty() {
        warnings.push(
            "inline schemas were not compared with the schemas that a `$ref` names, so a schema \
             that the port writes out is reported as a difference: a contract has a \
             `discriminator`, a schema nested beyond the depth limit, a `$ref` that cannot be \
             followed by name, or schemas that take too much work to unfold"
                .to_owned(),
        );
    }
    for delta in deltas {
        let decision = classify_delta(flags, delta.class);
        let grade = decision.grade;
        let severity = match grade {
            PortGrade::PortAdded => Severity::NonBreaking,
            _ => Severity::Breaking,
        };
        match delta.class {
            FingerprintDeltaClass::Added => added += 1,
            FingerprintDeltaClass::Missing => missing += 1,
            FingerprintDeltaClass::Changed => changed += 1,
        }
        if !decision.allowed {
            drift_failed = true;
        }
        let mut change = Change::new(delta.kind, severity, delta.pointer)
            .with_grade(grade)
            .with_before_opt(delta.before)
            .with_after_opt(delta.after);
        if let Some(method) = &delta.method
            && let Some(path) = &delta.path
        {
            change = change.with_operation(method, path);
        }
        if let Some(hint) = delta.likely_rename {
            change = change.with_likely_rename(hint);
        }
        change.skip_before = delta.class == FingerprintDeltaClass::Added;
        change.skip_after = delta.class == FingerprintDeltaClass::Missing;
        changes.push(change);
    }
    for (method, path) in &out_of_scope_operations {
        let mut change = Change::new(
            "operation_out_of_scope",
            Severity::Review,
            route_pointer(method, path),
        )
        .with_grade(PortGrade::OutOfScope)
        .with_operation(method, path)
        .with_detail("excluded by the port brief manifest operation scope");
        change.skip_before = true;
        change.skip_after = true;
        changes.push(change);
    }

    let mut skew_failed = false;
    let mut fingerprint_skew = false;
    let mut accepted_skew = None;
    if from_fingerprint.fingerprint != to_fingerprint.fingerprint {
        fingerprint_skew = true;
        let from_version = from_fingerprint.fingerprint;
        let to_version = to_fingerprint.fingerprint;
        let changed_fields = changed_fields_between(from_version, to_version);
        let detail = format!(
            "fingerprint versions differ (from {from_version}, to {to_version}); changed fields: {changed_fields}"
        );
        let accepted = skew_accepted(flags, u64::from(from_version), u64::from(to_version));
        if skew_fails(flags, u64::from(from_version), u64::from(to_version)) {
            skew_failed = true;
            warnings.push(format!(
                "port gate fails: fingerprint version skew {from_version}:{to_version} is not accepted (pass --accept-fingerprint-skew {from_version}:{to_version} to warn and continue best-effort); {detail}"
            ));
        } else if accepted {
            accepted_skew = Some(format!("{from_version}:{to_version}"));
            warnings.push(format!(
                "fingerprint version skew {from_version}:{to_version} accepted by --accept-fingerprint-skew; comparison is best-effort; {detail}"
            ));
        }
        let mut change = Change::new("fingerprint_skew", Severity::Review, "/fingerprint")
            .with_grade(PortGrade::FingerprintSkew)
            .with_before(from_version.to_string())
            .with_after(to_version.to_string())
            .with_detail(detail);
        change.skip_before = true;
        change.skip_after = true;
        changes.push(change);
    }

    let missing_sides = [
        (!from_side.evidence_present).then(|| ("from", from_side.evidence_path_label.clone())),
        (!to_side.evidence_present).then(|| ("to", to_side.evidence_path_label.clone())),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    let sidecar_missing = !missing_sides.is_empty();
    let (port_evidence, evidence_details) =
        load_port_evidence(options, &to_side, evidence_scope.as_ref())?;
    // A missing sidecar is one record, not one per element.
    let uncovered_elements = if port_evidence.present {
        uncovered(&port_evidence)
    } else {
        Vec::new()
    };
    let evidence_missing = !from_side.evidence_present || evidence_gap(&port_evidence);
    let evidence_missing_failed = evidence_missing_fails(evidence_missing, flags.skip_evidence);
    if sidecar_missing {
        let sides = missing_sides
            .iter()
            .map(|(side, path)| format!("{side} ({path})"))
            .collect::<Vec<_>>()
            .join(", ");
        if flags.skip_evidence {
            warnings.push(format!(
                "warning: evidence.json missing on {sides}; --skip-evidence set, evidence integrity check skipped"
            ));
        } else {
            warnings.push(format!(
                "port gate fails: evidence.json missing on {sides} (pass --skip-evidence to downgrade to a warning)"
            ));
        }
        for (side, path) in &missing_sides {
            let mut change = Change::new("evidence_missing", Severity::Review, "/evidence")
                .with_grade(PortGrade::EvidenceMissing)
                .with_before(format!("{side}: {path}"))
                .with_detail(format!(
                    "evidence.json is missing on the {side} side ({path})"
                ));
            change.skip_before = true;
            change.skip_after = true;
            changes.push(change);
        }
    }

    if let (Some(original), Some(port)) = (
        &from_side.info.evidence_sha256,
        &to_side.info.evidence_sha256,
    ) && original == port
    {
        warnings.push(format!(
            "{} and {} are identical; a port's evidence should cite the port's own source, so check \
             that it was not copied and that --port-source does not name the original",
            from_side.evidence_path_label, to_side.evidence_path_label
        ));
    }

    let stale_count = port_evidence.stale.as_ref().map(Vec::len);
    let malformed_count = port_evidence.malformed.len();
    if port_evidence.present && evidence_gap(&port_evidence) {
        let problem = format!(
            "{} does not support the port's contract: {} element(s) without evidence, {} stale citation(s), {malformed_count} structural problem(s)",
            to_side.evidence_path_label,
            uncovered_elements.len(),
            stale_count.unwrap_or(0)
        );
        warnings.push(if flags.skip_evidence {
            format!("warning: {problem}; --skip-evidence set, evidence integrity check skipped")
        } else {
            format!("port gate fails: {problem} (pass --skip-evidence to downgrade to a warning)")
        });
    }
    let gaps = [
        (
            "evidence_uncovered",
            uncovered_elements.as_slice(),
            "the port's evidence.json has no admissible, cited entry for this element",
        ),
        (
            "evidence_stale",
            port_evidence.stale.as_deref().unwrap_or_default(),
            "the citation does not verify against the port's source",
        ),
        (
            "evidence_malformed",
            port_evidence.malformed.as_slice(),
            "the port's evidence.json is malformed",
        ),
    ]
    .into_iter()
    .flat_map(|(kind, pointers, reason)| {
        pointers.iter().map(move |pointer| (kind, pointer, reason))
    });
    for (kind, pointer, reason) in gaps {
        let detail = evidence_details
            .get(pointer)
            .cloned()
            .unwrap_or_else(|| reason.to_owned());
        let mut change = Change::new(kind, Severity::Review, pointer.clone())
            .with_grade(PortGrade::EvidenceMissing)
            .with_detail(detail);
        change.skip_before = true;
        changes.push(change);
    }

    for change in &mut changes {
        if let Some((before, after)) = parameter_contract_pointers(
            change,
            &from_fingerprint,
            &to_fingerprint,
            &from_view,
            &to_view,
        ) {
            let public = if change.skip_before {
                after.as_ref()
            } else if change.skip_after {
                before.as_ref()
            } else {
                after.as_ref().or(before.as_ref())
            };
            if let Some(public) = public {
                change.pointer = public.clone();
            }
            if let Some(before) = before {
                change.pointer_before = Some(before);
            }
            if let Some(after) = after {
                change.pointer_after = Some(after);
            }
        }
        attach_evidence(
            change,
            &from_side.evidence,
            &to_side.evidence,
            &from_view,
            &to_view,
        );
    }

    let decision = decide_gate(skew_failed, evidence_missing_failed, drift_failed);
    let failure_class = decision.failure_class;
    let exit_code = decision.exit_code;

    let from_keys: BTreeSet<(String, String)> = from_fingerprint
        .operations
        .iter()
        .map(|operation| (operation.method.clone(), operation.path.clone()))
        .collect();
    let to_keys: BTreeSet<(String, String)> = to_fingerprint
        .operations
        .iter()
        .map(|operation| (operation.method.clone(), operation.path.clone()))
        .collect();
    let operations_added = to_keys.difference(&from_keys).count();
    let operations_removed = from_keys.difference(&to_keys).count();
    let operations_changed = from_keys
        .intersection(&to_keys)
        .filter(|(method, path)| {
            from_fingerprint.operation(method, path) != to_fingerprint.operation(method, path)
        })
        .count();

    let gate = PortGateSummary {
        passed: decision.passed,
        exit_code,
        added,
        missing,
        changed,
        allowed_added: flags.allow_added,
        allowed_missing: flags.allow_missing,
        evidence_missing,
        evidence_uncovered: uncovered_elements.len(),
        evidence_stale: stale_count,
        evidence_malformed: malformed_count,
        skip_evidence: flags.skip_evidence,
        fingerprint_skew,
        accepted_skew,
        from_fingerprint: Some(from_fingerprint.fingerprint),
        to_fingerprint: Some(to_fingerprint.fingerprint),
        failure_class,
        briefs: options
            .briefs
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        scope_operations: brief_manifest
            .as_ref()
            .map(|manifest| manifest.operations.len()),
        out_of_scope_operations: out_of_scope_operations
            .iter()
            .map(|(method, path)| format!("{method} {path}"))
            .collect(),
    };

    let mut report = ChangeReport {
        from: from_info,
        to: to_info,
        spec_path,
        mode,
        profile: ChangeProfile::Port,
        engine: ENGINE_NASCA.to_owned(),
        vimanam_version: None,
        summary: ChangeSummary {
            operations_added,
            operations_removed,
            operations_changed,
            ..ChangeSummary::default()
        },
        sides: Sides {
            from: from_side.info,
            to: to_side.info,
        },
        changes,
        port_gate: Some(gate),
        warnings,
    };
    report.finalize();
    Ok(report)
}

/// Whether an element belongs to one of the scoped operations or schemas.
/// `scope` holds `/paths/<token>` and `/components/schemas/<token>` roots.
fn in_evidence_scope(scope: Option<&BTreeSet<String>>, pointer: &str) -> bool {
    let Some(scope) = scope else {
        return true;
    };
    let depth = if pointer.starts_with("/components/") {
        3
    } else {
        2
    };
    let root = pointer
        .match_indices('/')
        .nth(depth)
        .map_or(pointer, |(end, _)| &pointer[..end]);
    scope.contains(root)
}

/// Record name for problems of the sidecar document itself.
const EVIDENCE_DOCUMENT: &str = "/evidence";

/// What the port's sidecar says about its contract, plus the reason for each
/// malformed entry and, when `--port-source` was given, stale citation.
fn load_port_evidence(
    options: &ChangesOptions,
    port: &LoadedSide,
    scope: Option<&BTreeSet<String>>,
) -> Result<(PortEvidence<String>, BTreeMap<String, String>), ChangesError> {
    let spec = serde_yaml_ng::to_value(&port.spec).map_err(|err| ChangesError::Yaml {
        source: port.evidence_path_label.clone(),
        message: err.to_string(),
    })?;
    let problems = &port.evidence_problems;
    let mut contract = contract_evidence(&spec, |pointer| {
        port.evidence
            .get(pointer)
            .filter(|_| !problems.entries.contains_key(pointer))
            .map(|element| (element.evidence.as_str(), element.citation.is_some()))
    });
    contract
        .required
        .retain(|pointer| in_evidence_scope(scope, pointer));
    let required: BTreeSet<&String> = contract.required.iter().collect();
    let mut details = BTreeMap::new();
    let mut malformed = Vec::new();
    if !problems.document.is_empty() {
        malformed.push(EVIDENCE_DOCUMENT.to_owned());
        details.insert(
            EVIDENCE_DOCUMENT.to_owned(),
            format!("invalid evidence.json: {}", problems.document.join("; ")),
        );
    }
    for (pointer, errors) in &problems.entries {
        if !in_evidence_scope(scope, pointer) {
            continue;
        }
        // A required element with a malformed entry is reported as uncovered.
        if !required.contains(pointer) {
            malformed.push(pointer.clone());
        }
        details.insert(
            pointer.clone(),
            format!("invalid evidence.json entry: {}", errors.join("; ")),
        );
    }
    let mut evidence = PortEvidence {
        present: port.evidence_present,
        required: contract.required,
        covered: contract.covered,
        stale: None,
        malformed,
    };
    // Source checks of a sidecar with document problems may not have run.
    if let (Some(source), Some(spec_b), true, true) = (
        &options.port_source,
        &options.spec_b,
        port.evidence_present,
        problems.document.is_empty(),
    ) {
        let report = crate::standalone::run(&StandaloneOptions {
            spec: spec_b.clone(),
            evidence: PathBuf::from(&port.evidence_path_label),
            repo: source.clone(),
            strict: false,
        })
        .map_err(|err| ChangesError::PortSource {
            path: source.clone(),
            message: err.to_string(),
        })?;
        let covered: BTreeSet<&String> = evidence.covered.iter().collect();
        let mut stale_pointers = BTreeSet::new();
        for stale in report.stale {
            // Unsupported elements are already reported as uncovered, and
            // prose is outside the gate.
            if covered.contains(&stale.pointer) && in_evidence_scope(scope, &stale.pointer) {
                let detail = stale.detail.map_or_else(
                    || stale.reason.clone(),
                    |detail| format!("{}: {detail}", stale.reason),
                );
                details.insert(stale.pointer.clone(), detail);
                stale_pointers.insert(stale.pointer);
            }
        }
        evidence.stale = Some(stale_pointers.into_iter().collect());
    }
    Ok((evidence, details))
}

fn parameter_contract_pointers(
    change: &Change,
    from_document: &FingerprintDocument,
    to_document: &FingerprintDocument,
    from_view: &SpecView,
    to_view: &SpecView,
) -> Option<(Option<String>, Option<String>)> {
    let method = change.method.as_deref()?;
    let path = change.path.as_deref()?;
    let base = route_pointer(method, path);
    let rest = change.pointer.strip_prefix(&base)?;
    let rest = rest.strip_prefix("/parameters/")?;
    let (index, tail) = rest
        .split_once('/')
        .map_or((rest, None), |(index, tail)| (index, Some(tail)));
    let index: usize = index.parse().ok()?;
    // Changed/added deltas point at the newer fingerprint's sorted parameter
    // list; removed deltas point at the older one. Recover the parameter
    // identity from that side, then resolve each side's raw contract pointer.
    let source_document = if change.skip_after {
        from_document
    } else {
        to_document
    };
    let operation = source_document.operation(method, path)?;
    let parameter = operation.parameters.get(index)?;
    let with_tail = |pointer: String| match tail {
        Some(tail) => format!("{pointer}/{tail}"),
        None => pointer,
    };
    let before = parameter_pointer(
        from_view,
        method,
        path,
        &parameter.name,
        &parameter.location,
    )
    .map(with_tail);
    let after = parameter_pointer(to_view, method, path, &parameter.name, &parameter.location)
        .map(with_tail);
    Some((before, after))
}

fn scoped_fingerprint(
    document: &FingerprintDocument,
    operations: &BTreeSet<(String, String)>,
    schemas: &BTreeSet<String>,
) -> FingerprintDocument {
    let kept_operations: Vec<_> = document
        .operations
        .iter()
        .filter(|operation| {
            manifest_contains(
                operations,
                &(operation.method.clone(), operation.path.clone()),
            )
        })
        .cloned()
        .collect();
    let used_schemes: BTreeSet<String> = kept_operations
        .iter()
        .flat_map(|operation| operation.security.iter())
        .flat_map(|requirement| requirement.keys().cloned())
        .collect();
    FingerprintDocument {
        fingerprint: document.fingerprint,
        operations: kept_operations,
        schemas: document
            .schemas
            .iter()
            .filter(|(name, _)| schemas.contains(*name))
            .map(|(name, schema)| (name.clone(), schema.clone()))
            .collect(),
        path_item_refs: document
            .path_item_refs
            .iter()
            .filter(|(path, _)| operations.iter().any(|(_, op_path)| op_path == *path))
            .map(|(path, reference)| (path.clone(), reference.clone()))
            .collect(),
        security_schemes: document
            .security_schemes
            .iter()
            .filter(|(name, _)| used_schemes.contains(name.as_str()))
            .map(|(name, scheme)| (name.clone(), scheme.clone()))
            .collect(),
    }
}
