//! Fingerprints as the schemas that [`crate::core::schema_inline`] aligns.
//!
//! This is what the comment of `formal/NascaProofs/SchemaInline.lean` leaves to
//! Rust: which `$ref` is a reference, what a label holds, how keys are made, and
//! when not to align at all.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::core::fingerprint::{
    AdditionalProperties, FingerprintDocument, SchemaShape, seen_parts,
};
use crate::core::schema_inline::{Contract, Fields, Schema, align_contracts};
use crate::io::pointer::{escape_token, unescape_token};

const SCHEMA_PREFIX: &str = "#/components/schemas/";
/// How deep schemas may nest, references followed. Twice what a fingerprint
/// keeps of one schema.
const FUEL: usize = 64;

type Shape = Schema<String, Label>;

/// The operations of a brief, by method and path.
pub type Scope = BTreeSet<(String, String)>;

/// A contract and its fingerprint, which may be reduced to a brief.
#[derive(Debug, Clone, Copy)]
pub struct ContractSide<'a> {
    /// The contract as it was written, in full.
    pub contract: &'a Value,
    /// Its fingerprint.
    pub fingerprint: &'a FingerprintDocument,
}

/// Replaces the references of either contract where the other one has the schema
/// written out, and drops the declarations that this accounts for. `None` when
/// the contracts have to be compared as they are. `scope` is that of the brief,
/// if there is one.
#[must_use]
pub fn align_fingerprints(
    from: ContractSide<'_>,
    to: ContractSide<'_>,
    scope: Option<&Scope>,
) -> Option<(FingerprintDocument, FingerprintDocument)> {
    let mut mentions = BTreeSet::new();
    for side in [from, to] {
        note_unseen(side.contract, scope, &mut mentions)?;
    }
    let a = contract(from.fingerprint, &mut mentions)?;
    let b = contract(to.fingerprint, &mut mentions)?;
    let (a, b) = align_contracts(FUEL, |label| label.weight, &mentions, &a, &b)?;
    Some((document(from.fingerprint, a), document(to.fingerprint, b)))
}

/// A schema without its subschemas.
#[derive(Debug, Clone)]
struct Label {
    /// On the heap, because schemas are aligned by recursion.
    shape: Box<SchemaShape>,
    weight: usize,
}

fn contract(
    document: &FingerprintDocument,
    mentions: &mut BTreeSet<String>,
) -> Option<Contract<String, Label>> {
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
    aligned: Contract<String, Label>,
) -> FingerprintDocument {
    let mut out = document.clone();
    out.schemas = aligned
        .declared
        .into_iter()
        .map(|(name, schema)| (name, *shape(schema)))
        .collect();
    // An alignment keeps every place in its order.
    for ((_, slot), (_, schema)) in used_schemas(&mut out).into_iter().zip(aligned.uses) {
        *slot = *shape(schema);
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
    let mut label = Box::new(shape.clone());
    let mut fields = Vec::new();
    for (key, child) in take_children(&mut label) {
        fields.push((key, schema(&child, mentions)?));
    }
    if let Some(reference) = &label.reference {
        mention(reference, mentions)?;
    }
    for value in label.unsupported.values() {
        mention_all(value, &BTreeSet::new(), mentions)?;
    }
    // An enumeration can hold more than all the schemas around it.
    let weight = serde_json::to_vec(&label).map_or(usize::MAX, |text| text.len() / 256);
    Some(Schema::Node(
        Label {
            shape: label,
            weight,
        },
        fields,
    ))
}

/// The name in `#/components/schemas/<name>`.
fn schema_name(reference: &str) -> Option<String> {
    let token = reference.strip_prefix(SCHEMA_PREFIX)?;
    if token.is_empty() || token.contains(['/', '%']) {
        return None;
    }
    unescape_token(token).ok()
}

/// The declared schema that a reference to it, or to a place in it, names.
pub(crate) fn mentioned_name(reference: &str) -> Option<String> {
    let token = reference.strip_prefix(SCHEMA_PREFIX)?.split('/').next()?;
    unescape_token(token).ok()
}

/// Notes the schema that a reference names. `None` when it may name one in a way
/// that cannot be read: by `$id` or `$anchor`, through another file, or with
/// percent encoding.
fn mention(reference: &str, mentions: &mut BTreeSet<String>) -> Option<()> {
    let encoded = reference.contains('%') && !reference.starts_with("#/paths/");
    if encoded || !reference.starts_with("#/") {
        return None;
    }
    mentions.extend(mentioned_name(reference));
    Some(())
}

/// Notes the names in a value, except in the parts of it that are `seen`.
fn mention_all(
    value: &Value,
    seen: &BTreeSet<*const Value>,
    mentions: &mut BTreeSet<String>,
) -> Option<()> {
    if seen.contains(&std::ptr::from_ref(value)) {
        return Some(());
    }
    match value {
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| mention_all(item, seen, mentions)),
        Value::Object(map) => map.iter().try_for_each(|(key, value)| match key.as_str() {
            "$ref" | "$dynamicRef" if value.is_string() => mention(value.as_str()?, mentions),
            // Not a property of this name.
            "discriminator" if value.get("propertyName").is_some_and(Value::is_string) => None,
            _ => mention_all(value, seen, mentions),
        }),
        _ => Some(()),
    }
}

/// Notes the names in the parts of a contract that its fingerprint leaves out,
/// such as callbacks, webhooks and the `content` of a parameter. Operations
/// outside `scope` are left out here too.
fn note_unseen(
    contract: &Value,
    scope: Option<&Scope>,
    mentions: &mut BTreeSet<String>,
) -> Option<()> {
    let (schemas, operations) = seen_parts(contract);
    let mut seen: BTreeSet<*const Value> = schemas.into_iter().map(std::ptr::from_ref).collect();
    if let Some(scope) = scope {
        let (inside, outside): (Vec<_>, Vec<_>) = operations
            .into_iter()
            .partition(|(method, path, _)| scope.contains(&(method.clone(), path.clone())));
        // Two paths can share an operation.
        let inside: BTreeSet<*const Value> = inside
            .into_iter()
            .map(|(_, _, operation)| std::ptr::from_ref(operation))
            .collect();
        seen.extend(
            outside
                .into_iter()
                .map(|(_, _, operation)| std::ptr::from_ref(operation))
                .filter(|operation| !inside.contains(operation)),
        );
    }
    mention_all(contract, &seen, mentions)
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
fn shape(schema: Shape) -> Box<SchemaShape> {
    let (mut out, fields) = match schema {
        Schema::Ref(name) => {
            return Box::new(SchemaShape {
                reference: Some(format!("{SCHEMA_PREFIX}{}", escape_token(&name))),
                ..SchemaShape::default()
            });
        }
        Schema::Node(label, fields) => (label.shape, fields),
    };
    for (key, child) in fields {
        let child = shape(child);
        let (slot, name) = key.split_once('/').unwrap_or((&key, ""));
        match slot {
            "additionalProperties" => {
                out.additional_properties = Some(AdditionalProperties::Schema(child));
            }
            "items" => out.items = Some(child),
            "not" => out.not = Some(child),
            "properties" => _ = out.properties.insert(name.to_owned(), *child),
            "patternProperties" => _ = out.pattern_properties.insert(name.to_owned(), *child),
            "oneOf" => out.one_of.push(*child),
            "anyOf" => out.any_of.push(*child),
            "allOf" => out.all_of.push(*child),
            "prefixItems" => out.prefix_items.push(*child),
            other => unreachable!("no schema slot is called {other}"),
        }
    }
    out
}
