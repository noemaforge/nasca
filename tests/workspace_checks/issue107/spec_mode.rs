//! End-to-end tests for issue #107: `nasca changes` produces an
//! evidence-aware contract change report between two git revisions.

use std::fs;

use serde_json::json;

use super::helpers::*;

#[test]
fn issue107_spec_mode_classifies_changes_and_joins_evidence() {
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let (_dir, repo, from, to) = spec_repo();
    let report = changes(&repo, &from, &to);

    assert_eq!(report["engine"], "nasca");
    assert_eq!(report["from"]["commit"], from);
    assert_eq!(report["to"]["commit"], to);

    // Removed response field: evidence before points at the old line, and
    // there is no evidence after because the element is gone.
    let removed = find(
        &report,
        "schema_property_removed",
        "/components/schemas/User/properties/email",
    );
    assert_eq!(removed["severity"], "breaking");
    assert_eq!(citation_line(removed, "evidence_before"), Some(6));
    assert_eq!(removed["evidence_before"]["evidence"], "observed:12");
    assert!(removed.get("evidence_after").is_none(), "{removed}");

    // Changed property type keeps both sides' citations.
    let type_changed = find(
        &report,
        "schema_type_changed",
        "/components/schemas/User/properties/id",
    );
    assert_eq!(type_changed["severity"], "breaking");
    assert_eq!(citation_line(type_changed, "evidence_before"), Some(5));
    assert_eq!(citation_line(type_changed, "evidence_after"), Some(7));

    // New required parameter.
    let parameter = find(
        &report,
        "parameter_added",
        "/paths/GET ~1users~1{id}/parameters/1",
    );
    assert_eq!(parameter["severity"], "breaking");
    assert_eq!(citation_line(parameter, "evidence_after"), Some(13));

    // Response status changed: old status removed (breaking), new added.
    let response_removed = find(
        &report,
        "response_removed",
        "/paths/GET ~1users~1{id}/responses/200",
    );
    assert_eq!(response_removed["severity"], "breaking");
    assert_eq!(citation_line(response_removed, "evidence_before"), Some(18));
    let response_added = find(
        &report,
        "response_added",
        "/paths/GET ~1users~1{id}/responses/201",
    );
    assert_eq!(response_added["severity"], "non_breaking");
    assert_eq!(citation_line(response_added, "evidence_after"), Some(19));

    // Operation added/removed.
    find(&report, "operation_removed", "/paths/GET ~1health");
    find(&report, "operation_added", "/paths/DELETE ~1users~1{id}");

    // Operation move /users -> /people is one paired change with evidence on
    // both sides.
    let moved = find(&report, "operation_moved", "/paths/GET ~1people");
    assert_eq!(moved["severity"], "breaking");
    assert_eq!(citation_line(moved, "evidence_before"), Some(30));
    assert_eq!(citation_line(moved, "evidence_after"), Some(31));

    // Renamed schema pairs the removed/added component.
    let renamed = find(&report, "schema_renamed", "/components/schemas/Gadget");
    assert_eq!(renamed["severity"], "review");
    assert_eq!(renamed["before"], "Widget");
    assert_eq!(renamed["after"], "Gadget");
    assert_eq!(citation_line(renamed, "evidence_before"), Some(4));
    assert_eq!(citation_line(renamed, "evidence_after"), Some(4));

    // Summary: /users -> /people is a move, so one operation removed
    // (/health) and one added (DELETE /users/{id}).
    assert_eq!(report["summary"]["operations_added"], 1);
    assert_eq!(report["summary"]["operations_removed"], 1);
    assert!(
        report["summary"]["operations_changed"]
            .as_u64()
            .unwrap_or(0)
            >= 2,
        "{report}"
    );
    assert!(report["summary"]["breaking"].as_u64().unwrap_or(0) >= 4);
}

#[test]
fn issue107_report_is_deterministic() {
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let (_dir, repo, from, to) = spec_repo();
    let first = changes(&repo, &from, &to);
    let second = changes(&repo, &from, &to);
    assert_eq!(first, second);
}

#[test]
fn issue107_same_revision_has_no_changes() {
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let (_dir, repo, from, _to) = spec_repo();
    let report = changes(&repo, &from, &from);
    assert_eq!(report["changes"], json!([]));
    assert_eq!(report["summary"]["breaking"], 0);
    assert_eq!(report["summary"]["operations_added"], 0);

    let output = nasca(&[
        "changes",
        "--repo",
        repo_str(&repo),
        "--from",
        &from,
        "--to",
        &from,
        "--spec",
        "openapi.yaml",
        "--vimanam",
        NO_VIMANAM,
    ]);
    assert!(output.status.success());
    let markdown = String::from_utf8_lossy(&output.stdout);
    assert!(markdown.contains("No contract changes"), "{markdown}");
}

#[test]
fn issue107_invalid_ref_is_reported() {
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let (_dir, repo, from, _to) = spec_repo();
    let output = nasca(&[
        "changes",
        "--repo",
        repo_str(&repo),
        "--from",
        &from,
        "--to",
        "does-not-exist",
        "--spec",
        "openapi.yaml",
        "--json",
    ]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid_git_ref"), "{stderr}");

    for bad_arg in ["--from=", "--from=-from", "--from=has space"] {
        let output = nasca(&[
            "changes",
            "--repo",
            repo_str(&repo),
            bad_arg,
            "--spec",
            "openapi.yaml",
            "--json",
        ]);
        assert!(
            !output.status.success(),
            "{bad_arg:?} unexpectedly succeeded"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("invalid_git_ref"),
            "{bad_arg:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn issue107_dirty_worktree_is_warned_and_ignored() {
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let (_dir, repo, from, to) = spec_repo();
    let clean = changes(&repo, &from, &to);
    // An uncommitted edit must not leak into the comparison.
    let dirty_spec = NEW_SPEC.replace("operationId: listWidgets", "operationId: dirtyEdit");
    fs::write(repo.join("openapi.yaml"), dirty_spec).expect("dirty spec");
    let dirty = changes(&repo, &from, &to);
    let warnings = dirty["warnings"].as_array().expect("warnings");
    assert!(
        warnings.iter().any(|warning| warning
            .as_str()
            .unwrap_or("")
            .contains("uncommitted changes")),
        "{dirty}"
    );
    assert_eq!(dirty["changes"], clean["changes"]);
}

#[test]
fn issue107_json_shape_is_stable() {
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let (_dir, repo, from, to) = spec_repo();
    let report = changes(&repo, &from, &to);
    let object = report.as_object().expect("report object");
    for field in [
        "from",
        "to",
        "spec_path",
        "engine",
        "summary",
        "sides",
        "changes",
    ] {
        assert!(object.contains_key(field), "missing {field}: {report}");
    }
    for field in [
        "breaking",
        "non_breaking",
        "review",
        "operations_added",
        "operations_removed",
        "operations_changed",
    ] {
        assert!(
            report["summary"].get(field).is_some(),
            "missing summary.{field}: {report}"
        );
    }
    let change = &report["changes"][0];
    for field in ["kind", "severity", "pointer"] {
        assert!(
            change.get(field).is_some(),
            "missing change.{field}: {change}"
        );
    }
    assert_eq!(report["sides"]["from"]["source"], "git");
    assert_eq!(report["sides"]["to"]["source"], "git");
}

#[test]
fn issue107_markdown_output_is_a_pr_comment() {
    if !git_available() {
        eprintln!("skipping issue107 test: git is not available");
        return;
    }
    let (_dir, repo, from, to) = spec_repo();
    let output = nasca(&[
        "changes",
        "--repo",
        repo_str(&repo),
        "--from",
        &from,
        "--to",
        &to,
        "--spec",
        "openapi.yaml",
        "--vimanam",
        NO_VIMANAM,
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let markdown = String::from_utf8_lossy(&output.stdout);
    for needle in [
        "# Contract change report",
        "**Summary:**",
        "## Breaking",
        "BREAKING",
        "previous evidence:",
        "current evidence:",
        "affected operations:",
        "operation_moved",
    ] {
        assert!(markdown.contains(needle), "missing {needle:?}:\n{markdown}");
    }
}
