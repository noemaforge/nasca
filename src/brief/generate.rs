use super::closure::{
    closure_with_cycles, collect_operation_elements, collect_schema_elements, raw_operation,
    raw_path_item, resolve_pointer, schema_references, transitive_closure,
};
use super::manifest::{
    BRIEF_VERSION, BriefError, BriefManifest, ManifestOperation, NAMING_MANDATE, RevisionPin,
};
use super::markdown::{BriefBundle, OperationBrief, SharedSchemaBrief};
use crate::app::{App, NASCA_VERSION, VerifiedContract};
use crate::core::brief::acceptance_checklist;
use crate::core::fingerprint::path_item_member;
use crate::core::fragment::SchemaFragment;
use crate::fingerprint::{FINGERPRINT_VERSION, OperationFingerprint, PROSE_FIELDS, fingerprint};
use crate::io::openapi_emit::PointerEvidence;
use crate::io::pointer::{route_pointer, schema_pointer};
use crate::io::probe_plan::{GeneratedProbeStep, generate_probe_plan};
use crate::io::sha256::sha256_hex;
use crate::signing::{SecretKey, list_files, sign};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Options for `nasca port brief`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefOptions {
    /// Output bundle directory.
    pub out: PathBuf,
    /// OperationId, `METHOD /path`, canonical pointer, or slug selectors.
    pub operations: Vec<String>,
    /// Embed generated per-operation probe steps.
    pub probe_steps: bool,
    /// Secret key file to sign the manifest with.
    pub sign_key: Option<PathBuf>,
}

/// Successful brief generation summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefResult {
    /// Bundle root.
    pub out_dir: PathBuf,
    /// Generated manifest (including exact gate scope).
    pub manifest: BriefManifest,
    /// Number of shared schema files.
    pub shared_schemas: usize,
    /// Total files written.
    pub files: usize,
}

/// Generate and write briefs for the workspace at `repo`.
pub fn run(repo: &Path, options: &BriefOptions) -> Result<BriefResult, BriefError> {
    let key = options
        .sign_key
        .as_deref()
        .map(SecretKey::read)
        .transpose()
        .map_err(BriefError::Signing)?;
    let app = App::open(repo)?;
    let input = app.verified_contract_for_brief()?;
    let mut bundle = generate(&input, &options.operations, options.probe_steps)?;
    if let Some(key) = &key {
        sign(&mut bundle.manifest, key);
    }
    let files = bundle.files().len();
    let shared_schemas = bundle.shared_schemas.len();
    bundle.write_to(&options.out)?;
    Ok(BriefResult {
        out_dir: options.out.clone(),
        manifest: bundle.manifest,
        shared_schemas,
        files,
    })
}

/// Generate a deterministic bundle from re-verified workspace data.
pub fn generate(
    input: &VerifiedContract,
    selectors: &[String],
    include_probe_steps: bool,
) -> Result<BriefBundle, BriefError> {
    let contract: Value =
        serde_yaml_ng::from_str(&input.yaml).map_err(|err| BriefError::Yaml(err.to_string()))?;
    let document = fingerprint(&contract);
    let revision = RevisionPin {
        commit: input.commit.clone(),
        spec_sha256: sha256_hex(input.yaml.as_bytes()),
        nasca_version: NASCA_VERSION.to_owned(),
        fingerprint_version: FINGERPRINT_VERSION,
    };
    let evidence: BTreeMap<String, &PointerEvidence> = input
        .evidence
        .iter()
        .map(|entry| (entry.pointer.clone(), entry))
        .collect();

    let mut all: Vec<(ManifestOperation, &OperationFingerprint)> = document
        .operations
        .iter()
        .map(|operation| {
            (
                ManifestOperation {
                    method: operation.method.clone(),
                    path: operation.path.clone(),
                    operation_id: operation.operation_id.clone(),
                    slug: operation_slug(&operation.method, &operation.path),
                    pointer: route_pointer(&operation.method, &operation.path),
                },
                operation,
            )
        })
        .collect();
    assign_unique_slugs(&mut all);
    if all.is_empty() {
        return Err(BriefError::EmptySelection);
    }
    let selected = select_operations(&all, selectors)?;
    if selected.is_empty() {
        return Err(BriefError::EmptySelection);
    }

    let generated_probes = if include_probe_steps {
        let schemas: BTreeMap<String, SchemaFragment> = input
            .schemas
            .iter()
            .map(|schema| (schema.name.clone(), schema.clone()))
            .collect();
        Some(generate_probe_plan(&input.routes, &schemas)?)
    } else {
        None
    };

    let mut operations = Vec::new();
    let mut schema_roots = Vec::new();
    for (manifest, fingerprint) in selected {
        let raw = raw_operation(&contract, &manifest.method, &manifest.path).ok_or_else(|| {
            BriefError::Yaml(format!(
                "fingerprint operation {} is absent from contract",
                manifest.key()
            ))
        })?;
        let path_parameters =
            path_item_member(&raw_path_item(&contract, &manifest.path), "parameters");
        let roots = schema_references(raw, &manifest.pointer)?;
        let closure = transitive_closure(&contract, &roots)?;
        schema_roots.extend(roots);

        let mut elements = Vec::new();
        collect_operation_elements(
            raw,
            path_parameters,
            &manifest.path,
            &manifest.pointer,
            &evidence,
            &mut elements,
        )?;
        let probe_steps = match &generated_probes {
            Some(plan) => {
                let steps: Vec<GeneratedProbeStep> = plan
                    .probe_steps
                    .iter()
                    .filter(|step| {
                        step.method == manifest.method && step.operation_path == manifest.path
                    })
                    .cloned()
                    .collect();
                if steps.is_empty() {
                    return Err(BriefError::MissingProbeStep {
                        operation: manifest.key(),
                    });
                }
                steps
            }
            None => Vec::new(),
        };
        let statuses = fingerprint
            .responses
            .iter()
            .map(|response| response.status.clone())
            .collect();
        let mut content_types = BTreeSet::new();
        if let Some(body) = &fingerprint.request_body {
            content_types.extend(body.content.keys().cloned());
        }
        for response in &fingerprint.responses {
            content_types.extend(response.content.keys().cloned());
        }
        operations.push(OperationBrief {
            brief_version: BRIEF_VERSION,
            slug: manifest.slug.clone(),
            revision: revision.clone(),
            method: manifest.method.clone(),
            path: manifest.path.clone(),
            operation_id: manifest.operation_id.clone(),
            pointer: manifest.pointer.clone(),
            naming_mandate: NAMING_MANDATE.to_owned(),
            parameters: fingerprint.parameters.clone(),
            request_body: fingerprint.request_body.clone(),
            responses: fingerprint.responses.clone(),
            statuses,
            content_types: content_types.into_iter().collect(),
            security: fingerprint.security.clone(),
            shared_schemas: closure.into_iter().collect(),
            acceptance_checklist: acceptance_checklist((*fingerprint).clone()),
            prose_fields: PROSE_FIELDS
                .iter()
                .map(|field| (*field).to_owned())
                .collect(),
            elements,
            probe_steps,
        });
    }

    let (all_schemas, cycle_markers) = closure_with_cycles(&contract, &schema_roots)?;
    let mut shared_schemas = BTreeMap::new();
    for name in all_schemas {
        let pointer = schema_pointer(&name);
        let schema =
            resolve_pointer(&contract, &pointer).ok_or_else(|| BriefError::DanglingRef {
                pointer: pointer.clone(),
                target: name.clone(),
            })?;
        let mut elements = Vec::new();
        collect_schema_elements(schema, &pointer, &evidence, &mut elements)?;
        shared_schemas.insert(
            name.clone(),
            SharedSchemaBrief {
                brief_version: BRIEF_VERSION,
                name: name.clone(),
                pointer,
                revision: revision.clone(),
                schema: schema.clone(),
                cycle_markers: cycle_markers.get(&name).cloned().unwrap_or_default(),
                elements,
            },
        );
    }

    let manifest = BriefManifest {
        brief_version: BRIEF_VERSION,
        fingerprint_version: FINGERPRINT_VERSION,
        nasca_version: revision.nasca_version.clone(),
        commit: revision.commit.clone(),
        spec_sha256: revision.spec_sha256.clone(),
        operations: operations
            .iter()
            .map(|operation| ManifestOperation {
                method: operation.method.clone(),
                path: operation.path.clone(),
                operation_id: operation.operation_id.clone(),
                slug: operation.slug.clone(),
                pointer: operation.pointer.clone(),
            })
            .collect(),
        files: BTreeMap::new(),
        signature: None,
    };
    let mut bundle = BriefBundle {
        manifest,
        operations,
        shared_schemas,
    };
    let files = bundle.files();
    list_files(&mut bundle.manifest, &files);
    Ok(bundle)
}

pub(super) fn assign_unique_slugs(operations: &mut [(ManifestOperation, &OperationFingerprint)]) {
    let mut used = BTreeSet::new();
    for (operation, _) in operations {
        let base = operation.slug.clone();
        if used.insert(base.clone()) {
            continue;
        }
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{base}-{suffix}");
            if used.insert(candidate.clone()) {
                operation.slug = candidate;
                break;
            }
            suffix += 1;
        }
    }
}

pub(super) fn select_operations<'a>(
    all: &'a [(ManifestOperation, &OperationFingerprint)],
    selectors: &[String],
) -> Result<Vec<&'a (ManifestOperation, &'a OperationFingerprint)>, BriefError> {
    if selectors.is_empty() {
        return Ok(all.iter().collect());
    }
    let available = all.iter().map(|(operation, _)| operation.key()).collect();
    let mut selected = BTreeSet::new();
    for selector in selectors {
        let matches: Vec<usize> = all
            .iter()
            .enumerate()
            .filter(|(_, (operation, _))| selector_matches(selector, operation))
            .map(|(index, _)| index)
            .collect();
        match matches.as_slice() {
            [] => {
                return Err(BriefError::UnknownSelector {
                    selector: selector.clone(),
                    available,
                });
            }
            [index] => {
                selected.insert(*index);
            }
            _ => {
                return Err(BriefError::AmbiguousSelector {
                    selector: selector.clone(),
                    matches: matches.iter().map(|index| all[*index].0.key()).collect(),
                });
            }
        }
    }
    Ok(selected.into_iter().map(|index| &all[index]).collect())
}

pub(super) fn selector_matches(selector: &str, operation: &ManifestOperation) -> bool {
    if operation.operation_id.as_deref() == Some(selector)
        || operation.pointer == selector
        || operation.slug == selector
    {
        return true;
    }
    selector.split_once(' ').is_some_and(|(method, path)| {
        method.eq_ignore_ascii_case(&operation.method) && path == operation.path
    })
}

/// Deterministic method+path slug used for brief filenames.
#[must_use]
pub fn operation_slug(method: &str, path: &str) -> String {
    let mut parts = vec![method.to_ascii_lowercase()];
    for segment in path.split('/') {
        let mut part = String::new();
        let mut last_dash = false;
        for ch in segment.chars() {
            if ch.is_ascii_alphanumeric() {
                part.push(ch.to_ascii_lowercase());
                last_dash = false;
            } else if !last_dash && !part.is_empty() {
                part.push('-');
                last_dash = true;
            }
        }
        while part.ends_with('-') {
            part.pop();
        }
        if !part.is_empty() {
            parts.push(part);
        }
    }
    if parts.len() == 1 {
        parts.push("root".to_owned());
    }
    parts.join("-")
}
