//! Pure lightweight JSON Schema subset validator (issue #223).
//!
//! Supported keywords:
//! - `type` (string or array of strings)
//! - `required`
//! - `properties`
//! - `additionalProperties` (`bool` or schema object)
//! - `items` (schema object)
//! - `enum`
//! - `const`
//! - `minimum` / `maximum`
//! - `minLength` / `maxLength`
//! - `pattern` (via `regex::Regex`)
//! - `oneOf` / `anyOf`
//!
//! Zero external schema crate dependencies, zero I/O.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::io::pointer::append_token;

/// One structured violation emitted by [`validate_json_schema`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaViolation {
    /// RFC 6901 JSON Pointer locating the offending value (`""` for root).
    pub pointer: String,
    /// Schema keyword that failed (e.g. `type`, `required`, `pattern`).
    pub keyword: String,
    /// Human-readable explanation of the failure.
    pub message: String,
}

impl SchemaViolation {
    fn new(pointer: impl Into<String>, keyword: &'static str, message: impl Into<String>) -> Self {
        Self {
            pointer: pointer.into(),
            keyword: keyword.to_owned(),
            message: message.into(),
        }
    }
}

/// Validate `instance` against a JSON Schema subset object `schema`.
///
/// Returns an empty vector when valid.
#[must_use]
pub fn validate_json_schema(schema: &Value, instance: &Value) -> Vec<SchemaViolation> {
    let mut violations = Vec::new();
    validate_at(schema, instance, "", &mut violations);
    violations
}

fn validate_at(schema: &Value, instance: &Value, pointer: &str, out: &mut Vec<SchemaViolation>) {
    let Some(obj) = schema.as_object() else {
        out.push(SchemaViolation::new(
            pointer,
            "schema",
            "schema node must be a JSON object",
        ));
        return;
    };

    check_type(obj, instance, pointer, out);
    check_const_and_enum(obj, instance, pointer, out);
    check_number_bounds(obj, instance, pointer, out);
    check_string_constraints(obj, instance, pointer, out);
    check_array_constraints(obj, instance, pointer, out);
    check_object_constraints(obj, instance, pointer, out);
    check_combinators(obj, instance, pointer, out);
}

fn check_type(
    schema: &Map<String, Value>,
    instance: &Value,
    pointer: &str,
    out: &mut Vec<SchemaViolation>,
) {
    let Some(expected) = schema.get("type") else {
        return;
    };
    let actual = json_type_name(instance);
    match expected {
        Value::String(name) => {
            if !matches_type(instance, name) {
                out.push(SchemaViolation::new(
                    pointer,
                    "type",
                    format!("expected type {name:?}, got {actual:?}"),
                ));
            }
        }
        Value::Array(names) => {
            let allowed: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
            if allowed.len() != names.len() {
                out.push(SchemaViolation::new(
                    pointer,
                    "type",
                    "schema 'type' array must contain only strings",
                ));
                return;
            }
            if !allowed.iter().any(|name| matches_type(instance, name)) {
                out.push(SchemaViolation::new(
                    pointer,
                    "type",
                    format!("expected one of types {allowed:?}, got {actual:?}"),
                ));
            }
        }
        _ => out.push(SchemaViolation::new(
            pointer,
            "type",
            "schema 'type' must be a string or array of strings",
        )),
    }
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn matches_type(value: &Value, expected: &str) -> bool {
    match expected {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "integer" => value.as_number().is_some_and(is_json_integer),
        "number" => value.is_number(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => false,
    }
}

fn is_json_integer(n: &serde_json::Number) -> bool {
    if n.is_i64() || n.is_u64() {
        return true;
    }
    n.as_f64()
        .is_some_and(|f| f.is_finite() && f.fract() == 0.0)
}

fn json_values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(na), Value::Number(nb)) => {
            if let (Some(ia), Some(ib)) = (na.as_i64(), nb.as_i64()) {
                ia == ib
            } else if let (Some(ua), Some(ub)) = (na.as_u64(), nb.as_u64()) {
                ua == ub
            } else if let (Some(fa), Some(fb)) = (na.as_f64(), nb.as_f64()) {
                fa == fb
            } else {
                na == nb
            }
        }
        (Value::Array(aa), Value::Array(ab)) => {
            aa.len() == ab.len() && aa.iter().zip(ab).all(|(x, y)| json_values_equal(x, y))
        }
        (Value::Object(oa), Value::Object(ob)) => {
            oa.len() == ob.len()
                && oa
                    .iter()
                    .all(|(k, va)| ob.get(k).is_some_and(|vb| json_values_equal(va, vb)))
        }
        _ => a == b,
    }
}

fn check_const_and_enum(
    schema: &Map<String, Value>,
    instance: &Value,
    pointer: &str,
    out: &mut Vec<SchemaViolation>,
) {
    if let Some(expected) = schema.get("const")
        && !json_values_equal(instance, expected)
    {
        out.push(SchemaViolation::new(
            pointer,
            "const",
            format!("expected constant value {expected}, got {instance}"),
        ));
    }
    if let Some(enum_val) = schema.get("enum") {
        match enum_val.as_array() {
            Some(options) => {
                if !options.iter().any(|opt| json_values_equal(instance, opt)) {
                    out.push(SchemaViolation::new(
                        pointer,
                        "enum",
                        format!("value {instance} is not in allowed enum {enum_val}"),
                    ));
                }
            }
            None => out.push(SchemaViolation::new(
                pointer,
                "enum",
                "schema 'enum' must be an array",
            )),
        }
    }
}

fn check_number_bounds(
    schema: &Map<String, Value>,
    instance: &Value,
    pointer: &str,
    out: &mut Vec<SchemaViolation>,
) {
    let Some(actual) = instance.as_f64() else {
        return;
    };
    if let Some(min_val) = schema.get("minimum") {
        match min_val.as_f64() {
            Some(min) => {
                if actual < min {
                    out.push(SchemaViolation::new(
                        pointer,
                        "minimum",
                        format!("value {actual} is less than minimum {min}"),
                    ));
                }
            }
            None => out.push(SchemaViolation::new(
                pointer,
                "minimum",
                "schema 'minimum' must be a number",
            )),
        }
    }
    if let Some(max_val) = schema.get("maximum") {
        match max_val.as_f64() {
            Some(max) => {
                if actual > max {
                    out.push(SchemaViolation::new(
                        pointer,
                        "maximum",
                        format!("value {actual} exceeds maximum {max}"),
                    ));
                }
            }
            None => out.push(SchemaViolation::new(
                pointer,
                "maximum",
                "schema 'maximum' must be a number",
            )),
        }
    }
}

fn check_string_constraints(
    schema: &Map<String, Value>,
    instance: &Value,
    pointer: &str,
    out: &mut Vec<SchemaViolation>,
) {
    let Some(text) = instance.as_str() else {
        return;
    };
    let char_len = text.chars().count();
    if let Some(min_len_val) = schema.get("minLength") {
        match min_len_val.as_u64() {
            Some(min_len) => {
                if (char_len as u64) < min_len {
                    out.push(SchemaViolation::new(
                        pointer,
                        "minLength",
                        format!("string length {char_len} is less than minLength {min_len}"),
                    ));
                }
            }
            None => out.push(SchemaViolation::new(
                pointer,
                "minLength",
                "schema 'minLength' must be a non-negative integer",
            )),
        }
    }
    if let Some(max_len_val) = schema.get("maxLength") {
        match max_len_val.as_u64() {
            Some(max_len) => {
                if (char_len as u64) > max_len {
                    out.push(SchemaViolation::new(
                        pointer,
                        "maxLength",
                        format!("string length {char_len} exceeds maxLength {max_len}"),
                    ));
                }
            }
            None => out.push(SchemaViolation::new(
                pointer,
                "maxLength",
                "schema 'maxLength' must be a non-negative integer",
            )),
        }
    }
    if let Some(pattern_val) = schema.get("pattern") {
        match pattern_val.as_str() {
            Some(pattern) => match Regex::new(pattern) {
                Ok(re) => {
                    if !re.is_match(text) {
                        out.push(SchemaViolation::new(
                            pointer,
                            "pattern",
                            format!("string {text:?} does not match pattern {pattern:?}"),
                        ));
                    }
                }
                Err(err) => out.push(SchemaViolation::new(
                    pointer,
                    "pattern",
                    format!("invalid schema regex pattern {pattern:?}: {err}"),
                )),
            },
            None => out.push(SchemaViolation::new(
                pointer,
                "pattern",
                "schema 'pattern' must be a string",
            )),
        }
    }
}

fn check_array_constraints(
    schema: &Map<String, Value>,
    instance: &Value,
    pointer: &str,
    out: &mut Vec<SchemaViolation>,
) {
    let Some(items) = instance.as_array() else {
        return;
    };
    if let Some(item_schema) = schema.get("items") {
        for (idx, item) in items.iter().enumerate() {
            let item_ptr = append_token(pointer, &idx.to_string());
            validate_at(item_schema, item, &item_ptr, out);
        }
    }
}

fn check_object_constraints(
    schema: &Map<String, Value>,
    instance: &Value,
    pointer: &str,
    out: &mut Vec<SchemaViolation>,
) {
    let Some(obj) = instance.as_object() else {
        return;
    };

    if let Some(required_val) = schema.get("required") {
        match required_val.as_array() {
            Some(reqs) => {
                for req in reqs {
                    if let Some(key) = req.as_str() {
                        if !obj.contains_key(key) {
                            out.push(SchemaViolation::new(
                                append_token(pointer, key),
                                "required",
                                format!("missing required property {key:?}"),
                            ));
                        }
                    } else {
                        out.push(SchemaViolation::new(
                            pointer,
                            "required",
                            "schema 'required' entries must be strings",
                        ));
                    }
                }
            }
            None => out.push(SchemaViolation::new(
                pointer,
                "required",
                "schema 'required' must be an array of strings",
            )),
        }
    }

    let declared_props = schema.get("properties").and_then(Value::as_object);
    if let Some(props_val) = schema.get("properties")
        && props_val.as_object().is_none()
    {
        out.push(SchemaViolation::new(
            pointer,
            "properties",
            "schema 'properties' must be an object",
        ));
    }

    if let Some(props) = declared_props {
        for (key, prop_schema) in props {
            if let Some(val) = obj.get(key) {
                let prop_ptr = append_token(pointer, key);
                validate_at(prop_schema, val, &prop_ptr, out);
            }
        }
    }

    if let Some(addl) = schema.get("additionalProperties") {
        for (key, val) in obj {
            if declared_props.is_some_and(|props| props.contains_key(key)) {
                continue;
            }
            let prop_ptr = append_token(pointer, key);
            match addl {
                Value::Bool(true) => {}
                Value::Bool(false) => {
                    out.push(SchemaViolation::new(
                        prop_ptr,
                        "additionalProperties",
                        format!("unexpected additional property {key:?}"),
                    ));
                }
                Value::Object(_) => validate_at(addl, val, &prop_ptr, out),
                _ => {
                    out.push(SchemaViolation::new(
                        pointer,
                        "additionalProperties",
                        "schema 'additionalProperties' must be a boolean or object",
                    ));
                    break;
                }
            }
        }
    }
}

fn check_combinators(
    schema: &Map<String, Value>,
    instance: &Value,
    pointer: &str,
    out: &mut Vec<SchemaViolation>,
) {
    if let Some(any_of) = schema.get("anyOf") {
        match any_of.as_array() {
            Some(branches) => {
                let matched = branches
                    .iter()
                    .any(|branch| validate_at_collect(branch, instance, pointer).is_empty());
                if !matched {
                    out.push(SchemaViolation::new(
                        pointer,
                        "anyOf",
                        "value did not match any branch in 'anyOf'",
                    ));
                }
            }
            None => out.push(SchemaViolation::new(
                pointer,
                "anyOf",
                "schema 'anyOf' must be an array",
            )),
        }
    }

    if let Some(one_of) = schema.get("oneOf") {
        match one_of.as_array() {
            Some(branches) => {
                let match_count = branches
                    .iter()
                    .filter(|branch| validate_at_collect(branch, instance, pointer).is_empty())
                    .count();
                if match_count != 1 {
                    out.push(SchemaViolation::new(
                        pointer,
                        "oneOf",
                        format!("expected exactly 1 matching branch in 'oneOf', got {match_count}"),
                    ));
                }
            }
            None => out.push(SchemaViolation::new(
                pointer,
                "oneOf",
                "schema 'oneOf' must be an array",
            )),
        }
    }
}

fn validate_at_collect(schema: &Value, instance: &Value, pointer: &str) -> Vec<SchemaViolation> {
    let mut sub = Vec::new();
    validate_at(schema, instance, pointer, &mut sub);
    sub
}
