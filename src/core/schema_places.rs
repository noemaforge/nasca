//! Fingerprints as the schemas that [`crate::core::schema_inline`] aligns.
//!
//! This is what the comment of `formal/NascaProofs/SchemaInline.lean` leaves to
//! Rust: which `$ref` is a reference, what a label holds, how keys are made, and
//! when not to align at all.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::core::fingerprint::{
    AdditionalProperties, FingerprintDocument, SchemaShape, extract_schema, local_target,
    seen_parts,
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
        note_unseen(side, scope, &mut mentions)?;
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
            if let Some(sse) = &mut response.sse {
                for (name, event) in &mut sse.events {
                    if let Some(shape) = &mut event.schema {
                        let key = format!("{base}\nresponse\n{}\nsse\n{name}", response.status);
                        places.push((key, shape));
                    }
                }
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
    for reference in unsupported_references(&label)? {
        mention(reference, mentions)?;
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

/// The parts of a contract that are compared, so that a search for references
/// passes over them.
#[derive(Default)]
struct Compared {
    values: BTreeSet<*const Value>,
    /// Values of which only the `$ref` is.
    holders: BTreeSet<*const Value>,
}

/// Collects the references in `value`. `None` when it has a discriminator.
fn references<'a>(value: &'a Value, compared: &Compared, found: &mut Vec<&'a str>) -> Option<()> {
    let address = std::ptr::from_ref(value);
    if compared.values.contains(&address) {
        return Some(());
    }
    match value {
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| references(item, compared, found)),
        Value::Object(map) => map
            .iter()
            .filter(|(key, _)| *key != "$ref" || !compared.holders.contains(&address))
            .try_for_each(|(key, value)| member_references(key, value, compared, found)),
        _ => Some(()),
    }
}

fn member_references<'a>(
    key: &str,
    value: &'a Value,
    compared: &Compared,
    found: &mut Vec<&'a str>,
) -> Option<()> {
    match (key, value) {
        ("$ref" | "$dynamicRef", Value::String(reference)) => {
            found.push(reference);
            Some(())
        }
        // Not a property of this name.
        ("discriminator", _) if value.get("propertyName").is_some_and(Value::is_string) => None,
        _ => references(value, compared, found),
    }
}

/// The references in the keywords that a fingerprint keeps as they are written.
fn unsupported_references(shape: &SchemaShape) -> Option<Vec<&str>> {
    let mut found = Vec::new();
    for (key, value) in &shape.unsupported {
        member_references(key, value, &Compared::default(), &mut found)?;
    }
    Some(found)
}

/// Every reference of a shape, but not those of its subschemas.
pub(crate) fn shape_references(shape: &SchemaShape) -> impl Iterator<Item = &str> {
    let unsupported = unsupported_references(shape).unwrap_or_default();
    shape.reference.as_deref().into_iter().chain(unsupported)
}

fn count_references(shape: &SchemaShape) -> usize {
    shape_references(shape).count() + shape.children().map(count_references).sum::<usize>()
}

/// Whether the fingerprint of a schema leaves out one of its references, as it
/// does for a keyword with a value of the wrong type, such as a list of `items`.
fn hides_a_reference(schema: &Value) -> bool {
    let mut found = Vec::new();
    references(schema, &Compared::default(), &mut found).is_none()
        || found.len() != count_references(&extract_schema(schema, 0))
}

/// Notes every schema that is used where nothing is compared: in callbacks,
/// webhooks, the `content` of a parameter, and all that these lead to, shared
/// components included. With a `scope`, only what its operations lead to counts.
fn note_unseen(
    side: ContractSide<'_>,
    scope: Option<&Scope>,
    mentions: &mut BTreeSet<String>,
) -> Option<()> {
    let contract = side.contract;
    let seen = seen_parts(contract, |method, path| {
        scope.is_none_or(|scope| scope.contains(&(method.to_owned(), path.to_owned())))
    });
    let declared: Vec<&Value> = contract
        .pointer("/components/schemas")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(name, _)| side.fingerprint.schemas.contains_key(*name))
        .map(|(_, schema)| schema)
        .collect();
    let schemas = || seen.schemas.iter().chain(&declared).copied();
    if schemas().any(hides_a_reference) {
        return None;
    }
    let addresses = |values: &[&Value]| -> BTreeSet<*const Value> {
        values
            .iter()
            .map(|value| std::ptr::from_ref(*value))
            .collect()
    };
    let to_schema: BTreeSet<*const Value> = seen
        .holders
        .iter()
        .filter(|holder| {
            let reference = holder.get("$ref").and_then(Value::as_str);
            reference.is_some_and(|reference| reference.starts_with(SCHEMA_PREFIX))
        })
        .map(|holder| std::ptr::from_ref(*holder))
        .collect();
    let mut compared = Compared {
        values: schemas().map(std::ptr::from_ref).collect(),
        // A media type's reference to a schema is a mistake: the fingerprint
        // follows it and finds nothing that it reads.
        holders: addresses(&seen.holders)
            .into_iter()
            .filter(|holder| !to_schema.contains(holder))
            .collect(),
    };
    // Two paths can share an operation.
    let others = addresses(&seen.others);
    compared
        .values
        .extend(others.difference(&addresses(&seen.operations)));

    let mut found = Vec::new();
    if scope.is_none() {
        references(contract, &compared, &mut found)?;
    } else {
        for root in &seen.read {
            references(root, &compared, &mut found)?;
        }
    }
    // What is compared for one place is not compared for another that leads to
    // it, so nothing is passed over from here on.
    let mut followed = BTreeSet::new();
    while let Some(reference) = found.pop() {
        if !followed.insert(reference) {
            continue;
        }
        mention(reference, mentions)?;
        match local_target(contract, reference) {
            Some(target) => references(target, &Compared::default(), &mut found)?,
            None if reference.contains('%') => return None,
            None => {}
        }
    }
    Some(())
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
