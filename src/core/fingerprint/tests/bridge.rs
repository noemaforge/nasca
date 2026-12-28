use super::*;
use crate::core::port_gate::{PortFlags, classify_delta, decide_gate, gate_pass};

fn bridge_erase_refs(shape: &mut SchemaShape) {
    if shape.reference.is_some() {
        shape.reference = Some("#ref".to_owned());
    }
    if let Some(items) = shape.items.as_deref_mut() {
        bridge_erase_refs(items);
    }
    if let Some(not) = shape.not.as_deref_mut() {
        bridge_erase_refs(not);
    }
    for child in shape.properties.values_mut() {
        bridge_erase_refs(child);
    }
    for child in shape.pattern_properties.values_mut() {
        bridge_erase_refs(child);
    }
    for child in &mut shape.one_of {
        bridge_erase_refs(child);
    }
    for child in &mut shape.any_of {
        bridge_erase_refs(child);
    }
    for child in &mut shape.all_of {
        bridge_erase_refs(child);
    }
    for child in &mut shape.prefix_items {
        bridge_erase_refs(child);
    }
    if let Some(AdditionalProperties::Schema(child)) = shape.additional_properties.as_mut() {
        bridge_erase_refs(child);
    }
}
fn bridge_collect_refs(shape: &SchemaShape, out: &mut Vec<String>) {
    if let Some(reference) = shape.reference.as_deref()
        && let Some(name) = ref_target_name(reference)
    {
        out.push(name.to_owned());
    }
    if let Some(items) = shape.items.as_deref() {
        bridge_collect_refs(items, out);
    }
    if let Some(not) = shape.not.as_deref() {
        bridge_collect_refs(not, out);
    }
    for child in shape.properties.values() {
        bridge_collect_refs(child, out);
    }
    for child in shape.pattern_properties.values() {
        bridge_collect_refs(child, out);
    }
    for child in &shape.one_of {
        bridge_collect_refs(child, out);
    }
    for child in &shape.any_of {
        bridge_collect_refs(child, out);
    }
    for child in &shape.all_of {
        bridge_collect_refs(child, out);
    }
    for child in &shape.prefix_items {
        bridge_collect_refs(child, out);
    }
    if let Some(AdditionalProperties::Schema(child)) = shape.additional_properties.as_ref() {
        bridge_collect_refs(child, out);
    }
}
fn bridge_erase_operation_refs(operation: &OperationFingerprint) -> OperationFingerprint {
    let mut erased = operation.clone();
    for parameter in &mut erased.parameters {
        bridge_erase_refs(&mut parameter.schema);
    }
    if let Some(body) = erased.request_body.as_mut() {
        for schema in body.content.values_mut() {
            bridge_erase_refs(schema);
        }
    }
    for response in &mut erased.responses {
        for schema in response.headers.values_mut() {
            bridge_erase_refs(schema);
        }
        for schema in response.content.values_mut() {
            bridge_erase_refs(schema);
        }
    }
    erased
}
struct BridgeInterner {
    next: u64,
    ids: BTreeMap<String, u64>,
}
impl BridgeInterner {
    fn new() -> Self {
        Self {
            next: 0,
            ids: BTreeMap::new(),
        }
    }

    fn intern(&mut self, key: &str) -> u64 {
        if let Some(id) = self.ids.get(key) {
            return *id;
        }
        let id = self.next;
        self.next += 1;
        self.ids.insert(key.to_owned(), id);
        id
    }
}
fn bridge_model_fingerprint(
    document: &FingerprintDocument,
    interner: &mut BridgeInterner,
    schema_ids: &BTreeMap<String, u64>,
    operation_ids: &BTreeMap<String, u64>,
) -> ModelFingerprint {
    let operations = document
        .operations
        .iter()
        .map(|operation| {
            let key = format!("{} {}", operation.method, operation.path);
            let body = serde_json::to_string(&bridge_erase_operation_refs(operation))
                .expect("serialize operation");
            ModelOperationView {
                key: operation_ids[&key],
                shape: vec![Some(interner.intern(&format!("op-body:{body}")))],
            }
        })
        .collect();
    let schemas = document
        .schemas
        .iter()
        .map(|(name, shape)| {
            let mut body = shape.clone();
            bridge_erase_refs(&mut body);
            let body_key = serde_json::to_string(&body).expect("serialize schema body");
            let mut refs = Vec::new();
            bridge_collect_refs(shape, &mut refs);
            let refs = refs
                .into_iter()
                .map(|reference| {
                    *schema_ids
                        .get(&reference)
                        .unwrap_or_else(|| interner.ids.get(&reference).expect("ref id"))
                })
                .collect();
            ModelSchemaView {
                name: schema_ids[name],
                shape: vec![Some(interner.intern(&format!("schema-body:{body_key}")))],
                refs,
            }
        })
        .collect();
    let path_item_refs = document
        .path_item_refs
        .iter()
        .map(|(path, reference)| Some(interner.intern(&format!("path-ref:{path}={reference}"))))
        .collect();
    ModelFingerprint {
        version: u64::from(document.fingerprint),
        operations,
        schemas,
        path_item_refs,
    }
}
fn bridge_to_model(
    from: &FingerprintDocument,
    to: &FingerprintDocument,
) -> (ModelFingerprint, ModelFingerprint, BTreeMap<String, u64>) {
    let mut schema_names = BTreeSet::new();
    for document in [from, to] {
        schema_names.extend(document.schemas.keys().cloned());
    }
    let mut operation_keys = BTreeSet::new();
    for document in [from, to] {
        for operation in &document.operations {
            operation_keys.insert(format!("{} {}", operation.method, operation.path));
        }
    }
    let mut interner = BridgeInterner::new();
    let mut schema_ids = BTreeMap::new();
    for name in &schema_names {
        let id = interner.intern(&format!("schema-name:{name}"));
        schema_ids.insert(name.clone(), id);
    }
    let mut operation_ids = BTreeMap::new();
    for key in &operation_keys {
        let id = interner.intern(&format!("operation-key:{key}"));
        operation_ids.insert(key.clone(), id);
    }
    for document in [from, to] {
        for shape in document.schemas.values() {
            let mut refs = Vec::new();
            bridge_collect_refs(shape, &mut refs);
            for reference in refs {
                interner.intern(&format!("schema-name:{reference}"));
            }
        }
    }
    let model_from = bridge_model_fingerprint(from, &mut interner, &schema_ids, &operation_ids);
    let model_to = bridge_model_fingerprint(to, &mut interner, &schema_ids, &operation_ids);
    (model_from, model_to, schema_ids)
}
type SchemaSummaryEntry = (FingerprintDeltaClass, u64, Option<(u64, u64)>);
fn bridge_production_schema_summary(
    deltas: &[FingerprintDelta],
    schema_ids: &BTreeMap<String, u64>,
) -> Vec<SchemaSummaryEntry> {
    let mut entries = BTreeSet::new();
    for delta in deltas {
        let hint = delta
            .likely_rename
            .as_ref()
            .map(|hint| (schema_ids[&hint.from], schema_ids[&hint.to]));
        match delta.kind.as_str() {
            "schema_removed" => {
                let name = delta.before.as_deref().expect("removed schema name");
                entries.insert((FingerprintDeltaClass::Missing, schema_ids[name], hint));
            }
            "schema_added" => {
                let name = delta.after.as_deref().expect("added schema name");
                entries.insert((FingerprintDeltaClass::Added, schema_ids[name], hint));
            }
            _ if delta.class == FingerprintDeltaClass::Changed
                && delta.pointer.starts_with("/components/schemas/") =>
            {
                let rest = delta.pointer.trim_start_matches("/components/schemas/");
                let name = rest.split('/').next().expect("schema name");
                if let Some(id) = schema_ids.get(name) {
                    entries.insert((FingerprintDeltaClass::Changed, *id, None));
                }
            }
            _ => {}
        }
    }
    entries.into_iter().collect()
}
fn bridge_model_schema_summary(
    deltas: &[ModelDelta],
    schema_ids: &BTreeMap<String, u64>,
) -> Vec<SchemaSummaryEntry> {
    let schema_id_set: BTreeSet<u64> = schema_ids.values().copied().collect();
    let mut entries = BTreeSet::new();
    for delta in deltas {
        if !schema_id_set.contains(&delta.target) {
            continue;
        }
        let hint = delta
            .likely_rename
            .as_ref()
            .map(|hint| (hint.from_name, hint.to_name));
        entries.insert((delta.class, delta.target, hint));
    }
    entries.into_iter().collect()
}
fn bridge_production_gate_pass(
    deltas: &[FingerprintDelta],
    flags: crate::core::port_gate::PortFlags,
) -> bool {
    let drift_failed = deltas
        .iter()
        .any(|delta| !classify_delta(flags, delta.class).allowed);
    decide_gate(false, false, drift_failed).passed
}
#[test]
fn production_and_model_agree_on_rename_and_gate_semantics() {
    fn spec(schemas: Value, path_ref: &str) -> Value {
        json!({
            "openapi": "3.1.0",
            "paths": {
                "/a": {
                    "get": {
                        "operationId": "getA",
                        "responses": {
                            "200": {
                                "description": "ok",
                                "content": {
                                    "application/json": {
                                        "schema": { "$ref": format!("#/components/schemas/{path_ref}") }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "components": { "schemas": schemas }
        })
    }

    let cascade_old = spec(
        json!({
            "A": {
                "type": "object",
                "required": ["b"],
                "properties": { "b": { "$ref": "#/components/schemas/B" } }
            },
            "B": { "type": "object", "properties": { "value": { "type": "string" } } }
        }),
        "A",
    );
    let mut cascade_new = cascade_old.clone();
    let old_a = cascade_old["components"]["schemas"]["A"].clone();
    let old_b = cascade_old["components"]["schemas"]["B"].clone();
    cascade_new["components"]["schemas"]
        .as_object_mut()
        .unwrap()
        .remove("A");
    let mut new_b = old_a;
    replace_ref(&mut new_b, "B", "C");
    cascade_new["components"]["schemas"]["B"] = new_b;
    cascade_new["components"]["schemas"]["C"] = old_b;
    replace_ref(&mut cascade_new, "A", "B");

    let self_old = spec(
        json!({
            "Node": {
                "type": "object",
                "properties": {
                    "children": {
                        "type": "array",
                        "items": { "$ref": "#/components/schemas/Node" }
                    }
                }
            }
        }),
        "Node",
    );
    let mut self_new = self_old.clone();
    let node = self_old["components"]["schemas"]["Node"].clone();
    self_new["components"]["schemas"]
        .as_object_mut()
        .unwrap()
        .remove("Node");
    self_new["components"]["schemas"]["TreeNode"] = node;
    replace_ref(&mut self_new, "Node", "TreeNode");

    let swap_old = spec(
        json!({
            "A": { "type": "string" },
            "B": { "type": "integer" },
            "Wrapper": {
                "type": "object",
                "properties": { "w": { "$ref": "#/components/schemas/A" } }
            }
        }),
        "A",
    );
    let mut swap_new = swap_old.clone();
    swap_new["components"]["schemas"]["A"] = json!({ "type": "integer" });
    swap_new["components"]["schemas"]["B"] = json!({ "type": "string" });
    swap_new["components"]["schemas"]["Wrapper"]["properties"]["w"]["$ref"] =
        json!("#/components/schemas/B");
    replace_ref(&mut swap_new, "A", "B");

    let reuse_old = spec(
        json!({
            "A": { "type": "string" },
            "Old": { "type": "boolean" }
        }),
        "A",
    );
    let reuse_new = spec(
        json!({
            "A": { "type": "integer" },
            "New": { "type": "boolean" }
        }),
        "A",
    );

    let prose_old = spec(
        json!({ "A": { "type": "string", "description": "old prose" } }),
        "A",
    );
    let prose_new = spec(
        json!({ "A": { "type": "string", "description": "rewritten prose" } }),
        "A",
    );

    let added_old = spec(
        json!({
            "A": { "type": "string" },
            "B": { "type": "integer" }
        }),
        "A",
    );
    let added_new = spec(
        json!({
            "A": { "type": "boolean" },
            "C": { "type": "string" }
        }),
        "A",
    );

    let ref_follows_old = spec(
        json!({
            "A": { "type": "string" },
            "Wrapper": {
                "type": "object",
                "properties": { "w": { "$ref": "#/components/schemas/A" } }
            }
        }),
        "A",
    );
    let mut ref_follows_new = ref_follows_old.clone();
    let a_shape = ref_follows_old["components"]["schemas"]["A"].clone();
    ref_follows_new["components"]["schemas"]
        .as_object_mut()
        .unwrap()
        .remove("A");
    ref_follows_new["components"]["schemas"]["B"] = a_shape;
    replace_ref(&mut ref_follows_new, "A", "B");

    let cases: Vec<(&str, Value, Value, bool)> = vec![
        ("cascade", cascade_old, cascade_new, true),
        ("self_ref_rename", self_old, self_new, true),
        ("swap", swap_old, swap_new, false),
        ("reuse", reuse_old, reuse_new, false),
        ("prose_edit", prose_old, prose_new, true),
        ("added_missing_changed", added_old, added_new, false),
        ("ref_follows_rename", ref_follows_old, ref_follows_new, true),
    ];
    let both_flags = PortFlags {
        allow_added: true,
        allow_missing: true,
        ..PortFlags::default()
    };
    for (name, old_spec, new_spec, rename_only) in cases {
        let production_from = fingerprint(&old_spec);
        let production_to = fingerprint(&new_spec);
        let production_deltas = diff_fingerprints(&production_from, &production_to);
        let (model_from, model_to, schema_ids) = bridge_to_model(&production_from, &production_to);
        let model_deltas = model_diff_fingerprints(&model_from, &model_to);
        assert_eq!(
            bridge_production_schema_summary(&production_deltas, &schema_ids),
            bridge_model_schema_summary(&model_deltas, &schema_ids),
            "{name}: production vs model schema classification/hints differ; production={production_deltas:#?} model={model_deltas:#?}"
        );
        for flags in [PortFlags::default(), both_flags] {
            assert_eq!(
                bridge_production_gate_pass(&production_deltas, flags),
                gate_pass(flags, &model_from, &model_to, false),
                "{name}: gate pass disagrees for flags={flags:?}"
            );
        }
        if rename_only {
            assert!(
                gate_pass(both_flags, &model_from, &model_to, false),
                "{name}: rename/prose case should pass under both allow flags"
            );
            assert!(
                !gate_pass(PortFlags::default(), &model_from, &model_to, false)
                    || production_deltas.is_empty(),
                "{name}: non-equal case should fail zero flags"
            );
        }
        if name == "ref_follows_rename" {
            assert!(
                production_deltas
                    .iter()
                    .all(|delta| delta.kind != "schema_ref_changed"),
                "production should suppress ref changes following a rename: {production_deltas:#?}"
            );
            let wrapper_id = schema_ids["Wrapper"];
            assert!(
                model_deltas.iter().all(|delta| {
                    !(delta.class == FingerprintDeltaClass::Changed && delta.target == wrapper_id)
                }),
                "model bridge should not classify wrapper as changed: {model_deltas:#?}"
            );
        }
        if name == "swap" {
            assert!(
                production_deltas
                    .iter()
                    .any(|delta| delta.kind == "schema_ref_changed"),
                "unanchored swap must not suppress ref drift: {production_deltas:#?}"
            );
        }
    }
}
pub(super) fn replace_ref(value: &mut Value, old: &str, new: &str) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if key == "$ref"
                    && child
                        .as_str()
                        .is_some_and(|reference| reference == format!("#/components/schemas/{old}"))
                {
                    *child = json!(format!("#/components/schemas/{new}"));
                } else {
                    replace_ref(child, old, new);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                replace_ref(item, old, new);
            }
        }
        _ => {}
    }
}
