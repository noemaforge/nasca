use super::diff::{OperationKey, Operations, SpecView, resolve_json_ref};
use super::evidence::strip_schema_keywords;
use super::load::{LoadedSide, TempDir};
use super::report::Change;
use super::schema_diff::compact_json;
use super::types::{ChangesError, ChangesOptions, Severity};
use crate::io::pointer::{append_token, route_pointer, schema_pointer};
use crate::io::vimanam::{VimanamOptions, detect_diff, diff_json};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;

// ---------------------------------------------------------------------------
// Optional Vimanam diff
// ---------------------------------------------------------------------------

pub(super) struct MappedVimanam {
    pub(super) version: String,
    pub(super) changes: Vec<Change>,
    pub(super) operations: Operations,
}

#[derive(Debug, Deserialize)]
pub(super) struct VimanamDiffDocument {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    generator: Option<VimanamGenerator>,
    #[serde(default)]
    summary: Option<VimanamDiffSummary>,
    #[serde(default)]
    changes: Vec<VimanamDiffChange>,
}

#[derive(Debug, Deserialize)]
struct VimanamGenerator {
    #[serde(default)]
    version: String,
}

#[derive(Debug, Deserialize, Default)]
struct VimanamDiffSummary {
    #[serde(default)]
    operations_added: usize,
    #[serde(default)]
    operations_removed: usize,
    #[serde(default)]
    operations_changed: usize,
}

#[derive(Debug, Deserialize)]
struct VimanamDiffChange {
    #[serde(default)]
    id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    severity: String,
    #[serde(default)]
    native: Option<VimanamNative>,
    #[serde(default)]
    native_kind: Option<String>,
    #[serde(default)]
    details: Value,
    #[serde(default)]
    same_edit_as: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct VimanamNative {
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    parameter_in: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    pointer: Option<String>,
}

pub(super) fn try_vimanam_diff(
    options: &ChangesOptions,
    from_side: &LoadedSide,
    to_side: &LoadedSide,
    from_view: &SpecView,
    to_view: &SpecView,
    warnings: &mut Vec<String>,
) -> Result<Option<MappedVimanam>, ChangesError> {
    let mut vimanam_options = VimanamOptions::default();
    if let Some(binary) = &options.vimanam {
        vimanam_options = vimanam_options.with_binary(binary);
    }
    let status = detect_diff(&vimanam_options);
    if !status.is_ready() {
        warnings.push(
            status
                .degradation_reason()
                .unwrap_or_else(|| "vimanam diff is unavailable".to_owned()),
        );
        return Ok(None);
    }
    let version = status.version().unwrap_or("unknown").to_owned();
    // Stage the two documents outside the repository: --spec mode must not
    // write into the repo at all.
    let staging = TempDir::new("nasca-changes-vimanam")?;
    let old_path = staging.path().join("from.openapi.json");
    let new_path = staging.path().join("to.openapi.json");
    fs::write(&old_path, serde_json::to_vec_pretty(&from_side.spec)?)?;
    fs::write(&new_path, serde_json::to_vec_pretty(&to_side.spec)?)?;
    let bytes = match diff_json(&vimanam_options, &old_path, &new_path) {
        Ok(bytes) => bytes,
        Err(err) => {
            warnings.push(format!(
                "vimanam diff failed ({err}); using Nasca's own diff"
            ));
            return Ok(None);
        }
    };
    let document = match parse_vimanam_diff(&bytes) {
        Ok(document) => document,
        Err(reason) => {
            warnings.push(format!(
                "vimanam diff output rejected ({reason}); using Nasca's own diff"
            ));
            return Ok(None);
        }
    };
    let changes = map_vimanam_changes(&document, from_view, to_view);
    let operations = document
        .summary
        .as_ref()
        .map_or_else(Operations::default, |summary| Operations {
            added: summary.operations_added,
            removed: summary.operations_removed,
            changed: summary.operations_changed,
        });
    let version = document
        .generator
        .as_ref()
        .filter(|generator| !generator.version.is_empty())
        .map_or(version, |generator| generator.version.clone());
    Ok(Some(MappedVimanam {
        version,
        changes,
        operations,
    }))
}

/// Parse Vimanam's diff JSON, accepting only Contract v2 output.
pub(super) fn parse_vimanam_diff(bytes: &[u8]) -> Result<VimanamDiffDocument, String> {
    let document: VimanamDiffDocument =
        serde_json::from_slice(bytes).map_err(|err| err.to_string())?;
    if document.schema_version != 2 {
        return Err(format!(
            "unsupported schema_version {} (expected 2)",
            document.schema_version
        ));
    }
    Ok(document)
}

pub(super) fn map_vimanam_changes(
    document: &VimanamDiffDocument,
    from_view: &SpecView,
    to_view: &SpecView,
) -> Vec<Change> {
    let positions: BTreeMap<&str, usize> = document
        .changes
        .iter()
        .enumerate()
        .map(|(index, change)| (change.id.as_str(), index))
        .collect();
    let mut changes = Vec::new();
    for (index, change) in document.changes.iter().enumerate() {
        // Contract v2 emits an alias for some edits (`surface_changed` with
        // `same_edit_as`); keep the first record and drop later duplicates.
        let is_alias = change.same_edit_as.as_ref().is_some_and(|aliases| {
            aliases.iter().any(|alias| {
                positions
                    .get(alias.as_str())
                    .is_some_and(|position| *position < index)
            })
        });
        if is_alias {
            continue;
        }
        let severity = match change.severity.as_str() {
            "breaking" => Severity::Breaking,
            "non_breaking" => Severity::NonBreaking,
            _ => Severity::Review,
        };
        let pointer = vimanam_pointer(change, from_view, to_view);
        let before = vimanam_before(change);
        let after = vimanam_after(change);
        let mut mapped = Change::new(
            if change.kind.is_empty() {
                change
                    .native_kind
                    .clone()
                    .unwrap_or_else(|| "vimanam_change".to_owned())
            } else {
                change.kind.clone()
            },
            severity,
            pointer.clone(),
        );
        if let Some(before) = before {
            mapped = mapped.with_before(before);
        }
        if let Some(after) = after {
            mapped = mapped.with_after(after);
        }
        if let Some(native) = &change.native
            && let (Some(method), Some(path)) = (&native.method, &native.path)
        {
            mapped = mapped.with_operation(method, path);
        }
        let (before_pointer, after_pointer) =
            vimanam_evidence_pointers(change, &pointer, from_view, to_view);
        mapped = mapped
            .with_pointer_before(before_pointer)
            .with_pointer_after(after_pointer);
        if change.kind == "operation_moved" {
            let old = change
                .details
                .get("old_method")
                .and_then(Value::as_str)
                .zip(change.details.get("old_path").and_then(Value::as_str))
                .map(|(method, path)| format!("{method} {path}"));
            let new = mapped.operation_label();
            let mut affected: Vec<String> = old.into_iter().chain(new).collect();
            affected.sort();
            affected.dedup();
            mapped = mapped.with_affected_operations(affected);
        }
        changes.push(mapped);
    }
    changes
}

fn vimanam_pointer(change: &VimanamDiffChange, from_view: &SpecView, to_view: &SpecView) -> String {
    if let Some(native) = &change.native {
        if let Some(pointer) = native
            .pointer
            .as_deref()
            .filter(|pointer| !pointer.is_empty())
        {
            if let Some(rest) = pointer.strip_prefix("/types/") {
                let mut parts = rest.splitn(2, '/');
                let name = parts.next().unwrap_or("");
                let tail = parts
                    .next()
                    .map(|tail| format!("/{tail}"))
                    .unwrap_or_default();
                return strip_schema_keywords(&format!("{}{}", schema_pointer(name), tail));
            }
            return strip_schema_keywords(pointer);
        }
        if let (Some(method), Some(path)) = (&native.method, &native.path) {
            let base = route_pointer(method, path);
            if let Some(status) = &native.status {
                return append_token(&append_token(&base, "responses"), status);
            }
            if native.parameter_in.as_deref() == Some("body") {
                return append_token(&base, "requestBody");
            }
            if let Some(location) = &native.parameter_in
                && let Some(name) = change.details.get("name").and_then(Value::as_str)
            {
                if let Some(pointer) = parameter_pointer(to_view, method, path, name, location)
                    .or_else(|| parameter_pointer(from_view, method, path, name, location))
                {
                    return pointer;
                }
                return append_token(&base, "parameters");
            }
            return base;
        }
    }
    if let Some(component) = change.details.get("component").and_then(Value::as_str) {
        let base = schema_pointer(component);
        if let Some(pointer) = change
            .details
            .get("schema_change")
            .and_then(|schema_change| schema_change.get("pointer"))
            .and_then(Value::as_str)
        {
            return strip_schema_keywords(&format!("{base}{pointer}"));
        }
        return base;
    }
    String::new()
}

pub(super) fn parameter_pointer(
    view: &SpecView,
    method: &str,
    path: &str,
    name: &str,
    location: &str,
) -> Option<String> {
    let key = OperationKey {
        method: method.to_ascii_uppercase(),
        path: path.to_owned(),
    };
    let operation = view.operations.get(&key)?;
    if let Some(index) = operation
        .get("parameters")
        .and_then(Value::as_array)
        .and_then(|parameters| {
            parameters
                .iter()
                .position(|parameter| parameter_matches(&view.doc, parameter, name, location))
        })
    {
        let base = route_pointer(method, path);
        return Some(append_token(
            &append_token(&base, "parameters"),
            &index.to_string(),
        ));
    }
    let path_item = view.path_item_parameters.get(&key)?;
    let index = path_item
        .values
        .iter()
        .position(|parameter| parameter_matches(&view.doc, parameter, name, location))?;
    Some(append_token(
        &append_token(&path_item.pointer, "parameters"),
        &index.to_string(),
    ))
}

fn parameter_matches(doc: &Value, parameter: &Value, name: &str, location: &str) -> bool {
    let parameter = resolve_json_ref(doc, parameter);
    parameter.get("name").and_then(Value::as_str) == Some(name)
        && parameter.get("in").and_then(Value::as_str) == Some(location)
}

fn vimanam_evidence_pointers(
    change: &VimanamDiffChange,
    pointer: &str,
    from_view: &SpecView,
    to_view: &SpecView,
) -> (String, String) {
    if change.kind == "operation_moved"
        && let Some(native) = &change.native
        && let (Some(method), Some(path)) = (&native.method, &native.path)
    {
        let after = route_pointer(method, path);
        let before = change
            .details
            .get("old_method")
            .and_then(Value::as_str)
            .zip(change.details.get("old_path").and_then(Value::as_str))
            .map(|(method, path)| route_pointer(method, path))
            .unwrap_or_else(|| after.clone());
        return (before, after);
    }
    // Parameter list indices can shift between revisions; look each side up
    // by name and location instead of reusing one index pointer.
    if let Some(native) = &change.native
        && let (Some(method), Some(path)) = (&native.method, &native.path)
        && let Some(location) = native.parameter_in.as_deref()
        && location != "body"
        && let Some(name) = change.details.get("name").and_then(Value::as_str)
    {
        let side_pointer = |view: &SpecView| {
            parameter_pointer(view, method, path, name, location)
                .unwrap_or_else(|| pointer.to_owned())
        };
        return (side_pointer(from_view), side_pointer(to_view));
    }
    (pointer.to_owned(), pointer.to_owned())
}

fn vimanam_before(change: &VimanamDiffChange) -> Option<String> {
    present_value(
        change
            .details
            .get("schema_change")
            .and_then(|value| value.get("before")),
    )
    .or_else(|| present_value(change.details.get("before")))
    .or_else(|| {
        change
            .kind
            .ends_with("_removed")
            .then(|| vimanam_entity_label(change))
            .flatten()
    })
}

fn vimanam_after(change: &VimanamDiffChange) -> Option<String> {
    present_value(
        change
            .details
            .get("schema_change")
            .and_then(|value| value.get("after")),
    )
    .or_else(|| present_value(change.details.get("after")))
    .or_else(|| {
        change
            .kind
            .ends_with("_added")
            .then(|| vimanam_entity_label(change))
            .flatten()
    })
    .or_else(|| {
        change
            .kind
            .ends_with("_changed")
            .then(|| vimanam_entity_label(change))
            .flatten()
    })
}

/// `status 404` or `verbose (in query, required=true)` for a Vimanam record.
fn vimanam_entity_label(change: &VimanamDiffChange) -> Option<String> {
    if let Some(status) = change.details.get("status").and_then(Value::as_str) {
        return Some(format!("status {status}"));
    }
    let name = change.details.get("name").and_then(Value::as_str)?;
    let location = change
        .details
        .get("location")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let required = change
        .details
        .get("required")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(format!("{name} (in {location}, required={required})"))
}

fn present_value(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(present) = value.get("present").and_then(Value::as_bool) {
        if !present {
            return Some("(absent)".to_owned());
        }
        return value.get("value").map(|value| compact_json(Some(value)));
    }
    Some(compact_json(Some(value)))
}
