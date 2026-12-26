//! Captured probe responses as examples of the contract (issue #148).
//!
//! `nasca probe --capture-examples` keeps the bodies of successful responses in
//! the workspace, as they are. `nasca assemble --examples` reads each one against
//! the contract and the security review, and shows what
//! [`crate::core::evidence::decide_example`] lets through. This module finds out
//! what the contract says of every value; the decision is in the core.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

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
use crate::security_review::{Rules, elements};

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
pub struct HiddenValue {
    /// JSON Pointer in the body. For something left out it is that of the object
    /// or array that it was in, since its key can be data.
    pub path: String,
    /// What was done with it.
    pub action: HiddenAction,
    /// What it seems to hold, when the security review flags it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<Category>,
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
    let verdicts = elements(contract, rules, &std::collections::BTreeMap::new())
        .into_iter()
        .map(|read| {
            let verdict = judge(&rules.dictionary, &rules.overrides, &read.element);
            (read.element.pointer, verdict)
        })
        .collect();
    let mut reader = Reader {
        contract,
        verdicts,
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
                    let named: Vec<At<'_>> = schema
                        .map(|schema| (row.pointer.clone(), schema))
                        .into_iter()
                        .collect();
                    let (mark, body) = reader.value(&body, named, Vec::new());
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

/// A schema and its canonical pointer.
type At<'a> = (String, &'a Value);

struct Reader<'a> {
    contract: &'a Value,
    /// The verdict of the security review on each element.
    verdicts: HashMap<String, Verdict>,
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
    fn target(&self, schema: &'a Value) -> Option<(&'a str, &'a Value)> {
        let reference = schema.get("$ref")?.as_str()?;
        Some((reference, local_target(self.contract, reference)?))
    }

    /// Whether a value of this type can match a schema.
    fn allows(&mut self, schema: &'a Value, kind: JsonType) -> bool {
        let key = (std::ptr::from_ref(schema), kind);
        if let Some(known) = self.allowed.get(&key) {
            return *known;
        }
        // The answer inside a cycle, which says nothing.
        self.allowed.insert(key, true);
        let referred = match (schema.get("$ref"), self.target(schema)) {
            (_, Some((_, target))) => self.allows(target, kind),
            // Nothing is known of a schema that is somewhere else.
            (Some(_), None) => false,
            (None, None) => true,
        };
        let allowed = states(schema, kind)
            && referred
            && list(schema, "allOf")
                .iter()
                .all(|part| self.allows(part, kind))
            && ["anyOf", "oneOf"].iter().all(|key| {
                schema.get(key).is_none()
                    || list(schema, key).iter().any(|part| self.allows(part, kind))
            });
        self.allowed.insert(key, allowed);
        allowed
    }

    /// These schemas and all that references and combinations lead to, also the
    /// alternatives that a value does not match.
    fn applying(&self, schemas: &[At<'a>]) -> Vec<At<'a>> {
        let mut seen = HashSet::new();
        let mut left = schemas.to_vec();
        let mut all = Vec::new();
        while let Some((pointer, schema)) = left.pop() {
            if !seen.insert((std::ptr::from_ref(schema), pointer.clone())) {
                continue;
            }
            if let Some((reference, target)) = self.target(schema) {
                left.push((reference.trim_start_matches('#').to_owned(), target));
            }
            for key in ["allOf", "anyOf", "oneOf"] {
                let base = append_token(&pointer, key);
                for (index, part) in list(schema, key).iter().enumerate() {
                    left.push((append_token(&base, &index.to_string()), part));
                }
            }
            for key in ["if", "then", "else"] {
                if let Some(part) = schema.get(key) {
                    left.push((append_token(&pointer, key), part));
                }
            }
            let base = append_token(&pointer, "dependentSchemas");
            for (name, part) in fields(schema, "dependentSchemas") {
                left.push((append_token(&base, name), part));
            }
            all.push((pointer, schema));
        }
        all
    }

    /// A value with its marks. `naming` are the schemas that the contract has for
    /// it by its place, `other` the rest that apply to it.
    fn value(&mut self, value: &Value, naming: Vec<At<'a>>, other: Vec<At<'a>>) -> (Mark, Body) {
        let named = !naming.is_empty();
        let kind = JsonType::of(value);
        if named && !naming.iter().any(|(_, schema)| self.allows(schema, kind)) {
            self.fits = false;
        }
        let known = naming
            .iter()
            .all(|(pointer, _)| self.verdicts.contains_key(pointer));
        let mut schemas = naming;
        schemas.extend(other);
        let schemas = self.applying(&schemas);
        let verdicts = schemas
            .iter()
            .filter_map(|(pointer, _)| self.verdicts.get(pointer));
        // The surest verdict, and a flagged one before all others.
        let verdict = verdicts.max_by_key(|verdict| verdict.outcome.map(|(_, sure)| sure));
        let mark = Mark::of(named && known, verdict);
        let body = match value {
            Value::Array(items) => Body::Group {
                array: true,
                members: items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let (naming, other) = items_at(&schemas, index);
                        let (mark, value) = self.value(item, naming, other);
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
                        let (naming, other) = self.field(&schemas, name);
                        let (mark, value) = self.value(entry, naming, other);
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
    fn field(&mut self, schemas: &[At<'a>], name: &str) -> (Vec<At<'a>>, Vec<At<'a>>) {
        let mut naming = Vec::new();
        let mut other = Vec::new();
        for (pointer, schema) in schemas {
            let property = schema.get("properties").and_then(|all| all.get(name));
            if let Some(property) = property {
                let base = append_token(pointer, "properties");
                naming.push((append_token(&base, name), property));
            }
            let base = append_token(pointer, "patternProperties");
            for (pattern, part) in fields(schema, "patternProperties") {
                let regex = self
                    .patterns
                    .entry(pattern)
                    .or_insert_with(|| Regex::new(pattern).ok());
                if regex.as_ref().is_none_or(|regex| regex.is_match(name)) {
                    other.push((append_token(&base, pattern), part));
                }
            }
            if property.is_none() {
                for key in ["additionalProperties", "unevaluatedProperties"] {
                    if let Some(part) = schema.get(key) {
                        other.push((append_token(pointer, key), part));
                    }
                }
            }
        }
        (naming, other)
    }
}

/// The schemas for an item: those that are about it, and the others.
fn items_at<'a>(schemas: &[At<'a>], index: usize) -> (Vec<At<'a>>, Vec<At<'a>>) {
    let mut naming = Vec::new();
    let mut other = Vec::new();
    for (pointer, schema) in schemas {
        let numbered = ["prefixItems", "items"].into_iter().find_map(|key| {
            let item = list(schema, key).get(index)?;
            let base = append_token(pointer, key);
            Some((append_token(&base, &index.to_string()), item))
        });
        let rest = schema.get("items").filter(|items| !items.is_array());
        naming.extend(numbered.or_else(|| Some((append_token(pointer, "items"), rest?))));
        for key in ["additionalItems", "unevaluatedItems", "contains"] {
            if let Some(part) = schema.get(key) {
                other.push((append_token(pointer, key), part));
            }
        }
    }
    (naming, other)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;
    use crate::core::evidence::decide_example;

    /// What becomes of `body` when the response has `schema`, beside a few shared
    /// schemas: the example or the reason, and the paths in the report.
    fn show(schema: &Value, body: &Value, policy: ExamplePolicy) -> (Value, Vec<String>) {
        let contract = json!({
            "paths": {"/x": {"get": {"responses": {"200": {
                "content": {"application/json": {"schema": schema}}}}}}},
            "components": {"schemas": {
                "Named": {"type": "object", "properties": {
                    "id": {"type": "integer"},
                    "email": {"type": "string"},
                    "next": {"$ref": "#/components/schemas/Named"}}},
                "Password": {"type": "string"},
                "Loop": {"$ref": "#/components/schemas/Loop"},
            }},
        });
        let rules = Rules::load(Path::new("/nonexistent"), None).expect("rules");
        let row = CapturedExample {
            pointer: "/paths/GET ~1x/responses/200".to_owned(),
            step: "step".to_owned(),
            run: 1,
            captured_at: String::new(),
            body_json: body.to_string(),
        };
        let captured = read_captured(&contract, &rules, &[row]);
        let decision = decide_example(policy, &captured[0]);
        let shown = match &decision.outcome {
            ExampleOutcome::Merged(shown) => shown.to_json(),
            ExampleOutcome::Skipped(reason) => json!({"skipped": reason}),
        };
        let hidden = decision.hidden.iter().map(HiddenValue::of);
        (shown, hidden.map(|hidden| hidden.path).collect())
    }

    fn check(schema: Value, body: Value, shown: Value, hidden: &[&str]) {
        let found = show(&schema, &body, ExamplePolicy::Redact);
        assert_eq!(found.0, shown, "{schema} {body}");
        assert_eq!(found.1, hidden, "{schema} {body}");
    }

    fn unfit() -> Value {
        json!({"skipped": "unfit"})
    }

    #[test]
    fn references_are_followed() {
        let named = json!({"$ref": "#/components/schemas/Named"});
        let body = json!({"id": 1, "email": "e", "next": {"email": "e", "next": {"id": 2}}});
        let shown = json!({"id": 1, "email": "[redacted:pii]",
            "next": {"email": "[redacted:pii]", "next": {"id": 2}}});
        check(
            named.clone(),
            body.clone(),
            shown.clone(),
            &["/email", "/next/email"],
        );
        check(
            json!({"type": "array", "items": named}),
            json!([body]),
            json!([shown]),
            &["/0/email", "/0/next/email"],
        );
        // A schema that is flagged by its own name.
        check(
            json!({"properties": {"current": {"$ref": "#/components/schemas/Password"}}}),
            json!({"current": "hunter2"}),
            json!({"current": "[redacted:secret]"}),
            &["/current"],
        );
        // One that is somewhere else, and one that says nothing.
        check(json!({"$ref": "other.yaml"}), json!({"a": 1}), unfit(), &[]);
        check(
            json!({"$ref": "#/components/schemas/Loop"}),
            json!({"a": 1}),
            json!({}),
            &[""],
        );
    }

    #[test]
    fn the_keys_of_a_map_are_data() {
        let map = json!({"type": "object", "properties": {"id": {"type": "integer"}},
            "additionalProperties": {"type": "string"}});
        let body = json!({"id": 1, "alice": "x", "bob": "y"});
        check(map, body.clone(), json!({"id": 1}), &["", ""]);
        let map = json!({"type": "object", "properties": {"id": {"type": "integer"}},
            "patternProperties": {"^[a-z]+$": {}}});
        check(map, body, json!({"id": 1}), &["", ""]);
        // Something sensitive in one is not shown, but it counts.
        let map = json!({"type": "object", "properties": {"id": {"type": "integer"}},
            "additionalProperties": {"$ref": "#/components/schemas/Named"}});
        let body = json!({"id": 1, "alice": {"email": "e"}});
        assert_eq!(
            show(&map, &body, ExamplePolicy::Skip).0,
            json!({"skipped": "sensitive"})
        );
        assert_eq!(show(&map, &body, ExamplePolicy::Redact).0, json!({"id": 1}));
        // A field that a pattern is for too.
        check(
            json!({"properties": {"a": {"type": "string"}, "b": {"type": "string"}},
                "patternProperties": {"^a$": {"$ref": "#/components/schemas/Password"}}}),
            json!({"a": "x", "b": "y"}),
            json!({"a": "[redacted:secret]", "b": "y"}),
            &["/a"],
        );
    }

    #[test]
    fn every_alternative_counts() {
        for key in ["oneOf", "anyOf", "allOf"] {
            check(
                json!({key: [
                    {"type": "object", "properties": {"a": {"type": "string"}, "b": {}}},
                    {"properties": {"a": {"type": "string", "format": "email"}}},
                ]}),
                json!({"a": "x", "b": [{"c": 1}], "d": 1}),
                json!({"a": "[redacted:pii]", "b": []}),
                &["/a", "/b", ""],
            );
        }
        // A number that is judged as one has to be one.
        let either =
            json!({"properties": {"a": {"oneOf": [{"type": "integer"}, {"type": "null"}]}}});
        check(either.clone(), json!({"a": null}), json!({"a": null}), &[]);
        check(either.clone(), json!({"a": 2.0}), json!({"a": 2.0}), &[]);
        check(either, json!({"a": "x"}), unfit(), &[]);
        let both = json!({"properties": {"a": {"$ref": "#/components/schemas/Password",
            "type": "integer"}}});
        check(both, json!({"a": 1}), unfit(), &[]);
    }

    #[test]
    fn items_are_named_by_their_schema() {
        let pair = json!({"type": "array", "prefixItems": [{"type": "string"}],
            "items": {"type": "integer"}});
        check(pair.clone(), json!(["a", 1, 2]), json!(["a", 1, 2]), &[]);
        check(pair, json!(["a", "b"]), unfit(), &[]);
        let one = json!({"type": "array", "prefixItems": [{"type": "string"}]});
        check(one, json!(["a", "b"]), json!(["a"]), &[""]);
        check(json!({"type": "array"}), json!([1]), json!([]), &[""]);
        check(
            json!({"items": {"type": "string"}, "contains": {"$ref": "#/components/schemas/Password"}}),
            json!(["a"]),
            json!(["[redacted:secret]"]),
            &["/0"],
        );
    }

    #[test]
    fn a_body_that_is_not_what_the_schema_is_about_does_not_fit() {
        let fields = json!({"properties": {"id": {}}});
        check(fields, json!("text"), unfit(), &[]);
        check(json!({"items": {}}), json!({"a": 1}), unfit(), &[]);
        check(json!(false), json!(1), unfit(), &[]);
        let mut deep = json!(1);
        for _ in 0..=MAX_EXAMPLE_DEPTH {
            deep = json!([deep]);
        }
        check(json!({}), deep, unfit(), &[]);
        // A scalar, and one that is sensitive as a whole.
        check(json!({"type": "string"}), json!("x"), json!("x"), &[]);
        check(
            json!({"$ref": "#/components/schemas/Password"}),
            json!("x"),
            json!({"skipped": "sensitive"}),
            &[""],
        );
    }
}
