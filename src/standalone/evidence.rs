use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::core::evidence::Evidence;
use crate::io::citation_reader::MAX_SPAN_LINE_DIFF;
use crate::io::openapi_emit::{EVIDENCE_SCHEMA_URL, EvidenceProvenance, OBSERVED_EXAMPLE};
use crate::io::pointer::append_token;

use super::types::{EvidenceCitation, EvidenceElement, StandaloneError};

pub(super) struct ParsedEvidence {
    pub(super) provenance: Option<EvidenceProvenance>,
    pub(super) elements: BTreeMap<String, EvidenceElement>,
    /// Every pointer key present in the raw document, including entries that
    /// failed structural validation (so coverage does not report them as
    /// missing on top of their validation error).
    pub(super) present: BTreeSet<String>,
    /// The pointers of the recorded examples, when the document has a list.
    pub(super) examples: Option<BTreeSet<String>>,
    /// Problems of the document itself.
    pub(super) errors: Vec<String>,
    /// Problems of each malformed entry.
    pub(super) malformed: BTreeMap<String, Vec<String>>,
    /// A root-level problem means nothing else in the document can be
    /// trusted; element-level problems are reported and the rest kept.
    pub(super) fatal: bool,
}

impl ParsedEvidence {
    pub(super) fn all_errors(&self) -> Vec<String> {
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

pub(super) fn parse_evidence(bytes: &[u8], path: &Path) -> Result<ParsedEvidence, StandaloneError> {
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

pub(super) fn validate_evidence(value: &serde_json::Value) -> ParsedEvidence {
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
pub(super) fn example_pointer(response: &str, name: &str) -> String {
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

pub(super) fn validate_citation(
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

pub(super) fn valid_evidence_pointer(pointer: &str) -> bool {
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

pub(super) fn parse_grade(value: &str) -> Option<Evidence> {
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
