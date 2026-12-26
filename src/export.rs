//! `nasca export`: a contract bundle that needs no workspace (issue #136).
//!
//! The bundle holds the contract, its evidence, a source map from every
//! contract element to the line that supports it, and an operation index. It
//! is built from the current workspace, or from an existing
//! `openapi.yaml` + `evidence.json` pair.
//!
//! An export is refused when the contract and the sidecar disagree
//! ([`crate::core::bundle`]). Citations are re-verified only when exporting a
//! workspace: a pair may be exported without its source, and
//! `nasca verify --strict` checks it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::{App, AppError, EVIDENCE_FILENAME, OPENAPI_FILENAME};
use crate::brief::operation_schema_closure;
use crate::core::bundle::{
    Element, Entry, Name, Row, effective_parameters, effective_security, gaps, operation_keys,
    operation_pointers, orphans, source_map,
};
use crate::core::fingerprint::resolve_local_ref;
use crate::fingerprint::fingerprint;
use crate::io::bundle_dir::{BundleDirError, write_new_dir};
use crate::io::pointer::{STATIC_FALLBACK_POINTER, route_pointer};
use crate::io::sha256::sha256_hex;
use crate::signing::{ManifestSignature, SecretKey, list_files, manifest_json, sign};
use crate::standalone::{EvidenceCitation, StandaloneError, contract_elements, load_sidecar};

/// Version of the bundle's own files, `MAJOR.MINOR`.
pub const BUNDLE_FORMAT_VERSION: &str = "1.0";

/// Published JSON Schema of `manifest.json`, `source-map.json` and
/// `operations.json`.
pub const BUNDLE_SCHEMA_URL: &str = "https://vimanam.dev/nasca/schemas/bundle-v1.schema.json";

const HTTP_METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// Where the contract comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportSource {
    /// The workspace of a repository; stored citations are re-verified.
    Workspace(PathBuf),
    /// An existing contract and its evidence sidecar.
    Files {
        /// Path of the OpenAPI document.
        spec: PathBuf,
        /// Path of the evidence sidecar.
        evidence: PathBuf,
    },
}

/// `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    /// Schema URL.
    #[serde(rename = "$schema")]
    pub schema: String,
    /// Bundle format version.
    pub format_version: String,
    /// Nasca version that wrote the bundle.
    pub nasca_version: String,
    /// Repository directory name, when exported from a workspace.
    pub repo: Option<String>,
    /// Source commit recorded in the evidence sidecar.
    pub commit: Option<String>,
    /// Assembly time recorded in the evidence sidecar.
    pub generated_at: Option<String>,
    /// SHA-256 of the bundled `openapi.yaml`.
    pub spec_sha256: String,
    /// SHA-256 of the bundled `evidence.json`.
    pub evidence_sha256: String,
    /// SHA-256 of every file of the bundle but this one, by name.
    pub files: BTreeMap<String, String>,
    /// Signature over the manifest without this member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<ManifestSignature>,
}

/// One element of `source-map.json`. The location is absent when the evidence
/// has no citation, as for an uncited `inferred` description.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMapEntry {
    /// Element kind (`operation`, `parameter`, `schemaProperty`, ...).
    pub element_kind: String,
    /// Evidence grade: `inferred`, `cited`, `static` or `observed:N`.
    pub grade: String,
    /// Repository-relative cited file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// First cited line, 1-based.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    /// Last cited line, inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
}

/// `source-map.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceMap {
    /// Schema URL.
    #[serde(rename = "$schema")]
    pub schema: String,
    /// Bundle format version.
    pub format_version: String,
    /// Contract elements by canonical pointer.
    pub elements: BTreeMap<String, SourceMapEntry>,
}

/// One operation of `operations.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BundleOperation {
    /// Uppercase HTTP method.
    pub method: String,
    /// OpenAPI path template.
    pub path: String,
    /// Workspace task id (`route:METHOD /path`).
    pub task_id: String,
    /// Source-map pointers of the operation's own elements, sorted.
    pub pointers: Vec<String>,
    /// Component schemas the operation reaches, directly or through others.
    pub schemas: Vec<String>,
    /// Parameters in force, as the contract states them: the operation's own,
    /// then those of its path item that it does not override.
    pub parameters: Value,
    /// Request body, or null.
    pub request_body: Value,
    /// Responses by status.
    pub responses: Value,
    /// Security requirements in force: the operation's own, or the document's.
    /// Null when the contract states none.
    pub security: Value,
}

/// `operations.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperationIndex {
    /// Schema URL.
    #[serde(rename = "$schema")]
    pub schema: String,
    /// Bundle format version.
    pub format_version: String,
    /// Operations by `operationId`, or by `METHOD /path` when the id is
    /// missing, not unique, or the `METHOD /path` of an operation.
    pub operations: BTreeMap<String, BundleOperation>,
}

/// A complete bundle in memory.
#[derive(Debug, Clone, PartialEq)]
pub struct Bundle {
    /// `manifest.json`.
    pub manifest: BundleManifest,
    /// `source-map.json`.
    pub source_map: SourceMap,
    /// `operations.json`.
    pub operations: OperationIndex,
    /// `openapi.yaml`, unchanged.
    pub openapi: String,
    /// `evidence.json`, unchanged.
    pub evidence: String,
}

/// Result of `nasca export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExportResult {
    /// Bundle directory.
    pub out_dir: PathBuf,
    /// The written manifest.
    pub manifest: BundleManifest,
    /// Written file names, sorted.
    pub files: Vec<String>,
    /// Number of operations.
    pub operations: usize,
    /// Number of source-map elements.
    pub elements: usize,
}

/// Failure of an export.
#[derive(Debug)]
pub enum ExportError {
    /// Workspace failure, including stale citations.
    App(AppError),
    /// The contract or sidecar cannot be read or parsed.
    Input(StandaloneError),
    /// The sidecar violates its schema.
    InvalidEvidence(Vec<String>),
    /// The contract and the sidecar disagree.
    Inconsistent {
        /// Contract elements without evidence.
        missing: Vec<String>,
        /// Evidence for elements that are not in the contract.
        orphaned: Vec<String>,
    },
    /// The bundle cannot be written.
    Output(BundleDirError),
}

impl ExportError {
    /// Stable CLI error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::App(_) => "app_error",
            Self::Input(_) => "invalid_contract",
            Self::InvalidEvidence(_) => "invalid_evidence",
            Self::Inconsistent { .. } => "inconsistent_evidence",
            Self::Output(BundleDirError::Output { .. }) => "output_exists",
            Self::Output(BundleDirError::Io(_)) => "io_error",
        }
    }
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::App(err) => write!(f, "{err}"),
            Self::Input(err) => write!(f, "{err}"),
            Self::InvalidEvidence(errors) => {
                write!(f, "invalid evidence.json: {}", errors.join("; "))
            }
            Self::Inconsistent { missing, orphaned } => {
                f.write_str("the contract and evidence.json disagree")?;
                for (label, pointers) in [
                    ("without evidence", missing),
                    ("evidence for unknown elements", orphaned),
                ] {
                    if let Some(first) = pointers.first() {
                        write!(f, "; {label}: {first}")?;
                        if pointers.len() > 1 {
                            write!(f, " and {} more", pointers.len() - 1)?;
                        }
                    }
                }
                f.write_str(" (run `nasca verify --strict` on the pair for the full list)")
            }
            Self::Output(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for ExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::App(err) => Some(err),
            Self::Input(err) => Some(err),
            Self::Output(err) => Some(err),
            Self::InvalidEvidence(_) | Self::Inconsistent { .. } => None,
        }
    }
}

/// Build a bundle, sign it when a key is given, and write it to a new or empty
/// directory.
///
/// # Errors
///
/// See [`ExportError`].
pub fn run(
    source: &ExportSource,
    out: &Path,
    key: Option<&SecretKey>,
) -> Result<ExportResult, ExportError> {
    let mut bundle = build(source)?;
    if let Some(key) = key {
        sign(&mut bundle.manifest, key);
    }
    let files = bundle.files();
    write_new_dir(out, &files).map_err(ExportError::Output)?;
    Ok(ExportResult {
        out_dir: out.to_path_buf(),
        files: files.into_keys().collect(),
        operations: bundle.operations.operations.len(),
        elements: bundle.source_map.elements.len(),
        manifest: bundle.manifest,
    })
}

/// Read the source and build the bundle in memory.
///
/// # Errors
///
/// See [`ExportError`].
pub fn build(source: &ExportSource) -> Result<Bundle, ExportError> {
    let read = |path: &Path| {
        fs::read_to_string(path).map_err(|source| {
            ExportError::Input(StandaloneError::Io {
                path: path.to_path_buf(),
                source,
            })
        })
    };
    match source {
        ExportSource::Workspace(repo) => {
            let app = App::open(repo).map_err(ExportError::App)?;
            let (openapi, evidence) = app.verified_outputs().map_err(ExportError::App)?;
            from_workspace(openapi, evidence, repo)
        }
        ExportSource::Files { spec, evidence } => {
            from_documents(read(spec)?, read(evidence)?, None, spec, evidence)
        }
    }
}

/// The bundle of the documents that a workspace assembles to.
pub(crate) fn from_workspace(
    openapi: String,
    evidence: String,
    repo: &Path,
) -> Result<Bundle, ExportError> {
    let name = fs::canonicalize(repo)
        .ok()
        .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()));
    from_documents(
        openapi,
        evidence,
        name,
        Path::new(OPENAPI_FILENAME),
        Path::new(EVIDENCE_FILENAME),
    )
}

pub(crate) fn from_documents(
    openapi: String,
    evidence: String,
    repo: Option<String>,
    spec_path: &Path,
    evidence_path: &Path,
) -> Result<Bundle, ExportError> {
    let invalid_spec = |message: String| {
        ExportError::Input(StandaloneError::SpecYaml {
            path: spec_path.to_path_buf(),
            message,
        })
    };
    let yaml: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&openapi).map_err(|err| invalid_spec(err.to_string()))?;
    let contract: Value =
        serde_json::to_value(&yaml).map_err(|err| invalid_spec(err.to_string()))?;
    if !contract.get("paths").is_some_and(Value::is_object) {
        return Err(invalid_spec("the document has no paths object".to_owned()));
    }
    let sidecar = load_sidecar(evidence.as_bytes(), evidence_path)
        .map_err(ExportError::Input)?
        .map_err(ExportError::InvalidEvidence)?;

    let operations = contract_operations(&contract);
    let owners: BTreeSet<&str> = operations
        .iter()
        .map(|operation| operation.pointer.as_str())
        .collect();
    let mut kinds = BTreeMap::new();
    let mut elements: Vec<Element<String>> = contract_elements(&yaml)
        .into_iter()
        .map(|element| {
            kinds.insert(element.pointer.clone(), element.kind);
            Element {
                owner: owner_of(&element.pointer, &owners),
                required: element.required,
                pointer: element.pointer,
            }
        })
        .collect();
    // An operation behind a path-item `$ref` has no elements of its own, so
    // it is missing evidence rather than left out.
    for pointer in &owners {
        if !kinds.contains_key(*pointer) {
            kinds.insert((*pointer).to_owned(), "operation");
            elements.push(Element {
                pointer: (*pointer).to_owned(),
                owner: Some((*pointer).to_owned()),
                required: true,
            });
        }
    }
    let entries: Vec<Entry<String, String, EvidenceCitation>> = sidecar
        .elements
        .into_iter()
        .map(|(pointer, element)| Entry {
            pointer,
            grade: element.evidence,
            citation: element.citation,
        })
        .collect();
    let rows = source_map(&elements, &entries).ok_or_else(|| ExportError::Inconsistent {
        missing: gaps(&elements, &entries),
        orphaned: orphans(&elements, &entries),
    })?;

    let provenance = sidecar.provenance;
    let manifest = BundleManifest {
        schema: BUNDLE_SCHEMA_URL.to_owned(),
        format_version: BUNDLE_FORMAT_VERSION.to_owned(),
        nasca_version: env!("CARGO_PKG_VERSION").to_owned(),
        repo,
        commit: provenance
            .as_ref()
            .map(|provenance| provenance.commit.clone())
            .filter(|commit| !commit.is_empty()),
        generated_at: provenance.map(|provenance| provenance.generated_at),
        spec_sha256: sha256_hex(openapi.as_bytes()),
        evidence_sha256: sha256_hex(evidence.as_bytes()),
        files: BTreeMap::new(),
        signature: None,
    };
    let mut bundle = Bundle {
        operations: index_operations(&contract, operations, &rows),
        source_map: SourceMap {
            schema: BUNDLE_SCHEMA_URL.to_owned(),
            format_version: BUNDLE_FORMAT_VERSION.to_owned(),
            elements: rows
                .into_iter()
                .map(|row| {
                    let citation = row.citation;
                    let entry = SourceMapEntry {
                        element_kind: kinds.get(&row.pointer).copied().unwrap_or("").to_owned(),
                        grade: row.grade,
                        start_line: citation.as_ref().map(|citation| citation.start_line),
                        end_line: citation.as_ref().map(|citation| citation.end_line),
                        file: citation.map(|citation| citation.file),
                    };
                    (row.pointer, entry)
                })
                .collect(),
        },
        manifest,
        openapi,
        evidence,
    };
    let files = bundle.files();
    list_files(&mut bundle.manifest, &files);
    Ok(bundle)
}

/// One operation of the contract document.
pub(crate) struct ContractOperation<'a> {
    pub(crate) pointer: String,
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) body: &'a Value,
    /// Parameters shared by the operations of the path.
    pub(crate) path_parameters: Option<&'a Value>,
}

/// A path item and the items that its `$ref` leads to in this document, in that
/// order. OpenAPI 3.1 lets an item have members beside its `$ref`.
pub(crate) fn path_item_layers<'a>(contract: &'a Value, item: &'a Value) -> Vec<&'a Value> {
    let mut layers = vec![item];
    let mut last = item;
    while let Some(next) = last
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|reference| contract.pointer(reference.strip_prefix('#')?))
        && !layers.iter().any(|layer| std::ptr::eq(*layer, next))
    {
        layers.push(next);
        last = next;
    }
    layers
}

/// Every operation, including the static fallback extension. Members beside the
/// `$ref` of a path item are left out, as in the contract's fingerprint.
fn contract_operations(contract: &Value) -> Vec<ContractOperation<'_>> {
    operations_of(contract, |item| vec![resolve_local_ref(contract, item, 0)])
}

/// [`contract_operations`] with those beside the `$ref` of a path item.
pub(crate) fn all_operations(contract: &Value) -> Vec<ContractOperation<'_>> {
    operations_of(contract, |item| path_item_layers(contract, item))
}

fn operations_of<'a>(
    contract: &'a Value,
    layers: impl Fn(&'a Value) -> Vec<&'a Value>,
) -> Vec<ContractOperation<'a>> {
    let mut operations = Vec::new();
    for (path, item) in contract
        .get("paths")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let layers = layers(item);
        let member = |key: &str| layers.iter().find_map(|layer| layer.get(key));
        for method in HTTP_METHODS {
            if let Some(body) = member(method) {
                let method = method.to_ascii_uppercase();
                operations.push(ContractOperation {
                    pointer: route_pointer(&method, path),
                    method,
                    path: path.clone(),
                    body,
                    path_parameters: member("parameters"),
                });
            }
        }
    }
    if let Some(body) = contract.pointer(STATIC_FALLBACK_POINTER) {
        let text = |key: &str, default: &str| {
            body.get(key)
                .and_then(Value::as_str)
                .unwrap_or(default)
                .to_owned()
        };
        operations.push(ContractOperation {
            pointer: STATIC_FALLBACK_POINTER.to_owned(),
            method: text("method", "GET"),
            path: text("path", "/*"),
            body,
            path_parameters: None,
        });
    }
    operations
}

/// The operation whose pointer is `pointer` or one of its parents.
fn owner_of(pointer: &str, operations: &BTreeSet<&str>) -> Option<String> {
    let mut candidate = pointer;
    loop {
        if operations.contains(candidate) {
            return Some(candidate.to_owned());
        }
        candidate = &candidate[..candidate.rfind('/')?];
    }
}

/// The operation's parameters and those it inherits from its path item.
/// References are kept as written, and resolved only to compare parameters.
fn parameters_in_force(contract: &Value, operation: &ContractOperation<'_>) -> Value {
    Value::Array(
        indexed_parameters(contract, operation.body, operation.path_parameters)
            .into_iter()
            .map(|(parameter, _)| parameter)
            .collect(),
    )
}

/// The parameters in force, each with its index in the operation's own list, or
/// `None` when it comes from the path item.
pub(crate) fn indexed_parameters(
    contract: &Value,
    operation: &Value,
    path_parameters: Option<&Value>,
) -> Vec<(Value, Option<usize>)> {
    let list = |value: Option<&Value>, own: bool| -> Vec<(Value, Option<usize>)> {
        value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, parameter)| (parameter.clone(), own.then_some(index)))
            .collect()
    };
    let key = |(parameter, _): &(Value, Option<usize>)| {
        let resolved = resolve_local_ref(contract, parameter, 0);
        let text = |name: &str| resolved.get(name).and_then(Value::as_str);
        match (text("in"), text("name")) {
            (Some(location), Some(name)) => (location.to_owned(), name.to_owned()),
            // Not identifiable, so it overrides only an exact copy.
            _ => (String::new(), parameter.to_string()),
        }
    };
    effective_parameters(
        &list(operation.get("parameters"), true),
        &list(path_parameters, false),
        key,
    )
}

/// The security that applies to an operation, or null.
fn security_in_force(contract: &Value, operation: &Value) -> Value {
    let stated = |value: &Value| value.get("security").filter(|v| !v.is_null()).cloned();
    effective_security(stated(operation), stated(contract)).unwrap_or(Value::Null)
}

fn index_operations(
    contract: &Value,
    operations: Vec<ContractOperation<'_>>,
    rows: &[Row<String, String, EvidenceCitation>],
) -> OperationIndex {
    let document = fingerprint(contract);
    let mut names: Vec<Name<String>> = operations
        .iter()
        .map(|operation| Name {
            route: format!("{} {}", operation.method, operation.path),
            id: operation
                .body
                .get("operationId")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
        .collect();
    // The static fallback comes last. Only its route can repeat another's.
    if let Some((last, others)) = names.split_last_mut()
        && others.iter().any(|name| name.route == last.route)
    {
        STATIC_FALLBACK_POINTER.clone_into(&mut last.route);
    }
    let keys = operation_keys(&names);
    let part = |operation: &ContractOperation<'_>, key: &str| {
        operation.body.get(key).cloned().unwrap_or(Value::Null)
    };
    let mut index = BTreeMap::new();
    for (operation, key) in operations.into_iter().zip(keys) {
        let route = format!("{} {}", operation.method, operation.path);
        let schemas = document
            .operation(&operation.method, &operation.path)
            .map(|shape| operation_schema_closure(&document, shape))
            .unwrap_or_default();
        index.insert(
            key,
            BundleOperation {
                task_id: format!("route:{route}"),
                pointers: operation_pointers(&operation.pointer, rows),
                schemas: schemas.into_iter().collect(),
                parameters: parameters_in_force(contract, &operation),
                request_body: part(&operation, "requestBody"),
                responses: operation
                    .body
                    .get("responses")
                    .filter(|responses| !responses.is_null())
                    .cloned()
                    .unwrap_or_else(|| Value::Object(serde_json::Map::new())),
                security: security_in_force(contract, operation.body),
                method: operation.method,
                path: operation.path,
            },
        );
    }
    OperationIndex {
        schema: BUNDLE_SCHEMA_URL.to_owned(),
        format_version: BUNDLE_FORMAT_VERSION.to_owned(),
        operations: index,
    }
}

impl Bundle {
    /// Every file name and its exact contents.
    #[must_use]
    pub fn files(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("README.md".to_owned(), self.readme()),
            (EVIDENCE_FILENAME.to_owned(), self.evidence.clone()),
            ("manifest.json".to_owned(), manifest_json(&self.manifest)),
            (OPENAPI_FILENAME.to_owned(), self.openapi.clone()),
            (
                "operations.json".to_owned(),
                manifest_json(&self.operations),
            ),
            (
                "source-map.json".to_owned(),
                manifest_json(&self.source_map),
            ),
        ])
    }

    fn readme(&self) -> String {
        let commit = self.manifest.commit.as_deref().unwrap_or("not recorded");
        format!(
            "# API contract bundle\n\
             \n\
             {} operation(s), {} contract element(s). Source commit: {commit}.\n\
             \n\
             | File | Contents |\n\
             | --- | --- |\n\
             | `openapi.yaml` | The wire contract (OpenAPI 3.1). |\n\
             | `evidence.json` | The evidence grade and citation of every element. |\n\
             | `source-map.json` | Contract pointer to file, lines, kind and grade. |\n\
             | `operations.json` | Each operation with its pointers, schemas and wire shapes. |\n\
             | `manifest.json` | Versions, source commit, SHA-256 of every other file, and the signature, if any. |\n\
             \n\
             ## How to use it\n\
             \n\
             1. Check the bundle: `nasca verify --bundle DIR --trusted-keys FILE` checks the\n\
             \x20  signature and every file, with your own copy of the signer's public key.\n\
             \x20  Without a signature, compare the files with `files` in `manifest.json`.\n\
             2. Pick an operation in `operations.json`.\n\
             3. Look up each of its `pointers` in `source-map.json` to find the lines of the\n\
             \x20  original source, at the source commit, that state it.\n\
             4. Look up `/components/schemas/<name>` for each of its `schemas`.\n\
             \n\
             `parameters` and `security` are what applies to the operation. They include\n\
             what the contract states for the whole path or document. That has no evidence\n\
             of its own, so no pointer refers to it.\n\
             \n\
             Pointers follow RFC 6901, except that an operation is one token:\n\
             `/paths/GET ~1users~1{{id}}`.\n\
             \n\
             ## What is not in it\n\
             \n\
             This is the wire contract, not the behaviour behind it. The bundle does not\n\
             describe business rules, side effects, ordering, performance, or errors the\n\
             contract does not state. It contains no source code, only locations. `inferred`\n\
             text was written by a model and has no citation.\n",
            self.operations.operations.len(),
            self.source_map.elements.len(),
        )
    }
}
