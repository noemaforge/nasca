use super::*;
pub(super) fn parse_cycle_input(value: &Value) -> (BTreeMap<u64, Vec<u64>>, u64, u64) {
    let object = expect_object(value, "cycle input");
    let edge_list = parse_vec(get(object, "edges", "cycle input"), "edges", |value| {
        let pair = expect_array(value, "cycle edge");
        assert_eq!(pair.len(), 2, "cycle edge must have two ids");
        (
            expect_u64(&pair[0], "cycle edge source"),
            expect_u64(&pair[1], "cycle edge target"),
        )
    });
    let mut edges: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for (source, target) in edge_list {
        edges.entry(source).or_default().push(target);
    }
    let source = expect_u64(get(object, "source", "cycle input"), "cycle source");
    let target = expect_u64(get(object, "target", "cycle input"), "cycle target");
    (edges, source, target)
}
pub(super) fn parse_shape(value: &Value, what: &str) -> Vec<(u64, u64)> {
    parse_vec(value, what, |entry| {
        let pair = expect_array(entry, what);
        assert_eq!(pair.len(), 2, "{what} entry must have two ids");
        (expect_u64(&pair[0], what), expect_u64(&pair[1], what))
    })
}
pub(super) fn parse_model_operation(value: &Value) -> ModelOperation {
    let object = expect_object(value, "ModelOperation");
    ModelOperation {
        key: expect_u64(get(object, "key", "ModelOperation"), "ModelOperation.key"),
        shape: parse_shape(
            get(object, "shape", "ModelOperation"),
            "ModelOperation.shape",
        ),
    }
}
pub(super) fn parse_model_schema(value: &Value) -> ModelSchema {
    let object = expect_object(value, "ModelSchema");
    ModelSchema {
        name: expect_u64(get(object, "name", "ModelSchema"), "ModelSchema.name"),
        shape: parse_shape(get(object, "shape", "ModelSchema"), "ModelSchema.shape"),
        refs: parse_u64_list(get(object, "refs", "ModelSchema"), "ModelSchema.refs"),
    }
}
pub(super) fn parse_model_contract(value: &Value) -> ModelContract {
    let object = expect_object(value, "ModelContract");
    ModelContract {
        operations: parse_vec(
            get(object, "operations", "ModelContract"),
            "ModelContract.operations",
            parse_model_operation,
        ),
        schemas: parse_vec(
            get(object, "schemas", "ModelContract"),
            "ModelContract.schemas",
            parse_model_schema,
        ),
        path_item_refs: parse_shape(
            get(object, "pathItemRefs", "ModelContract"),
            "ModelContract.pathItemRefs",
        ),
    }
}
pub(super) fn parse_model_operation_view(value: &Value) -> ModelOperationView {
    let object = expect_object(value, "ModelOperationView");
    ModelOperationView {
        key: expect_u64(
            get(object, "key", "ModelOperationView"),
            "ModelOperationView.key",
        ),
        shape: parse_opt_nat_list(
            get(object, "shape", "ModelOperationView"),
            "ModelOperationView.shape",
        ),
    }
}
pub(super) fn encode_model_operation_view(view: &ModelOperationView) -> Value {
    json!({
        "key": view.key,
        "shape": encode_opt_nat_list(&view.shape),
    })
}
pub(super) fn parse_model_schema_view(value: &Value) -> ModelSchemaView {
    let object = expect_object(value, "ModelSchemaView");
    ModelSchemaView {
        name: expect_u64(
            get(object, "name", "ModelSchemaView"),
            "ModelSchemaView.name",
        ),
        shape: parse_opt_nat_list(
            get(object, "shape", "ModelSchemaView"),
            "ModelSchemaView.shape",
        ),
        refs: parse_u64_list(
            get(object, "refs", "ModelSchemaView"),
            "ModelSchemaView.refs",
        ),
    }
}
pub(super) fn encode_model_schema_view(view: &ModelSchemaView) -> Value {
    json!({
        "name": view.name,
        "shape": encode_opt_nat_list(&view.shape),
        "refs": view.refs,
    })
}
pub(super) fn parse_model_fingerprint(value: &Value) -> ModelFingerprint {
    let object = expect_object(value, "ModelFingerprint");
    ModelFingerprint {
        version: expect_u64(
            get(object, "version", "ModelFingerprint"),
            "ModelFingerprint.version",
        ),
        operations: parse_vec(
            get(object, "operations", "ModelFingerprint"),
            "ModelFingerprint.operations",
            parse_model_operation_view,
        ),
        schemas: parse_vec(
            get(object, "schemas", "ModelFingerprint"),
            "ModelFingerprint.schemas",
            parse_model_schema_view,
        ),
        path_item_refs: parse_opt_nat_list(
            get(object, "pathItemRefs", "ModelFingerprint"),
            "ModelFingerprint.pathItemRefs",
        ),
    }
}
pub(super) fn encode_model_fingerprint(document: &ModelFingerprint) -> Value {
    json!({
        "version": document.version,
        "operations": document.operations.iter().map(encode_model_operation_view).collect::<Vec<_>>(),
        "schemas": document.schemas.iter().map(encode_model_schema_view).collect::<Vec<_>>(),
        "pathItemRefs": encode_opt_nat_list(&document.path_item_refs),
    })
}
pub(super) fn parse_delta_class(value: &Value) -> FingerprintDeltaClass {
    match expect_str(value, "FingerprintDeltaClass") {
        "added" => FingerprintDeltaClass::Added,
        "missing" => FingerprintDeltaClass::Missing,
        "changed" => FingerprintDeltaClass::Changed,
        other => panic!("unknown FingerprintDeltaClass {other:?}"),
    }
}
pub(super) fn parse_model_delta(value: &Value) -> ModelDelta {
    let object = expect_object(value, "ModelDelta");
    let hint_value = get(object, "likelyRename", "ModelDelta");
    let likely_rename = if hint_value.is_null() {
        None
    } else {
        let hint_object = expect_object(hint_value, "ModelLikelyRename");
        Some(ModelLikelyRename {
            from_name: expect_u64(
                get(hint_object, "fromName", "ModelLikelyRename"),
                "ModelLikelyRename.fromName",
            ),
            to_name: expect_u64(
                get(hint_object, "toName", "ModelLikelyRename"),
                "ModelLikelyRename.toName",
            ),
        })
    };
    ModelDelta {
        class: parse_delta_class(get(object, "deltaClass", "ModelDelta")),
        target: expect_u64(get(object, "target", "ModelDelta"), "ModelDelta.target"),
        likely_rename,
    }
}
pub(super) fn encode_model_delta(delta: &ModelDelta) -> Value {
    let likely_rename = match &delta.likely_rename {
        None => Value::Null,
        Some(hint) => json!({"fromName": hint.from_name, "toName": hint.to_name}),
    };
    let class = match delta.class {
        FingerprintDeltaClass::Added => "added",
        FingerprintDeltaClass::Missing => "missing",
        FingerprintDeltaClass::Changed => "changed",
    };
    json!({
        "deltaClass": class,
        "target": delta.target,
        "likelyRename": likely_rename,
    })
}
pub(super) fn parse_model_delta_list(value: &Value) -> Vec<ModelDelta> {
    parse_vec(value, "ModelDelta list", parse_model_delta)
}

pub(super) fn replay_arm(model: &str, rust_name: &str, cases: &[Value]) -> Option<usize> {
    let count = match (model, rust_name) {
        ("Brief", "reference_closure") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "closure input");
                let roots = parse_vec(get(object, "roots", "closure input"), "roots", |value| {
                    expect_u64(value, "closure root")
                });
                let edge_list =
                    parse_vec(get(object, "edges", "closure input"), "edges", |value| {
                        let pair = expect_array(value, "closure edge");
                        assert_eq!(pair.len(), 2, "closure edge must have two ids");
                        (
                            expect_u64(&pair[0], "closure edge source"),
                            expect_u64(&pair[1], "closure edge target"),
                        )
                    });
                let mut edges: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
                for (source, target) in edge_list {
                    edges.entry(source).or_default().push(target);
                }
                (roots, edges)
            },
            |(roots, edges)| reference_closure(&roots, &edges),
            |value| {
                parse_vec(value, "closure output", |value| {
                    expect_u64(value, "closure output id")
                })
                .into_iter()
                .collect::<BTreeSet<_>>()
            },
            |value| json!(value.iter().copied().collect::<Vec<_>>()),
        ),
        ("Brief", "acceptance_checklist") => replay(
            model,
            rust_name,
            cases,
            |value| expect_u64(value, "checklist input"),
            acceptance_checklist,
            |value| expect_u64(value, "checklist output"),
            |value| json!(value),
        ),
        ("Brief", "manifest_contains") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "manifestContains input");
                let scope = parse_vec(
                    get(object, "scope", "manifestContains input"),
                    "scope",
                    |value| expect_u64(value, "scope operation"),
                )
                .into_iter()
                .collect::<BTreeSet<_>>();
                let operation = expect_u64(
                    get(object, "operation", "manifestContains input"),
                    "manifest operation",
                );
                (scope, operation)
            },
            |(scope, operation)| manifest_contains(&scope, &operation),
            |value| expect_bool(value, "manifestContains output"),
            |value| json!(value),
        ),
        ("Brief", "closes_cycle") => replay(
            model,
            rust_name,
            cases,
            parse_cycle_input,
            |(edges, source, target)| closes_cycle(&edges, &source, &target),
            |value| expect_bool(value, "closesCycle output"),
            |value| json!(value),
        ),
        ("Brief", "is_backedge") => replay(
            model,
            rust_name,
            cases,
            parse_cycle_input,
            |(edges, source, target)| is_backedge(&edges, &source, &target),
            |value| expect_bool(value, "isBackedge output"),
            |value| json!(value),
        ),
        ("Fingerprint", "model_is_structural_field") => replay(
            model,
            rust_name,
            cases,
            |value| expect_u64(value, "isStructuralField input"),
            model_is_structural_field,
            |value| expect_bool(value, "isStructuralField output"),
            |value| json!(value),
        ),
        ("Fingerprint", "model_is_prose_field") => replay(
            model,
            rust_name,
            cases,
            |value| expect_u64(value, "isProseField input"),
            model_is_prose_field,
            |value| expect_bool(value, "isProseField output"),
            |value| json!(value),
        ),
        ("Fingerprint", "model_field_value") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "fieldValue input");
                (
                    expect_u64(get(object, "field", "fieldValue input"), "fieldValue.field"),
                    parse_shape(get(object, "shape", "fieldValue input"), "fieldValue.shape"),
                )
            },
            |(field, shape)| model_field_value(field, &shape),
            |value| parse_opt_nat(value, "fieldValue output"),
            |value| encode_opt_nat(*value),
        ),
        ("Fingerprint", "model_canonical_shape") => replay(
            model,
            rust_name,
            cases,
            |value| parse_shape(value, "canonicalShape input"),
            |shape| model_canonical_shape(&shape),
            |value| parse_opt_nat_list(value, "canonicalShape output"),
            |value| encode_opt_nat_list(value),
        ),
        ("Fingerprint", "model_fingerprint") => replay(
            model,
            rust_name,
            cases,
            parse_model_contract,
            |contract| model_fingerprint(&contract),
            parse_model_fingerprint,
            encode_model_fingerprint,
        ),
        ("Fingerprint", "model_diff_fingerprints") => replay(
            model,
            rust_name,
            cases,
            |value| {
                let object = expect_object(value, "diffFingerprints input");
                (
                    parse_model_fingerprint(get(object, "from", "diffFingerprints input")),
                    parse_model_fingerprint(get(object, "to", "diffFingerprints input")),
                )
            },
            |(from, to)| model_diff_fingerprints(&from, &to),
            parse_model_delta_list,
            |deltas| json!(deltas.iter().map(encode_model_delta).collect::<Vec<_>>()),
        ),
        _ => return None,
    };
    Some(count)
}
