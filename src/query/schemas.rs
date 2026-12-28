use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::app::{App, AppError};
use crate::core::fragment::{Citation, DraftFragment, PropertyDraft};
use crate::io::pointer::{append_token, schema_pointer};
use crate::io::store::TaskKind;

use super::MAX_NESTED_ITEMS;
use super::common::*;

/// Filters for [`find_schemas`]. Every set field must match.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FindSchemaQuery {
    /// Schema name substring (case-insensitive).
    pub schema: Option<String>,
    /// Property name/path substring (case-insensitive).
    pub property: Option<String>,
    /// Exact JSON schema type (`string`, `integer`, `number`, `boolean`,
    /// `array`, `object`, `null`; case-insensitive).
    pub schema_type: Option<String>,
    /// Exact property format (`uuid`, `date-time`, ...; case-insensitive).
    pub format: Option<String>,
    /// Evidence grade filter (`static`, `cited`, `inferred`, `observed`,
    /// `observed:<n>`, or `unknown`). `unknown` matches missing grades
    /// (dropped/unverified/pending elements) and unrecognized grade spellings.
    pub grade: Option<String>,
    /// Observed-status filter: `true` requires a present `observed:<n>`
    /// grade; `false` requires a present non-observed grade (missing grades
    /// match neither).
    pub observed: Option<bool>,
    /// Maximum schema matches returned.
    pub limit: usize,
    /// Schema matches skipped before the returned page.
    pub offset: usize,
}

/// One matched schema property with its canonical pointer and stored
/// citation/grade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaPropertyMatch {
    /// Property name (leaf; array item schemas use `items`).
    pub name: String,
    /// Dotted property path (`address.city`; array item paths end in `[]`).
    pub path: String,
    /// Canonical RFC 6901 pointer of the property.
    pub pointer: String,
    /// JSON schema type spelling.
    pub schema_type: String,
    /// Optional format spelling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Shared schema reference target, when this property is a `$ref`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_ref: Option<String>,
    /// Whether the property is required.
    pub required: bool,
    /// Verified citation, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
    /// Stored evidence grade, when the property is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
}

/// One schema matching a [`FindSchemaQuery`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaMatch {
    /// Schema name.
    pub schema: String,
    /// Owning schema task id.
    pub task_id: String,
    /// Task status when stored, else `verified`.
    pub status: String,
    /// Canonical schema declaration pointer.
    pub pointer: String,
    /// Schema declaration citation, when stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
    /// Schema declaration evidence grade, when kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grade: Option<String>,
    /// Properties matching the property/type/format/grade filters, or every
    /// kept property when no property-level filter was supplied. Capped at
    /// [`MAX_NESTED_ITEMS`].
    pub matched_properties: Vec<SchemaPropertyMatch>,
    /// Total matching properties before the nested cap.
    pub matched_properties_total: usize,
    /// Whether `matched_properties_total > matched_properties.len()`.
    pub matched_properties_truncated: bool,
}

/// Bounded result of [`find_schemas`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaSearchResult {
    /// Matching schemas for this page, sorted by `(schema, task_id)`.
    pub matches: Vec<SchemaMatch>,
    /// Total matching schemas before paging.
    pub total: usize,
    /// Schema matches returned.
    pub returned: usize,
    /// Schema matches skipped.
    pub offset: usize,
    /// Whether `total > offset + returned`.
    pub truncated: bool,
}

#[derive(Debug, Clone)]
struct SchemaPropertyCandidate {
    pointer: String,
    name: String,
    path: String,
    schema_type: String,
    format: Option<String>,
    schema_ref: Option<String>,
    required: bool,
    citation: Option<Citation>,
    grade: Option<String>,
}

#[derive(Debug, Clone)]
struct SchemaCandidate {
    schema: String,
    task_id: String,
    status: String,
    pointer: String,
    citation: Option<Citation>,
    grade: Option<String>,
    properties: Vec<SchemaPropertyCandidate>,
}

fn collect_property_candidates(
    name: &str,
    path: &str,
    pointer: String,
    property: &PropertyDraft,
    out: &mut Vec<SchemaPropertyCandidate>,
) {
    out.push(SchemaPropertyCandidate {
        pointer: pointer.clone(),
        name: name.to_owned(),
        path: path.to_owned(),
        schema_type: property.schema_type.as_str().to_owned(),
        format: property.format.clone(),
        schema_ref: property.schema_ref.clone(),
        required: property.required,
        citation: Some(property.citation.clone()),
        grade: None,
    });
    if !property.properties.is_empty() {
        let properties_pointer = append_token(&pointer, "properties");
        for (child_name, child) in &property.properties {
            let child_pointer = append_token(&properties_pointer, child_name);
            let child_path = format!("{path}.{child_name}");
            collect_property_candidates(child_name, &child_path, child_pointer, child, out);
        }
    }
    if let Some(items) = &property.items {
        let item_pointer = append_token(&pointer, "items");
        let item_path = format!("{path}[]");
        collect_property_candidates("items", &item_path, item_pointer, items, out);
    }
}

fn schema_properties(
    properties: &BTreeMap<String, PropertyDraft>,
    schema_pointer_value: &str,
) -> Vec<SchemaPropertyCandidate> {
    let properties_pointer = append_token(schema_pointer_value, "properties");
    let mut out = Vec::new();
    for (name, property) in properties {
        let pointer = append_token(&properties_pointer, name);
        collect_property_candidates(name, name, pointer, property, &mut out);
    }
    out
}

fn grade_filter_family(grade: Option<&str>) -> &'static str {
    match grade {
        None => "unknown",
        Some(grade) if grade.eq_ignore_ascii_case("static") => "static",
        Some(grade) if grade.eq_ignore_ascii_case("cited") => "cited",
        Some(grade) if grade.eq_ignore_ascii_case("inferred") => "inferred",
        Some(grade) if grade.starts_with("observed:") => "observed",
        Some(_) => "unknown",
    }
}

fn grade_filter_matches(
    grade: Option<&str>,
    grade_filter: Option<&str>,
    observed: Option<bool>,
) -> bool {
    if let Some(filter) = grade_filter
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let filter_lower = filter.to_ascii_lowercase();
        let matches = match filter_lower.as_str() {
            "observed" => matches!(grade, Some(grade) if grade.starts_with("observed:")),
            "unknown" => grade_filter_family(grade) == "unknown",
            "static" | "cited" | "inferred" => grade_filter_family(grade) == filter_lower,
            _ => grade.is_some_and(|grade| grade.eq_ignore_ascii_case(&filter_lower)),
        };
        if !matches {
            return false;
        }
    }
    if let Some(observed) = observed {
        let Some(grade) = grade else {
            return false;
        };
        let is_observed = grade.starts_with("observed:");
        if is_observed != observed {
            return false;
        }
    }
    true
}

/// Search stored schema tasks and verified schema fragments (read-only).
pub fn find_schemas(app: &App, query: &FindSchemaQuery) -> Result<SchemaSearchResult, AppError> {
    let inputs = load_inputs(app)?;
    Ok(find_schemas_in(query, &inputs.inputs()))
}

/// Pure [`find_schemas`] over loaded rows.
#[must_use]
pub fn find_schemas_in(query: &FindSchemaQuery, inputs: &QueryInputs<'_>) -> SchemaSearchResult {
    let mut candidates: BTreeMap<String, SchemaCandidate> = BTreeMap::new();
    for task in inputs.tasks {
        if task.kind != TaskKind::Schema {
            continue;
        }
        candidates.insert(
            task.id.clone(),
            SchemaCandidate {
                schema: task.target_key.clone(),
                task_id: task.id.clone(),
                status: task.status.as_str().to_owned(),
                pointer: schema_pointer(&task.target_key),
                citation: None,
                grade: None,
                properties: Vec::new(),
            },
        );
    }
    for fragment in inputs.fragments {
        let Some(DraftFragment::Schema(schema)) = draft_of(fragment) else {
            continue;
        };
        let pointer = schema_pointer(&schema.name);
        let stored_evidence = evidence_of(fragment);
        let kept: BTreeMap<&str, &crate::app::KeptElementRecord> = stored_evidence
            .as_ref()
            .map(|stored| {
                stored
                    .kept
                    .iter()
                    .map(|record| (record.pointer.as_str(), record))
                    .collect()
            })
            .unwrap_or_default();
        let declaration = kept.get(pointer.as_str()).copied();
        let mut properties: Vec<SchemaPropertyCandidate> =
            schema_properties(&schema.properties, &pointer)
                .into_iter()
                .filter_map(|mut property| {
                    let record = kept.get(property.pointer.as_str()).copied()?;
                    property.citation = record.citation.clone();
                    property.grade = Some(record.evidence.clone());
                    Some(property)
                })
                .collect();
        properties.shrink_to_fit();
        let candidate = candidates
            .entry(fragment.task_id.clone())
            .or_insert_with(|| SchemaCandidate {
                schema: schema.name.clone(),
                task_id: fragment.task_id.clone(),
                status: "verified".to_owned(),
                pointer: pointer.clone(),
                citation: None,
                grade: None,
                properties: Vec::new(),
            });
        candidate.schema = schema.name.clone();
        candidate.pointer = pointer;
        candidate.citation = declaration.and_then(|record| record.citation.clone());
        candidate.grade = declaration.map(|record| record.evidence.clone());
        candidate.properties = properties;
    }

    let schema_filter = query
        .schema
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let property_filter = query
        .property
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let type_filter = query
        .schema_type
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let format_filter = query
        .format
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let grade_filter = query.grade.as_deref();
    let has_property_field_filter =
        property_filter.is_some() || type_filter.is_some() || format_filter.is_some();
    let has_grade_filter = grade_filter.is_some() || query.observed.is_some();
    let property_filter_active = has_property_field_filter || has_grade_filter;

    let mut matches = Vec::new();
    for candidate in candidates.into_values() {
        if let Some(filter) = schema_filter
            && !contains_text(&candidate.schema, filter)
        {
            continue;
        }
        let property_matches = |property: &SchemaPropertyCandidate| -> bool {
            if let Some(filter) = property_filter
                && !(contains_text(&property.name, filter) || contains_text(&property.path, filter))
            {
                return false;
            }
            if let Some(filter) = type_filter
                && !property.schema_type.eq_ignore_ascii_case(filter)
            {
                return false;
            }
            if let Some(filter) = format_filter
                && !property
                    .format
                    .as_deref()
                    .is_some_and(|format| format.eq_ignore_ascii_case(filter))
            {
                return false;
            }
            !(has_grade_filter
                && !grade_filter_matches(property.grade.as_deref(), grade_filter, query.observed))
        };
        let mut matched_properties: Vec<SchemaPropertyMatch> = candidate
            .properties
            .into_iter()
            .filter(|property| !property_filter_active || property_matches(property))
            .map(|property| SchemaPropertyMatch {
                name: property.name,
                path: property.path,
                pointer: property.pointer,
                schema_type: property.schema_type,
                format: property.format,
                schema_ref: property.schema_ref,
                required: property.required,
                citation: property.citation,
                grade: property.grade,
            })
            .collect();
        if has_property_field_filter && matched_properties.is_empty() {
            continue;
        }
        if has_grade_filter
            && !has_property_field_filter
            && matched_properties.is_empty()
            && !grade_filter_matches(candidate.grade.as_deref(), grade_filter, query.observed)
        {
            continue;
        }
        matched_properties.sort_by(|left, right| {
            left.pointer
                .cmp(&right.pointer)
                .then_with(|| left.name.cmp(&right.name))
                .then_with(|| left.path.cmp(&right.path))
        });
        let matched_properties_total = matched_properties.len();
        let matched_properties_truncated = matched_properties_total > MAX_NESTED_ITEMS;
        matched_properties.truncate(MAX_NESTED_ITEMS);
        matches.push(SchemaMatch {
            schema: candidate.schema,
            task_id: candidate.task_id,
            status: candidate.status,
            pointer: candidate.pointer,
            citation: candidate.citation,
            grade: candidate.grade,
            matched_properties,
            matched_properties_total,
            matched_properties_truncated,
        });
    }
    matches.sort_by(|left, right| {
        left.schema
            .cmp(&right.schema)
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    let total = matches.len();
    let offset = query.offset.min(total);
    let page: Vec<SchemaMatch> = matches.into_iter().skip(offset).collect();
    let (matches, truncated) = take_bounded(page, query.limit.max(1));
    SchemaSearchResult {
        returned: matches.len(),
        matches,
        total,
        offset,
        truncated,
    }
}
