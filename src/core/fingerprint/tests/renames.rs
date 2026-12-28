use super::bridge::replace_ref;
use super::*;

#[test]
fn schema_rename_is_remove_add_pair_with_hint() {
    let old = base_spec();
    let mut new = base_spec();
    let schema = new["components"]["schemas"]["User"].clone();
    new["components"]["schemas"]
        .as_object_mut()
        .expect("schemas")
        .remove("User");
    new["components"]["schemas"]["Account"] = schema;
    replace_ref(&mut new, "User", "Account");
    let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
    let removed = deltas
        .iter()
        .find(|delta| delta.kind == "schema_removed")
        .expect("schema removed");
    assert_eq!(removed.class, FingerprintDeltaClass::Missing);
    assert_eq!(
        removed.likely_rename.as_ref().map(|hint| hint.to.as_str()),
        Some("Account")
    );
    let added = deltas
        .iter()
        .find(|delta| delta.kind == "schema_added")
        .expect("schema added");
    assert_eq!(added.class, FingerprintDeltaClass::Added);
    assert_eq!(
        added.likely_rename.as_ref().map(|hint| hint.from.as_str()),
        Some("User")
    );
    assert!(
        !deltas.iter().any(|delta| delta.kind == "schema_renamed"),
        "renames must never be collapsed: {deltas:?}"
    );
    assert!(
        !deltas
            .iter()
            .any(|delta| delta.kind == "schema_ref_changed"),
        "refs following a likely rename are accounted by the remove+add pair: {deltas:?}"
    );
}
#[test]
fn self_referential_schema_rename_is_paired_and_refs_are_suppressed() {
    let old = json!({
        "openapi": "3.1.0",
        "info": { "title": "T", "version": "1" },
        "paths": { "/nodes": { "get": {
            "operationId": "listNodes",
            "responses": { "200": { "description": "ok", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Node" }
            } } } }
        } } },
        "components": { "schemas": {
            "Node": {
                "type": "object",
                "required": ["children"],
                "properties": {
                    "children": { "type": "array", "items": { "$ref": "#/components/schemas/Node" } }
                }
            }
        } }
    });
    let mut new = old.clone();
    let schema = new["components"]["schemas"]["Node"].clone();
    new["components"]["schemas"]
        .as_object_mut()
        .unwrap()
        .remove("Node");
    new["components"]["schemas"]["TreeNode"] = schema;
    replace_ref(&mut new, "Node", "TreeNode");
    let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
    let removed = deltas
        .iter()
        .find(|delta| delta.kind == "schema_removed")
        .expect("removed");
    assert_eq!(
        removed.likely_rename.as_ref().map(|hint| hint.to.as_str()),
        Some("TreeNode")
    );
    let added = deltas
        .iter()
        .find(|delta| delta.kind == "schema_added")
        .expect("added");
    assert_eq!(
        added.likely_rename.as_ref().map(|hint| hint.from.as_str()),
        Some("Node")
    );
    assert!(
        !deltas
            .iter()
            .any(|delta| delta.kind == "schema_ref_changed"),
        "{deltas:?}"
    );
}
#[test]
fn cascade_schema_rename_a_to_b_while_b_to_c_passes_with_hints() {
    let old = json!({
        "openapi": "3.1.0",
        "info": { "title": "T", "version": "1" },
        "paths": { "/a": { "get": {
            "operationId": "getA",
            "responses": { "200": { "description": "ok", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/A" }
            } } } }
        } } },
        "components": { "schemas": {
            "A": {
                "type": "object",
                "required": ["b"],
                "properties": { "b": { "$ref": "#/components/schemas/B" } }
            },
            "B": {
                "type": "object",
                "properties": { "value": { "type": "string" } }
            }
        } }
    });
    let mut new = old.clone();
    let old_a = old["components"]["schemas"]["A"].clone();
    let old_b = old["components"]["schemas"]["B"].clone();
    new["components"]["schemas"]
        .as_object_mut()
        .unwrap()
        .remove("A");
    let mut new_b = old_a;
    replace_ref(&mut new_b, "B", "C");
    new["components"]["schemas"]["B"] = new_b;
    new["components"]["schemas"]["C"] = old_b;
    replace_ref(&mut new, "A", "B");
    let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
    let removed = deltas
        .iter()
        .find(|delta| delta.kind == "schema_removed")
        .expect("removed A");
    assert_eq!(removed.before.as_deref(), Some("A"));
    assert_eq!(
        removed.likely_rename.as_ref().map(|hint| hint.to.as_str()),
        Some("B")
    );
    let added = deltas
        .iter()
        .find(|delta| delta.kind == "schema_added")
        .expect("added C");
    assert_eq!(added.after.as_deref(), Some("C"));
    assert_eq!(
        added.likely_rename.as_ref().map(|hint| hint.from.as_str()),
        Some("B")
    );
    assert_eq!(deltas.len(), 2, "{deltas:#?}");
}
#[test]
fn changed_same_name_with_added_old_shape_is_drift_not_rename() {
    let old = json!({
        "openapi": "3.1.0",
        "paths": {},
        "components": { "schemas": {
            "A": { "type": "string" }
        } }
    });
    let new = json!({
        "openapi": "3.1.0",
        "paths": {},
        "components": { "schemas": {
            "A": { "type": "integer" },
            "B": { "type": "string" }
        } }
    });
    let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
    assert!(
        deltas.iter().any(|delta| {
            delta.kind == "schema_type_changed" && delta.pointer == "/components/schemas/A/type"
        }),
        "{deltas:#?}"
    );
    assert!(
        deltas.iter().any(|delta| {
            delta.kind == "schema_added"
                && delta.pointer == "/components/schemas/B"
                && delta.likely_rename.is_none()
        }),
        "{deltas:#?}"
    );
    assert!(
        deltas.iter().all(|delta| delta.likely_rename.is_none()),
        "a still-present name must not be paired as a rename: {deltas:#?}"
    );
}
fn assert_permutation_is_drift(old: &Value, new: &Value) {
    let deltas = diff_fingerprints(&fingerprint(old), &fingerprint(new));
    assert!(
        deltas
            .iter()
            .any(|delta| delta.kind == "schema_type_changed"),
        "same-name schema diffs must survive an unanchored permutation: {deltas:#?}"
    );
    assert!(
        deltas
            .iter()
            .any(|delta| delta.kind == "schema_ref_changed"),
        "an unanchored permutation must not suppress ref drift: {deltas:#?}"
    );
    assert!(
        deltas.iter().all(|delta| delta.likely_rename.is_none()
            || (delta.kind == "schema_removed" || delta.kind == "schema_added")),
        "only genuine remove+add pairs may carry rename hints: {deltas:#?}"
    );
}
#[test]
fn pure_schema_swap_is_same_name_drift_not_a_rename() {
    let old = json!({
        "openapi": "3.1.0",
        "paths": { "/a": { "get": { "responses": { "200": {
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/A" } } }
        } } } } },
        "components": { "schemas": {
            "A": { "type": "string" },
            "B": { "type": "integer" }
        } }
    });
    let mut new = old.clone();
    new["components"]["schemas"]["A"] = json!({ "type": "integer" });
    new["components"]["schemas"]["B"] = json!({ "type": "string" });
    replace_ref(&mut new, "A", "B");
    assert_permutation_is_drift(&old, &new);
}
#[test]
fn pure_schema_three_cycle_is_same_name_drift_not_a_rename() {
    let old = json!({
        "openapi": "3.1.0",
        "paths": { "/a": { "get": { "responses": { "200": {
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/A" } } }
        } } } } },
        "components": { "schemas": {
            "A": { "type": "string" },
            "B": { "type": "integer" },
            "C": { "type": "boolean" }
        } }
    });
    let mut new = old.clone();
    new["components"]["schemas"]["A"] = json!({ "type": "integer" });
    new["components"]["schemas"]["B"] = json!({ "type": "boolean" });
    new["components"]["schemas"]["C"] = json!({ "type": "string" });
    replace_ref(&mut new, "A", "C");
    assert_permutation_is_drift(&old, &new);
}
#[test]
fn unrelated_anchors_do_not_validate_a_pure_schema_swap() {
    let old = json!({
        "openapi": "3.1.0",
        "paths": { "/a": { "get": { "responses": { "200": {
            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/A" } } }
        } } } } },
        "components": { "schemas": {
            "A": { "type": "string" },
            "B": { "type": "integer" },
            "Old": { "type": "boolean" }
        } }
    });
    let mut new = old.clone();
    new["components"]["schemas"]["A"] = json!({ "type": "integer" });
    new["components"]["schemas"]["B"] = json!({ "type": "string" });
    new["components"]["schemas"]
        .as_object_mut()
        .expect("schemas")
        .remove("Old");
    new["components"]["schemas"]["New"] = json!({ "type": "boolean" });
    replace_ref(&mut new, "A", "B");
    assert_permutation_is_drift(&old, &new);
    let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
    assert!(
        deltas.iter().any(|delta| {
            delta.kind == "schema_removed"
                && delta
                    .likely_rename
                    .as_ref()
                    .is_some_and(|hint| hint.from == "Old" && hint.to == "New")
        }),
        "the independently anchored rename must remain: {deltas:#?}"
    );
}
