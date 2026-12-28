//! End-to-end tests for issue #139: `nasca changes --profile port` strict
//! port conformance gate in both git and plain-files modes.

use std::process::Command;

use nasca::changes::{PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PORT_EXIT_SKEW};
use serde_json::json;
use tempfile::tempdir;

use super::helpers::*;

#[test]
fn port_exit_codes_are_distinct_from_existing_semantics() {
    assert_eq!(PORT_EXIT_DRIFT, 3);
    assert_eq!(PORT_EXIT_EVIDENCE_MISSING, 4);
    assert_eq!(PORT_EXIT_SKEW, 5);
}

#[test]
fn port_prose_only_edit_passes_with_zero_flags() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        prose_edit(&mut scenario.spec_b);
        let output = run_scenario(mode, &scenario, &[], true);
        assert!(
            output.status.success(),
            "{}: exit {:?}, report: {}",
            mode.label(),
            output.status.code(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["profile"], "port", "{}", mode.label());
        assert_eq!(report["changes"], json!([]), "{}: {report}", mode.label());
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["exit_code"], 0);
        assert_eq!(report["port_gate"]["added"], 0);
        assert_eq!(report["port_gate"]["missing"], 0);
        assert_eq!(report["port_gate"]["changed"], 0);
        assert_eq!(report["port_gate"]["fingerprint_skew"], false);
        assert_eq!(report["port_gate"]["evidence_missing"], false);
    }
}

#[test]
fn port_strict_default_fails_changed_field_and_allow_flags_do_not_relax_it() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.spec_b["components"]["schemas"]["User"]["properties"]["id"]["type"] =
            json!("integer");
        scenario.evidence_b = Some(evidence(7, 6));

        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert_eq!(report["port_gate"]["changed"], 1, "{}", mode.label());
        let drifts = find_grade(&report, "PORT-DRIFT");
        assert_eq!(drifts.len(), 1, "{}: {report}", mode.label());
        let drift = drifts[0];
        assert_eq!(drift["kind"], "schema_type_changed");
        assert_eq!(
            drift["pointer"],
            "/components/schemas/User/properties/id/type"
        );
        assert_eq!(
            drift["evidence_before"]["citation"]["start_line"],
            5,
            "{}",
            mode.label()
        );
        assert_eq!(
            drift["evidence_after"]["citation"]["start_line"],
            7,
            "{}",
            mode.label()
        );

        // Added/missing relaxations never permit a changed field.
        let output = run_scenario(mode, &scenario, &["--allow-added", "--allow-missing"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
    }
}

#[test]
fn port_format_delta_fails_without_any_relaxation() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.spec_b["components"]["schemas"]["User"]["properties"]["id"]["format"] =
            json!("int64");
        let output = run_scenario(
            mode,
            &scenario,
            &["--allow-added", "--allow-missing", "--skip-evidence"],
            true,
        );
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let drift = find_grade(&report, "PORT-DRIFT");
        assert!(
            drift
                .iter()
                .any(|change| change["kind"] == "schema_format_changed"),
            "{}: {report}",
            mode.label()
        );
    }
}

#[test]
fn port_added_and_missing_deltas_require_their_own_flags() {
    for mode in modes() {
        // Added schema: fails by default and under only --allow-missing.
        let mut added = Scenario::identical();
        added.spec_b["components"]["schemas"]["Extra"] = json!({
            "type": "object",
            "properties": { "x": { "type": "string" } }
        });
        let output = run_scenario(mode, &added, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert_eq!(
            find_grade(&report, "PORT-ADDED").len(),
            1,
            "{}",
            mode.label()
        );

        let output = run_scenario(mode, &added, &["--allow-missing"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");

        let output = run_scenario(mode, &added, &["--allow-added"], true);
        assert!(
            output.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["added"], 1);
        assert_eq!(find_grade(&report, "PORT-ADDED").len(), 1);

        // Missing schema: fails by default and under only --allow-added.
        let mut missing = Scenario::identical();
        missing.spec_b["components"]["schemas"]
            .as_object_mut()
            .expect("schemas")
            .remove("Unused");
        let output = run_scenario(mode, &missing, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert_eq!(
            find_grade(&report, "PORT-MISSING").len(),
            1,
            "{}",
            mode.label()
        );

        let output = run_scenario(mode, &missing, &["--allow-added"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");

        let output = run_scenario(mode, &missing, &["--allow-missing"], true);
        assert!(
            output.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["missing"], 1);
        assert_eq!(find_grade(&report, "PORT-MISSING").len(), 1);
    }
}

#[test]
fn port_schema_rename_passes_only_with_both_flags_and_renders_hint() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        let widget = scenario.spec_b["components"]["schemas"]["Widget"].clone();
        scenario.spec_b["components"]["schemas"]
            .as_object_mut()
            .expect("schemas")
            .remove("Widget");
        scenario.spec_b["components"]["schemas"]["Gadget"] = widget;
        replace_ref(&mut scenario.spec_b, "Widget", "Gadget");
        scenario.evidence_b = Some(evidence(5, 6));

        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let missing = find_grade(&report, "PORT-MISSING");
        let added = find_grade(&report, "PORT-ADDED");
        assert_eq!(missing.len(), 1, "{}: {report}", mode.label());
        assert_eq!(added.len(), 1, "{}: {report}", mode.label());
        assert_eq!(missing[0]["kind"], "schema_removed");
        assert_eq!(added[0]["kind"], "schema_added");
        assert_eq!(missing[0]["likely_rename"]["from"], "Widget");
        assert_eq!(missing[0]["likely_rename"]["to"], "Gadget");
        assert_eq!(added[0]["likely_rename"]["from"], "Widget");
        assert_eq!(added[0]["likely_rename"]["to"], "Gadget");
        assert!(
            !report["changes"]
                .as_array()
                .expect("changes")
                .iter()
                .any(|change| change["grade"] == "PORT-DRIFT"),
            "a rename must not be collapsed into a ref drift: {report}"
        );

        for flags in [&["--allow-added"][..], &["--allow-missing"][..]] {
            let output = run_scenario(mode, &scenario, flags, true);
            let report = parse_report(&output);
            assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        }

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

        let human = run_scenario(
            mode,
            &scenario,
            &["--allow-added", "--allow-missing"],
            false,
        );
        assert!(
            human.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&human.stdout)
        );
        let markdown = String::from_utf8_lossy(&human.stdout);
        assert!(markdown.contains("PORT-ADDED"), "{markdown}");
        assert!(markdown.contains("PORT-MISSING"), "{markdown}");
        assert!(
            markdown.contains("likely rename: `Widget` -> `Gadget`"),
            "{markdown}"
        );
    }
}

#[test]
fn port_missing_evidence_fails_with_exit_4_and_skip_evidence_warns() {
    for mode in modes() {
        for missing_side in ["from", "to"] {
            let mut scenario = Scenario::identical();
            if missing_side == "from" {
                scenario.evidence_a = None;
            } else {
                scenario.evidence_b = None;
            }
            let output = run_scenario(mode, &scenario, &[], true);
            let report = parse_report(&output);
            assert_gate_failure(
                &output,
                &report,
                PORT_EXIT_EVIDENCE_MISSING,
                "missing_evidence",
            );
            assert_eq!(report["port_gate"]["evidence_missing"], true);
            assert_eq!(
                find_grade(&report, "EVIDENCE-MISSING").len(),
                1,
                "{} {missing_side}: {report}",
                mode.label()
            );

            let output = run_scenario(mode, &scenario, &["--skip-evidence"], true);
            assert!(
                output.status.success(),
                "{} {missing_side}: exit {:?}, report: {}",
                mode.label(),
                output.status.code(),
                String::from_utf8_lossy(&output.stdout)
            );
            let report = parse_report(&output);
            assert_eq!(report["port_gate"]["passed"], true);
            assert_eq!(report["port_gate"]["evidence_missing"], true);
            assert_eq!(report["port_gate"]["skip_evidence"], true);
            let warnings = report["warnings"].as_array().expect("warnings");
            assert!(
                warnings.iter().any(|warning| warning
                    .as_str()
                    .unwrap_or("")
                    .contains("--skip-evidence set")
                    && warning
                        .as_str()
                        .unwrap_or("")
                        .contains("evidence.json missing")),
                "{} {missing_side}: {report}",
                mode.label()
            );
            assert_eq!(find_grade(&report, "EVIDENCE-MISSING").len(), 1);
        }
    }
}

#[test]
fn port_fingerprint_skew_fails_naming_changed_fields_and_accepts_exact_pair() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.fingerprint_b_version = Some(2);

        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_SKEW, "fingerprint_skew");
        assert_eq!(report["port_gate"]["fingerprint_skew"], true);
        assert_eq!(report["port_gate"]["from_fingerprint"], 1);
        assert_eq!(report["port_gate"]["to_fingerprint"], 2);
        let skew = find_grade(&report, "FINGERPRINT-SKEW");
        assert_eq!(skew.len(), 1, "{}: {report}", mode.label());
        let detail = skew[0]["detail"].as_str().expect("skew detail");
        assert!(detail.contains("operation.deprecated"), "{detail}");
        assert!(
            !detail.contains("schema.readOnly"),
            "schema.readOnly is already retained in v1: {detail}"
        );
        assert!(
            report["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .any(|warning| warning
                    .as_str()
                    .unwrap_or("")
                    .contains("operation.deprecated")),
            "{}: {report}",
            mode.label()
        );
        assert!(
            report["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .any(|warning| {
                    let warning = warning.as_str().unwrap_or("");
                    warning.contains("fingerprint sidecar") && warning.contains("trusted as-is")
                }),
            "{}: sidecar warning missing: {report}",
            mode.label()
        );

        // Wrong version pair stays scoped and does not suppress skew.
        let output = run_scenario(mode, &scenario, &["--accept-fingerprint-skew", "1:3"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_SKEW, "fingerprint_skew");

        let output = run_scenario(mode, &scenario, &["--accept-fingerprint-skew", "1:2"], true);
        assert!(
            output.status.success(),
            "{}: exit {:?}, report: {}",
            mode.label(),
            output.status.code(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["fingerprint_skew"], true);
        assert_eq!(report["port_gate"]["accepted_skew"], "1:2");
        assert!(
            report["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .any(
                    |warning| warning.as_str().unwrap_or("").contains("best-effort")
                        && warning
                            .as_str()
                            .unwrap_or("")
                            .contains("operation.deprecated")
                ),
            "{}: {report}",
            mode.label()
        );

        let human = run_scenario(mode, &scenario, &[], false);
        assert_eq!(human.status.code(), Some(PORT_EXIT_SKEW));
        let markdown = String::from_utf8_lossy(&human.stdout);
        assert!(markdown.contains("FINGERPRINT-SKEW"), "{markdown}");
        assert!(markdown.contains("operation.deprecated"), "{markdown}");
    }
}

#[test]
fn port_accepted_skew_is_best_effort_and_still_fails_drift() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.spec_b["components"]["schemas"]["User"]["properties"]["id"]["type"] =
            json!("integer");
        scenario.fingerprint_b_version = Some(2);
        let output = run_scenario(mode, &scenario, &["--accept-fingerprint-skew", "1:2"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert_eq!(report["port_gate"]["fingerprint_skew"], true);
        assert_eq!(report["port_gate"]["accepted_skew"], "1:2");
        assert!(!find_grade(&report, "PORT-DRIFT").is_empty());
    }
}

#[test]
fn port_failure_priority_is_skew_then_evidence_then_drift() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.spec_b["components"]["schemas"]["User"]["properties"]["id"]["type"] =
            json!("integer");
        scenario.evidence_b = None;
        scenario.fingerprint_b_version = Some(2);

        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_SKEW, "fingerprint_skew");

        let output = run_scenario(mode, &scenario, &["--accept-fingerprint-skew", "1:2"], true);
        let report = parse_report(&output);
        assert_gate_failure(
            &output,
            &report,
            PORT_EXIT_EVIDENCE_MISSING,
            "missing_evidence",
        );

        let output = run_scenario(
            mode,
            &scenario,
            &["--accept-fingerprint-skew", "1:2", "--skip-evidence"],
            true,
        );
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
    }
}

#[test]
fn port_flags_require_port_profile_and_standard_output_is_unchanged() {
    let dir = tempdir().expect("tempdir");
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    write_side(&a, &base_spec(), Some(&evidence(5, 6)), None);
    write_side(&b, &base_spec(), Some(&evidence(5, 6)), None);
    let spec_a = a.join("openapi.yaml");
    let spec_b = b.join("openapi.yaml");

    let default_json = Command::new(BIN)
        .args([
            "changes",
            "--spec-a",
            spec_a.to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ])
        .output()
        .expect("default");
    let explicit_json = Command::new(BIN)
        .args([
            "changes",
            "--profile",
            "standard",
            "--spec-a",
            spec_a.to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ])
        .output()
        .expect("explicit standard");
    assert!(default_json.status.success());
    assert!(explicit_json.status.success());
    assert_eq!(default_json.stdout, explicit_json.stdout);
    let report = parse_report(&default_json);
    assert!(report.get("profile").is_none(), "{report}");
    assert!(report.get("port_gate").is_none(), "{report}");
    assert_eq!(report["mode"], "plain");

    let default_human = Command::new(BIN)
        .args([
            "changes",
            "--spec-a",
            spec_a.to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
            "--vimanam",
            NO_VIMANAM,
        ])
        .output()
        .expect("default human");
    let explicit_human = Command::new(BIN)
        .args([
            "changes",
            "--profile",
            "standard",
            "--spec-a",
            spec_a.to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
            "--vimanam",
            NO_VIMANAM,
        ])
        .output()
        .expect("explicit standard human");
    assert!(default_human.status.success());
    assert_eq!(default_human.stdout, explicit_human.stdout);

    let bad = Command::new(BIN)
        .args([
            "changes",
            "--allow-added",
            "--spec-a",
            spec_a.to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
        ])
        .output()
        .expect("bad flags");
    assert_eq!(bad.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("--profile port"),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );
}
