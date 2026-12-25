//! Fingerprints as the schemas that [`crate::core::schema_inline`] aligns.
//!
//! This is what the comment of `formal/NascaProofs/SchemaInline.lean` leaves to
//! Rust: which `$ref` is a reference, what a label holds, how keys are made, and
//! when not to align at all.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::core::fingerprint::{AdditionalProperties, FingerprintDocument, SchemaShape};
use crate::core::schema_inline::{Contract, Fields, Schema, align_contracts};
use crate::io::pointer::{escape_token, unescape_token};

const SCHEMA_PREFIX: &str = "#/components/schemas/";
/// How deep schemas may nest, references followed. Twice what a fingerprint
/// keeps of one schema.
const FUEL: usize = 64;

type Shape = Schema<String, SchemaShape>;

/// Replaces the references of either contract where the other one has the schema
/// written out, and drops the declarations that this accounts for. `None` when
/// the contracts have to be compared as they are.
#[must_use]
pub fn align_fingerprints(
    from: &FingerprintDocument,
    to: &FingerprintDocument,
) -> Option<(FingerprintDocument, FingerprintDocument)> {
    let mut mentions = BTreeSet::new();
    let a = contract(from, &mut mentions)?;
    let b = contract(to, &mut mentions)?;
    let (a, b) = align_contracts(FUEL, &mentions, &a, &b)?;
    Some((document(from, a), document(to, b)))
}

fn contract(
    document: &FingerprintDocument,
    mentions: &mut BTreeSet<String>,
) -> Option<Contract<String, SchemaShape>> {
    let declared = document
        .schemas
        .iter()
        .map(|(name, shape)| Some((name.clone(), schema(shape, mentions)?)))
        .collect::<Option<Fields<_, _>>>()?;
    let mut places = document.clone();
    let mut uses = Vec::new();
    for (key, shape) in used_schemas(&mut places) {
        uses.push((key, schema(shape, mentions)?));
    }
    Some(Contract { declared, uses })
}

/// `document` with the schemas of an aligned contract.
fn document(
    document: &FingerprintDocument,
    aligned: Contract<String, SchemaShape>,
) -> FingerprintDocument {
    let mut out = document.clone();
    out.schemas = aligned
        .declared
        .into_iter()
        .map(|(name, schema)| (name, shape(schema)))
        .collect();
    // An alignment keeps every place in its order.
    for ((_, slot), (_, schema)) in used_schemas(&mut out).into_iter().zip(aligned.uses) {
        *slot = shape(schema);
    }
    out
}

/// The places where operations use a schema, in document order.
fn used_schemas(document: &mut FingerprintDocument) -> Vec<(String, &mut SchemaShape)> {
    let mut places = Vec::new();
    for operation in &mut document.operations {
        let base = format!("{} {}", operation.method, operation.path);
        // `\n` occurs in no method, status, media type or header name.
        for parameter in &mut operation.parameters {
            places.push((
                format!(
                    "{base}\nparameter\n{}\n{}",
                    parameter.location, parameter.name
                ),
                &mut parameter.schema,
            ));
        }
        if let Some(body) = &mut operation.request_body {
            for (media, shape) in &mut body.content {
                places.push((format!("{base}\nrequest\n{media}"), shape));
            }
        }
        for response in &mut operation.responses {
            for (name, shape) in &mut response.headers {
                let key = format!("{base}\nresponse\n{}\nheader\n{name}", response.status);
                places.push((key, shape));
            }
            for (media, shape) in &mut response.content {
                let key = format!("{base}\nresponse\n{}\ncontent\n{media}", response.status);
                places.push((key, shape));
            }
        }
    }
    places
}

/// The schema of a shape. `None` when names or hidden parts of it may matter to
/// another schema: a discriminator, a subtree beyond the depth limit, or a
/// reference by anchor or with percent encoding.
fn schema(shape: &SchemaShape, mentions: &mut BTreeSet<String>) -> Option<Shape> {
    if let Some(name) = shape.reference.as_deref().and_then(schema_name)
        && *shape
            == (SchemaShape {
                reference: shape.reference.clone(),
                ..SchemaShape::default()
            })
    {
        return Some(Schema::Ref(name));
    }
    if shape.discriminator.is_some() || shape.truncated.is_some() {
        return None;
    }
    let mut label = shape.clone();
    let mut fields = Vec::new();
    for (key, child) in take_children(&mut label) {
        fields.push((key, schema(&child, mentions)?));
    }
    if let Some(reference) = &label.reference {
        mention(reference, mentions)?;
    }
    for value in label.unsupported.values() {
        mention_all(value, mentions)?;
    }
    Some(Schema::Node(label, fields))
}

/// The name in `#/components/schemas/<name>`.
fn schema_name(reference: &str) -> Option<String> {
    let token = reference.strip_prefix(SCHEMA_PREFIX)?;
    if token.is_empty() || token.contains(['/', '%']) {
        return None;
    }
    unescape_token(token).ok()
}

/// Notes every name that a reference may contain.
fn mention(reference: &str, mentions: &mut BTreeSet<String>) -> Option<()> {
    if reference.contains('%') || (reference.starts_with('#') && !reference.starts_with("#/")) {
        return None;
    }
    mentions.extend(reference_names(reference));
    Some(())
}

/// The unescaped parts of a reference, any of which may name a schema.
pub(crate) fn reference_names(reference: &str) -> impl Iterator<Item = String> + '_ {
    reference
        .split(['/', '#'])
        .map(|token| unescape_token(token).unwrap_or_else(|_| token.to_owned()))
}

/// Notes the names in a keyword that the fingerprint keeps as it is written.
fn mention_all(value: &Value, mentions: &mut BTreeSet<String>) -> Option<()> {
    match value {
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| mention_all(item, mentions)),
        Value::Object(map) => map
            .iter()
            .try_for_each(|(key, value)| match (key.as_str(), value) {
                ("discriminator", _) => None,
                ("$ref" | "$dynamicRef", Value::String(reference)) => mention(reference, mentions),
                _ => mention_all(value, mentions),
            }),
        _ => Some(()),
    }
}

/// Takes the subschemas out of `label`, under a key for each slot.
fn take_children(label: &mut SchemaShape) -> Vec<(String, SchemaShape)> {
    let mut children = Vec::new();
    if let Some(AdditionalProperties::Schema(_)) = label.additional_properties
        && let Some(AdditionalProperties::Schema(schema)) = label.additional_properties.take()
    {
        children.push(("additionalProperties".to_owned(), *schema));
    }
    for (key, slot) in [("items", &mut label.items), ("not", &mut label.not)] {
        if let Some(schema) = slot.take() {
            children.push((key.to_owned(), *schema));
        }
    }
    for (key, map) in [
        ("properties", &mut label.properties),
        ("patternProperties", &mut label.pattern_properties),
    ] {
        for (name, schema) in std::mem::take(map) {
            children.push((format!("{key}/{name}"), schema));
        }
    }
    for (key, list) in [
        ("oneOf", &mut label.one_of),
        ("anyOf", &mut label.any_of),
        ("allOf", &mut label.all_of),
        ("prefixItems", &mut label.prefix_items),
    ] {
        for (at, schema) in std::mem::take(list).into_iter().enumerate() {
            children.push((format!("{key}/{at}"), schema));
        }
    }
    children
}

/// The shape of a schema: [`schema`] undone.
fn shape(schema: Shape) -> SchemaShape {
    let (mut out, fields) = match schema {
        Schema::Ref(name) => {
            return SchemaShape {
                reference: Some(format!("{SCHEMA_PREFIX}{}", escape_token(&name))),
                ..SchemaShape::default()
            };
        }
        Schema::Node(label, fields) => (label, fields),
    };
    for (key, child) in fields {
        let child = shape(child);
        let (slot, name) = key.split_once('/').unwrap_or((&key, ""));
        match slot {
            "additionalProperties" => {
                out.additional_properties = Some(AdditionalProperties::Schema(Box::new(child)));
            }
            "items" => out.items = Some(Box::new(child)),
            "not" => out.not = Some(Box::new(child)),
            "properties" => _ = out.properties.insert(name.to_owned(), child),
            "patternProperties" => _ = out.pattern_properties.insert(name.to_owned(), child),
            "oneOf" => out.one_of.push(child),
            "anyOf" => out.any_of.push(child),
            "allOf" => out.all_of.push(child),
            "prefixItems" => out.prefix_items.push(child),
            other => unreachable!("no schema slot is called {other}"),
        }
    }
    out
}
