//! End-to-end tests for issue #139: `nasca changes --profile port` strict
//! port conformance gate in both git and plain-files modes.

use nasca::changes::{PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING};
use serde_json::{Value, json};

use super::helpers::*;

fn self_referential_spec() -> Value {
    json!({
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
    })
}

#[test]
fn port_self_referential_rename_passes_with_both_allow_flags() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.spec_a = self_referential_spec();
        scenario.spec_b = self_referential_spec();
        let schema = scenario.spec_b["components"]["schemas"]["Node"].clone();
        scenario.spec_b["components"]["schemas"]
            .as_object_mut()
            .unwrap()
            .remove("Node");
        scenario.spec_b["components"]["schemas"]["TreeNode"] = schema;
        replace_ref(&mut scenario.spec_b, "Node", "TreeNode");
        let mut evidence_a = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1nodes": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 1, "end_line": 1}},
                "/paths/GET ~1nodes/responses/200": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 2, "end_line": 2}},
                "/components/schemas/Node": {"evidence": "static", "citation": {"file": "src/main.rs", "start_line": 3, "end_line": 3}}
            }
        });
        let mut evidence_b = evidence_a.clone();
        let node = evidence_b["elements"]
            .as_object_mut()
            .unwrap()
            .remove("/components/schemas/Node")
            .unwrap();
        evidence_b["elements"]
            .as_object_mut()
            .unwrap()
            .insert("/components/schemas/TreeNode".to_owned(), node);
        evidence_a["format_version"] = json!("1.0");
        scenario.evidence_a = Some(evidence_a);
        scenario.evidence_b = Some(evidence_b);

        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert_eq!(find_grade(&report, "PORT-MISSING").len(), 1);
        assert_eq!(find_grade(&report, "PORT-ADDED").len(), 1);
        assert!(find_grade(&report, "PORT-DRIFT").is_empty(), "{report}");
        assert_eq!(
            find_grade(&report, "PORT-MISSING")[0]["likely_rename"]["to"],
            "TreeNode"
        );

        let output = run_scenario(mode, &scenario, &["--allow-added", "--allow-missing"], true);
        assert!(
            output.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["added"], 1);
        assert_eq!(report["port_gate"]["missing"], 1);
    }
}

#[test]
fn port_cascade_rename_passes_with_both_allow_flags() {
    for mode in modes() {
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
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1a": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 1, "end_line": 1}},
                "/paths/GET ~1a/responses/200": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 2, "end_line": 2}},
                "/components/schemas/A": {"evidence": "static", "citation": {"file": "src/main.rs", "start_line": 3, "end_line": 3}},
                "/components/schemas/B": {"evidence": "static", "citation": {"file": "src/main.rs", "start_line": 4, "end_line": 4}}
            }
        });
        let scenario = Scenario {
            spec_a: old,
            spec_b: new,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert!(find_grade(&report, "PORT-DRIFT").is_empty(), "{report}");
        assert_eq!(
            find_grade(&report, "PORT-MISSING")[0]["likely_rename"]["to"],
            "B"
        );
        assert_eq!(
            find_grade(&report, "PORT-ADDED")[0]["likely_rename"]["from"],
            "B"
        );
        let output = run_scenario(mode, &scenario, &["--allow-added", "--allow-missing"], true);
        assert!(
            output.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[test]
fn port_changed_same_name_with_added_old_shape_is_drift_without_rename_hint() {
    for mode in modes() {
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
                "A": { "type": "string" }
            } }
        });
        let mut new = old.clone();
        new["components"]["schemas"]["A"] = json!({ "type": "integer" });
        new["components"]["schemas"]["B"] = json!({ "type": "string" });
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1a": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 1, "end_line": 1}},
                "/paths/GET ~1a/responses/200": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 2, "end_line": 2}},
                "/components/schemas/A": {"evidence": "static", "citation": {"file": "src/main.rs", "start_line": 3, "end_line": 3}},
                "/components/schemas/B": {"evidence": "static", "citation": {"file": "src/main.rs", "start_line": 4, "end_line": 4}}
            }
        });
        let scenario = Scenario {
            spec_a: old,
            spec_b: new,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        let output = run_scenario(mode, &scenario, &["--allow-added"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert!(
            find_grade(&report, "PORT-DRIFT").iter().any(|change| {
                change["kind"] == "schema_type_changed"
                    && change["pointer"] == "/components/schemas/A/type"
            }),
            "{}: {report}",
            mode.label()
        );
        assert!(
            report["changes"]
                .as_array()
                .expect("changes")
                .iter()
                .all(|change| change.get("likely_rename").is_none()),
            "{}: unvacated name must not carry a rename hint: {report}",
            mode.label()
        );
    }
}

#[test]
fn port_pure_schema_permutations_fail_without_flags() {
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
            "A": { "type": "string" },
            "B": { "type": "integer" }
        } }
    });
    let mut swap = old.clone();
    swap["components"]["schemas"]["A"] = json!({ "type": "integer" });
    swap["components"]["schemas"]["B"] = json!({ "type": "string" });
    replace_ref(&mut swap, "A", "B");

    let mut cycle_old = old.clone();
    cycle_old["components"]["schemas"]["C"] = json!({ "type": "boolean" });
    let mut cycle = swap.clone();
    cycle["components"]["schemas"]["B"] = json!({ "type": "boolean" });
    cycle["components"]["schemas"]["C"] = json!({ "type": "string" });
    replace_ref(&mut cycle, "B", "C");

    let mut swap_with_anchor_old = old.clone();
    swap_with_anchor_old["components"]["schemas"]["Old"] = json!({ "type": "boolean" });
    let mut swap_with_anchor = swap.clone();
    swap_with_anchor["components"]["schemas"]["New"] = json!({ "type": "boolean" });

    let evidence = json!({ "format_version": "1.0", "elements": {} });
    for (label, spec_a, spec_b) in [
        ("swap", old, swap),
        ("three-cycle", cycle_old, cycle),
        (
            "swap-with-unrelated-anchor",
            swap_with_anchor_old,
            swap_with_anchor,
        ),
    ] {
        for mode in modes() {
            let scenario = Scenario {
                spec_a: spec_a.clone(),
                spec_b: spec_b.clone(),
                evidence_a: Some(evidence.clone()),
                evidence_b: Some(evidence.clone()),
                fingerprint_b_version: None,
            };
            let output = run_scenario(mode, &scenario, &[], true);
            let report = parse_report(&output);
            assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
            let drift = find_grade(&report, "PORT-DRIFT");
            for kind in ["schema_type_changed", "schema_ref_changed"] {
                assert!(
                    drift.iter().any(|change| change["kind"] == kind),
                    "{} {label}: missing {kind}: {report}",
                    mode.label()
                );
            }
        }
    }
}

#[test]
fn port_one_of_change_joins_property_evidence() {
    for mode in modes() {
        let spec = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": {},
            "components": { "schemas": {
                "Choice": {
                    "type": "object",
                    "properties": {
                        "value": {
                            "oneOf": [{"type": "string"}, {"type": "number"}]
                        }
                    }
                }
            } }
        });
        let mut changed = spec.clone();
        changed["components"]["schemas"]["Choice"]["properties"]["value"]["oneOf"] =
            json!([{"type": "string"}, {"type": "boolean"}]);
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/components/schemas/Choice": {"evidence": "static", "citation": {"file": "src/choice.rs", "start_line": 1, "end_line": 1}},
                "/components/schemas/Choice/properties/value": {"evidence": "cited", "citation": {"file": "src/choice.rs", "start_line": 5, "end_line": 5}}
            }
        });
        let scenario = Scenario {
            spec_a: spec,
            spec_b: changed,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let drift = find_grade(&report, "PORT-DRIFT")
            .into_iter()
            .find(|change| change["kind"] == "schema_one_of_changed")
            .unwrap_or_else(|| panic!("{}: {report}", mode.label()));
        assert_eq!(
            drift["pointer"],
            "/components/schemas/Choice/properties/value/oneOf"
        );
        for side in ["evidence_before", "evidence_after"] {
            assert_eq!(
                drift[side]["pointer"],
                "/components/schemas/Choice/properties/value",
                "{}: {report}",
                mode.label()
            );
            assert_eq!(
                drift[side]["citation"]["file"],
                "src/choice.rs",
                "{}: {report}",
                mode.label()
            );
            assert_eq!(drift[side]["citation"]["start_line"], 5);
        }
    }
}

#[test]
fn port_path_item_parameters_join_path_item_evidence_pointers() {
    for mode in modes() {
        let spec = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": { "/items": {
                "parameters": [
                    { "name": "limit", "in": "query", "required": false, "schema": { "type": "string" } },
                    { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
                ],
                "get": {
                    "operationId": "getItem",
                    "responses": { "200": { "description": "ok" } }
                }
            } }
        });
        let mut changed = spec.clone();
        changed["paths"]["/items"]["parameters"][1]["schema"]["type"] = json!("integer");
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1items": {"evidence": "cited", "citation": {"file": "src/items.rs", "start_line": 1, "end_line": 1}},
                "/paths/GET ~1items/responses/200": {"evidence": "cited", "citation": {"file": "src/items.rs", "start_line": 2, "end_line": 2}},
                "/paths/~1items/parameters/0": {"evidence": "cited", "citation": {"file": "src/limit.rs", "start_line": 10, "end_line": 10}},
                "/paths/~1items/parameters/1": {"evidence": "cited", "citation": {"file": "src/id.rs", "start_line": 20, "end_line": 20}}
            }
        });
        let scenario = Scenario {
            spec_a: spec,
            spec_b: changed,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let drift = find_grade(&report, "PORT-DRIFT")
            .into_iter()
            .find(|change| change["kind"] == "schema_type_changed")
            .unwrap_or_else(|| panic!("{}: {report}", mode.label()));
        // Raw path-item order is [limit, id], while the fingerprint sorts
        // (in, name) with path `id` first; the public pointer and evidence
        // both use the raw path-item pointer for `id`.
        assert_eq!(drift["pointer"], "/paths/~1items/parameters/1/type");
        for side in ["evidence_before", "evidence_after"] {
            assert_eq!(
                drift[side]["pointer"],
                "/paths/~1items/parameters/1",
                "{}: {report}",
                mode.label()
            );
            assert_eq!(drift[side]["citation"]["file"], "src/id.rs");
            assert_eq!(drift[side]["citation"]["start_line"], 20);
        }
    }
}

#[test]
fn port_referenced_path_item_parameters_join_target_evidence_pointers() {
    // An empty `parameters:` beside the reference is not the one that counts.
    for (mode, empty) in modes()
        .into_iter()
        .flat_map(|mode| [(mode, false), (mode, true)])
    {
        let mut spec = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": { "/items": { "$ref": "#/components/pathItems/Item" } },
            "components": { "pathItems": { "Item": {
                "parameters": [
                    { "name": "limit", "in": "query", "required": false, "schema": { "type": "string" } }
                ],
                "get": {
                    "operationId": "getItem",
                    "responses": { "200": { "description": "ok" } }
                }
            } } }
        });
        if empty {
            spec["paths"]["/items"]["parameters"] = Value::Null;
        }
        let mut changed = spec.clone();
        changed["components"]["pathItems"]["Item"]["parameters"][0]["schema"]["type"] =
            json!("integer");
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1items": {"evidence": "cited", "citation": {"file": "src/items.rs", "start_line": 1, "end_line": 1}},
                "/paths/GET ~1items/responses/200": {"evidence": "cited", "citation": {"file": "src/items.rs", "start_line": 2, "end_line": 2}},
                "/components/pathItems/Item/parameters/0": {"evidence": "cited", "citation": {"file": "src/limit.rs", "start_line": 10, "end_line": 10}}
            }
        });
        let scenario = Scenario {
            spec_a: spec,
            spec_b: changed,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        // The evidence format has no pointers under /components/pathItems, so
        // the gate refuses this sidecar (issue #186). The join still finds it.
        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(
            &output,
            &report,
            PORT_EXIT_EVIDENCE_MISSING,
            "missing_evidence",
        );
        let output = run_scenario(mode, &scenario, &["--skip-evidence"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let drift = find_grade(&report, "PORT-DRIFT")
            .into_iter()
            .find(|change| change["kind"] == "schema_type_changed")
            .unwrap_or_else(|| panic!("{}: {report}", mode.label()));
        assert_eq!(
            drift["pointer"],
            "/components/pathItems/Item/parameters/0/type"
        );
        for side in ["evidence_before", "evidence_after"] {
            assert_eq!(
                drift[side]["pointer"],
                "/components/pathItems/Item/parameters/0",
                "{}: {report}",
                mode.label()
            );
            assert_eq!(drift[side]["citation"]["file"], "src/limit.rs");
        }
    }
}

#[test]
fn port_reordered_parameters_join_correct_raw_evidence_pointers() {
    for mode in modes() {
        let spec = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": { "/items": { "get": {
                "operationId": "listItems",
                "parameters": [
                    { "name": "verbose", "in": "query", "required": true, "schema": { "type": "boolean" } },
                    { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
                ],
                "responses": { "200": { "description": "ok" } }
            } } }
        });
        let mut changed = spec.clone();
        changed["paths"]["/items"]["get"]["parameters"][1]["schema"]["type"] = json!("integer");
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1items/parameters/0": {"evidence": "cited", "citation": {"file": "src/verbose.rs", "start_line": 10, "end_line": 10}},
                "/paths/GET ~1items/parameters/1": {"evidence": "cited", "citation": {"file": "src/id.rs", "start_line": 20, "end_line": 20}}
            }
        });
        let scenario = Scenario {
            spec_a: spec,
            spec_b: changed,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let drift = find_grade(&report, "PORT-DRIFT")
            .into_iter()
            .find(|change| change["kind"] == "schema_type_changed")
            .unwrap_or_else(|| panic!("{}: {report}", mode.label()));
        // `id` is raw parameter 1 in the contract; the pointer must resolve
        // against OpenAPI rather than the fingerprint's sorted index 0.
        assert_eq!(drift["pointer"], "/paths/GET ~1items/parameters/1/type");
        assert_eq!(
            drift["evidence_before"]["citation"]["file"],
            "src/id.rs",
            "{}: verbose evidence misattributed: {report}",
            mode.label()
        );
        assert_eq!(drift["evidence_before"]["citation"]["start_line"], 20);
        assert_eq!(drift["evidence_after"]["citation"]["file"], "src/id.rs");
        assert_eq!(drift["evidence_after"]["citation"]["start_line"], 20);
    }
}
