//! Captured probe responses as examples of the contract (issue #148).
//!
//! `nasca probe --capture-examples` keeps the bodies of successful responses in
//! the workspace, as they are. `nasca assemble --examples` reads each one against
//! the contract and the security review, and shows what
//! [`crate::core::evidence::decide_example`] lets through. This module finds out
//! what the contract says of every value; the decision is in the core.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::rc::Rc;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::evidence::{
    Body, Captured, ExampleDecision, ExampleOutcome, ExamplePolicy, ExampleSkip, Hidden, Mark,
    Member, Origin,
};
use crate::core::fingerprint::{local_target, resolve_local_ref};
use crate::core::security::{Category, Verdict, judge};
use crate::export::all_operations;
use crate::io::pointer::append_token;
use crate::io::probe_runner::is_json_media_type;
use crate::io::store::CapturedExample;
use crate::security_review::{Places, Rules, elements_and_places};

/// The largest body that is shown, in bytes of JSON.
pub const MAX_EXAMPLE_BYTES: usize = 64 * 1024;

/// The deepest body that is shown. A YAML reader has a limit too.
pub const MAX_EXAMPLE_DEPTH: usize = 32;

/// What `nasca assemble --examples` does with captured responses.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum, schemars::JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum ExamplesMode {
    /// Show them, with a placeholder for each sensitive value.
    Redact,
    /// Show only those without a sensitive value.
    Skip,
    /// Show none, and delete the captured responses.
    Drop,
}

impl ExamplesMode {
    /// Stable spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Redact => "redact",
            Self::Skip => "skip",
            Self::Drop => "drop",
        }
    }

    /// How to treat a sensitive value; `None` when nothing is shown.
    #[must_use]
    pub const fn policy(self) -> Option<ExamplePolicy> {
        match self {
            Self::Redact => Some(ExamplePolicy::Redact),
            Self::Skip => Some(ExamplePolicy::Skip),
            Self::Drop => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

/// What was done with a value that the contract does not show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiddenAction {
    /// The example has a placeholder in its place.
    Redacted,
    /// The contract does not name it, so the example does not have it.
    LeftOut,
}

/// A value that the contract does not show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HiddenValue {
    /// JSON Pointer in the body. For something left out it is that of the object
    /// or array that it was in, since its key can be data.
    pub path: String,
    /// What was done with it.
    pub action: HiddenAction,
    /// What it seems to hold, when the security review flags it.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub category: Option<Category>,
}

/// A category that is there; `null` is none.
fn present<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<Category>, D::Error> {
    Category::deserialize(from).map(Some)
}

impl HiddenValue {
    /// The report of what the filter took away.
    #[must_use]
    pub fn of(hidden: &Hidden) -> Self {
        Self {
            path: hidden
                .path
                .iter()
                .fold(String::new(), |path, token| append_token(&path, token)),
            action: match hidden.mark {
                Mark::Undocumented(_) => HiddenAction::LeftOut,
                Mark::Clear | Mark::Sensitive(_) => HiddenAction::Redacted,
            },
            category: hidden.mark.category(),
        }
    }
}

/// The decision about one captured response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportedExample {
    /// Where it comes from.
    #[serde(flatten)]
    pub origin: Origin,
    /// Whether it is in the contract.
    pub merged: bool,
    /// Why it is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<ExampleSkip>,
    /// What may not be shown.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<HiddenValue>,
}

/// What an assembly did with the captured responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExamplesReport {
    /// What was asked for, now or by an earlier assembly. Without it nothing is
    /// shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ExamplesMode>,
    /// Captured responses in the workspace; for `drop`, those that were deleted.
    pub captured: usize,
    /// For `drop`, the response excerpts that were deleted from requeue tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpts: Option<usize>,
    /// For `drop`, whether deleted text can still be in the files of the
    /// workspace, for example because something else was using it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uncleared: bool,
    /// Examples in the contract.
    pub merged: usize,
    /// Captured responses that a filter kept out.
    pub skipped: usize,
    /// The decision about each one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<ReportedExample>,
}

impl ExamplesReport {
    /// The report, if there is something to say.
    #[must_use]
    pub fn of(
        mode: Option<ExamplesMode>,
        captured: usize,
        decisions: &[ExampleDecision],
    ) -> Option<Self> {
        if mode.is_none() && captured == 0 {
            return None;
        }
        let decisions: Vec<ReportedExample> = decisions
            .iter()
            .map(|decision| {
                let skipped = match &decision.outcome {
                    ExampleOutcome::Merged(_) => None,
                    ExampleOutcome::Skipped(reason) => Some(*reason),
                };
                ReportedExample {
                    origin: decision.origin.clone(),
                    merged: skipped.is_none(),
                    skipped,
                    hidden: decision.hidden.iter().map(HiddenValue::of).collect(),
                }
            })
            .collect();
        let merged = decisions.iter().filter(|decision| decision.merged).count();
        Some(Self {
            mode,
            captured,
            excerpts: None,
            uncleared: false,
            merged,
            skipped: decisions.len() - merged,
            decisions,
        })
    }
}

// ---------------------------------------------------------------------------
// Reading a body against the contract
// ---------------------------------------------------------------------------

/// Read captured responses against a contract. A body that is not valid JSON
/// does not fit.
#[must_use]
pub fn read_captured(contract: &Value, rules: &Rules, rows: &[CapturedExample]) -> Vec<Captured> {
    let (elements, places) =
        elements_and_places(contract, rules, &std::collections::BTreeMap::new());
    let verdicts = elements
        .into_iter()
        .map(|read| {
            let verdict = judge(&rules.dictionary, &rules.overrides, &read.element);
            (read.element.pointer, verdict)
        })
        .collect();
    let mut reader = Reader {
        contract,
        verdicts,
        places,
        applied: HashMap::new(),
        allowed: HashMap::new(),
        patterns: HashMap::new(),
        fits: true,
    };
    let mut responses = HashMap::new();
    for operation in all_operations(contract) {
        let base = append_token(&operation.pointer, "responses");
        let all = operation.body.get("responses").and_then(Value::as_object);
        for (status, response) in all.into_iter().flatten() {
            let response = resolve_local_ref(contract, response, 0);
            responses.insert(append_token(&base, status), response);
        }
    }
    rows.iter()
        .map(|row| {
            let origin = Origin {
                run: row.run,
                step: row.step.clone(),
                captured_at: row.captured_at.clone(),
                pointer: row.pointer.clone(),
            };
            let response = responses.get(&row.pointer).copied();
            let body = serde_json::from_str::<Value>(&row.body_json).ok();
            match (response.map(json_schema), body) {
                (Some(ControlFlow::Continue(schema)), Some(body))
                    if row.body_json.len() <= MAX_EXAMPLE_BYTES
                        && depth(&body) <= MAX_EXAMPLE_DEPTH =>
                {
                    reader.fits = true;
                    let named: Vec<&Value> = schema.into_iter().collect();
                    let (mark, body) = reader.value(&body, &named, &[]);
                    Captured {
                        origin,
                        fits: reader.fits,
                        mark,
                        body,
                    }
                }
                _ => Captured {
                    origin,
                    fits: false,
                    mark: Mark::Undocumented(None),
                    body: Body::Scalar(Value::Null),
                },
            }
        })
        .collect()
}

/// The schema of a JSON response, if it has one; `Break` when the response is
/// something else.
fn json_schema(response: &Value) -> ControlFlow<(), Option<&Value>> {
    let Some(content) = response.get("content").and_then(Value::as_object) else {
        return ControlFlow::Continue(None);
    };
    match content.iter().find(|(name, _)| is_json_media_type(name)) {
        Some((_, media)) => ControlFlow::Continue(media.get("schema")),
        None if content.is_empty() => ControlFlow::Continue(None),
        None => ControlFlow::Break(()),
    }
}

fn depth(value: &Value) -> usize {
    match value {
        Value::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
        Value::Object(fields) => 1 + fields.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// How far references and combinations are followed for a type.
const MAX_SCHEMA_DEPTH: usize = 64;

/// What applies to a value.
struct Applied<'a> {
    /// The schemas for it, and all that these lead to.
    schemas: Vec<&'a Value>,
    /// The surest verdict on them.
    verdict: Option<Verdict>,
    /// Whether the security review read all of them.
    read: bool,
}

struct Reader<'a> {
    contract: &'a Value,
    /// The verdict of the security review on each element.
    verdicts: HashMap<String, Verdict>,
    /// Where the security review read each schema. A schema can be referred to in
    /// more than one spelling, so its pointer is not taken from the reference.
    places: Places,
    /// What applies to values with the same schemas.
    applied: HashMap<Vec<*const Value>, Rc<Applied<'a>>>,
    /// Whether a schema allows a type of value, as far as it is known.
    allowed: HashMap<(*const Value, JsonType), bool>,
    /// Patterns for property names; `None` for one that cannot be read.
    patterns: HashMap<&'a str, Option<Regex>>,
    /// Whether every named value so far has a type that the contract allows.
    fits: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum JsonType {
    Null,
    Boolean,
    Integer,
    Number,
    String,
    Array,
    Object,
}

impl JsonType {
    fn of(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(_) => Self::Boolean,
            Value::Number(number)
                if number.is_i64()
                    || number.is_u64()
                    || number.as_f64().is_some_and(|number| number.fract() == 0.0) =>
            {
                Self::Integer
            }
            Value::Number(_) => Self::Number,
            Value::String(_) => Self::String,
            Value::Array(_) => Self::Array,
            Value::Object(_) => Self::Object,
        }
    }

    fn is(self, name: &str) -> bool {
        match name {
            "null" => self == Self::Null,
            "boolean" => self == Self::Boolean,
            "integer" => self == Self::Integer,
            "number" => matches!(self, Self::Integer | Self::Number),
            "string" => self == Self::String,
            "array" => self == Self::Array,
            "object" => self == Self::Object,
            _ => false,
        }
    }
}

/// Whether the keywords of a schema itself allow a type. A schema that has fields
/// or items and no `type` is about objects or arrays only.
fn states(schema: &Value, kind: JsonType) -> bool {
    match schema {
        Value::Bool(any) => return *any,
        Value::Object(_) => {}
        _ => return false,
    }
    match schema.get("type") {
        Some(Value::String(name)) => kind.is(name),
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).any(|n| kind.is(n)),
        Some(_) => false,
        None => {
            let has = |keys: &[&str]| keys.iter().any(|key| schema.get(key).is_some());
            let fields = has(&["properties", "patternProperties", "additionalProperties"]);
            let items = has(&["items", "prefixItems"]);
            (!fields && !items)
                || (fields && kind == JsonType::Object)
                || (items && kind == JsonType::Array)
        }
    }
}

fn fields<'a>(schema: &'a Value, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    schema
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
}

fn list<'a>(schema: &'a Value, key: &str) -> &'a [Value] {
    schema
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

impl<'a> Reader<'a> {
    fn target(&self, schema: &'a Value) -> Option<&'a Value> {
        local_target(self.contract, schema.get("$ref")?.as_str()?)
    }

    /// Whether a value of this type can match a schema.
    fn allows(&mut self, schema: &'a Value, kind: JsonType, depth: usize) -> bool {
        let key = (std::ptr::from_ref(schema), kind);
        if let Some(known) = self.allowed.get(&key) {
            return *known;
        }
        if depth > MAX_SCHEMA_DEPTH {
            return false;
        }
        // The answer inside a cycle, which says nothing.
        self.allowed.insert(key, true);
        let depth = depth + 1;
        let referred = match (schema.get("$ref"), self.target(schema)) {
            (_, Some(target)) => self.allows(target, kind, depth),
            // Nothing is known of a schema that is somewhere else.
            (Some(_), None) => false,
            (None, None) => true,
        };
        let allowed = states(schema, kind)
            && referred
            && list(schema, "allOf")
                .iter()
                .all(|part| self.allows(part, kind, depth))
            && ["anyOf", "oneOf"].iter().all(|key| {
                schema.get(key).is_none()
                    || list(schema, key)
                        .iter()
                        .any(|part| self.allows(part, kind, depth))
            });
        self.allowed.insert(key, allowed);
        allowed
    }

    /// The verdicts on a schema.
    fn verdicts(&self, schema: &Value) -> impl Iterator<Item = &Verdict> {
        self.places
            .get(&std::ptr::from_ref(schema))
            .into_iter()
            .flatten()
            .filter_map(|pointer| self.verdicts.get(pointer))
    }

    /// These schemas and all that references and combinations lead to, also the
    /// alternatives that a value does not match.
    fn applying(&mut self, naming: &[&'a Value], other: &[&'a Value]) -> Rc<Applied<'a>> {
        let mut left = [naming, other].concat();
        let key: Vec<_> = left
            .iter()
            .map(|schema| std::ptr::from_ref(*schema))
            .collect();
        if let Some(known) = self.applied.get(&key) {
            return Rc::clone(known);
        }
        let mut seen = HashSet::new();
        let mut schemas = Vec::new();
        while let Some(schema) = left.pop() {
            if !seen.insert(std::ptr::from_ref(schema)) {
                continue;
            }
            left.extend(self.target(schema));
            for key in ["allOf", "anyOf", "oneOf"] {
                left.extend(list(schema, key));
            }
            left.extend(
                ["if", "then", "else"]
                    .iter()
                    .filter_map(|key| schema.get(key)),
            );
            left.extend(fields(schema, "dependentSchemas").map(|(_, part)| part));
            schemas.push(schema);
        }
        let applied = Rc::new(Applied {
            // The surest verdict, and a flagged one before all others.
            verdict: schemas
                .iter()
                .flat_map(|schema| self.verdicts(schema))
                .max_by_key(|verdict| verdict.outcome.map(|(_, sure)| sure))
                .cloned(),
            // What is inside a string with a schema of its own is not looked at.
            read: schemas.iter().all(|schema| {
                !schema.is_object()
                    || (self.places.contains_key(&std::ptr::from_ref(*schema))
                        && schema.get("contentSchema").is_none())
            }),
            schemas,
        });
        self.applied.insert(key, Rc::clone(&applied));
        applied
    }

    /// A value with its marks. `naming` are the schemas that the contract has for
    /// it by its place, `other` the rest that apply to it.
    fn value(&mut self, value: &Value, naming: &[&'a Value], other: &[&'a Value]) -> (Mark, Body) {
        let kind = JsonType::of(value);
        if !naming.is_empty() && !naming.iter().any(|schema| self.allows(schema, kind, 0)) {
            self.fits = false;
        }
        let applied = self.applying(naming, other);
        let named = !naming.is_empty()
            && applied.read
            && naming
                .iter()
                .all(|schema| self.verdicts(schema).next().is_some());
        let mark = Mark::of(named, applied.verdict.as_ref());
        let body = match value {
            Value::Array(items) => Body::Group {
                array: true,
                members: items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let (naming, other) = items_at(&applied.schemas, index);
                        let (mark, value) = self.value(item, &naming, &other);
                        Member {
                            name: index.to_string(),
                            mark,
                            value,
                        }
                    })
                    .collect(),
            },
            Value::Object(entries) => Body::Group {
                array: false,
                members: entries
                    .iter()
                    .map(|(name, entry)| {
                        let (naming, other) = self.field(&applied.schemas, name);
                        let (mark, value) = self.value(entry, &naming, &other);
                        Member {
                            name: name.clone(),
                            mark,
                            value,
                        }
                    })
                    .collect(),
            },
            scalar => Body::Scalar(scalar.clone()),
        };
        (mark, body)
    }

    /// The schemas for a field: those that have its name, and the others.
    fn field(&mut self, schemas: &[&'a Value], name: &str) -> (Vec<&'a Value>, Vec<&'a Value>) {
        let mut naming = Vec::new();
        let mut other = Vec::new();
        for schema in schemas {
            let property = schema.get("properties").and_then(|all| all.get(name));
            naming.extend(property);
            for (pattern, part) in fields(schema, "patternProperties") {
                let regex = self
                    .patterns
                    .entry(pattern)
                    .or_insert_with(|| Regex::new(pattern).ok());
                if regex.as_ref().is_none_or(|regex| regex.is_match(name)) {
                    other.push(part);
                }
            }
            if property.is_none() {
                other.extend(
                    ["additionalProperties", "unevaluatedProperties"]
                        .iter()
                        .filter_map(|key| schema.get(key)),
                );
            }
        }
        (naming, other)
    }
}

/// The schemas for an item: those that are about it, and the others.
fn items_at<'a>(schemas: &[&'a Value], index: usize) -> (Vec<&'a Value>, Vec<&'a Value>) {
    let mut naming = Vec::new();
    let mut other = Vec::new();
    for schema in schemas {
        let numbered = ["prefixItems", "items"]
            .into_iter()
            .find_map(|key| list(schema, key).get(index));
        let rest = schema.get("items").filter(|items| !items.is_array());
        naming.extend(numbered.or(rest));
        other.extend(
            ["additionalItems", "unevaluatedItems", "contains"]
                .iter()
                .filter_map(|key| schema.get(key)),
        );
    }
    (naming, other)
}

#[cfg(test)]
mod tests;
