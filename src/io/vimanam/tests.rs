use super::*;
use serde_json::json;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use tempfile::tempdir;

fn surface_from(entities: Vec<Value>) -> ContractSurface {
    serde_json::from_value(json!({
        "schema_version": 2,
        "generator": { "name": "vimanam", "version": "2.7.0" },
        "file_sha256": "abc123",
        "contract": {
            "format": "openapi",
            "title": "Fixture",
            "version": "1.0.0",
            "entities": entities,
        }
    }))
    .expect("valid Contract v2 fixture")
}

fn entity(
    kind: &str,
    id: &str,
    name: &str,
    native: Value,
    attributes: Value,
    references: Vec<&str>,
) -> Value {
    json!({
        "id": id,
        "kind": kind,
        "name": name,
        "parent": null,
        "services": [],
        "native": native,
        "attributes": attributes,
        "references": references,
    })
}

fn operation(id: &str, method: &str, path: &str, summary: Value, description: Value) -> Value {
    entity(
        "operation",
        id,
        path,
        json!({ "format": "openapi", "method": method, "path": path, "status": null }),
        json!({ "summary": summary, "description": description }),
        vec![],
    )
}

fn result_entity(
    id: &str,
    parent: &str,
    status: &str,
    attributes: Value,
    references: Vec<&str>,
) -> Value {
    json!({
        "id": id,
        "kind": "result",
        "name": status,
        "parent": parent,
        "services": [],
        "native": { "format": "openapi", "method": "GET", "path": "/api/runs", "status": status },
        "attributes": attributes,
        "references": references,
    })
}

#[test]
fn missing_operation_description_requires_summary_or_description() {
    let surface = surface_from(vec![
        operation("op1", "GET", "/api/runs", json!(null), json!("   ")),
        operation("op2", "POST", "/api/runs", json!("Create run"), json!(null)),
        operation(
            "op3",
            "DELETE",
            "/api/runs/{id}",
            json!(null),
            json!("Delete run"),
        ),
    ]);
    let findings = derive_hygiene_findings(&surface);
    assert_eq!(findings.len(), 1, "{findings:?}");
    let finding = &findings[0];
    assert_eq!(finding.kind, FINDING_MISSING_OPERATION_DESCRIPTION);
    assert_eq!(finding.task_id, "route:GET /api/runs");
    assert_eq!(finding.target_key, "GET /api/runs");
    assert_eq!(finding.pointer, route_pointer("GET", "/api/runs"));
    assert_eq!(finding.element_kind, "operation");
    assert_eq!(
        finding.dedup_key,
        format!(
            "{FINDING_MISSING_OPERATION_DESCRIPTION}|route:GET /api/runs|{}",
            route_pointer("GET", "/api/runs")
        )
    );
}

#[test]
fn missing_response_schema_flags_only_non_204_2xx_results() {
    let surface = surface_from(vec![
        operation("op", "GET", "/api/runs", json!("List"), json!(null)),
        result_entity("r201", "op", "201", json!(null), vec![]),
        result_entity(
            "r200",
            "op",
            "200",
            json!({ "description": "only a description" }),
            vec![],
        ),
        result_entity("r204", "op", "204", json!(null), vec![]),
        result_entity("r400", "op", "400", json!(null), vec![]),
        result_entity(
            "r202",
            "op",
            "202",
            json!({ "type": "object", "properties": { "id": { "type": "string" } } }),
            vec![],
        ),
    ]);
    let findings = derive_hygiene_findings(&surface);
    let pointers: Vec<&str> = findings.iter().map(|f| f.pointer.as_str()).collect();
    let base = route_pointer("GET", "/api/runs");
    assert_eq!(
        pointers,
        vec![
            append_token(&append_token(&base, "responses"), "200"),
            append_token(&append_token(&base, "responses"), "201"),
        ]
    );
    for finding in &findings {
        assert_eq!(finding.kind, FINDING_MISSING_RESPONSE_SCHEMA);
        assert_eq!(finding.element_kind, "statusCode");
        assert_eq!(finding.task_id, "route:GET /api/runs");
    }
}

#[test]
fn unresolved_refs_cover_missing_schema_and_unknown_reference_ids() {
    let base = route_pointer("GET", "/api/runs");
    let surface = surface_from(vec![
        operation("op", "GET", "/api/runs", json!("List"), json!(null)),
        result_entity(
            "r404",
            "op",
            "404",
            json!({ "$ref": "#/components/schemas/Missing" }),
            vec![],
        ),
        result_entity(
            "r500",
            "op",
            "500",
            json!({ "type": "string" }),
            vec!["unknown_entity_id"],
        ),
        json!({
            "id": "arg_body",
            "kind": "argument",
            "name": "requestBody",
            "parent": "op",
            "services": [],
            "native": { "format": "openapi", "method": "GET", "path": "/api/runs", "parameter_in": "body" },
            "attributes": { "schema": { "$ref": "#/components/schemas/MissingBody" } },
            "references": []
        }),
        result_entity(
            "r200",
            "op",
            "200",
            json!({ "$ref": "#/components/schemas/RunSummary" }),
            vec!["type_run_summary"],
        ),
        entity(
            "type",
            "type_run_summary",
            "RunSummary",
            json!({ "format": "openapi", "pointer": "/types/RunSummary" }),
            json!({ "type": "object" }),
            vec![],
        ),
    ]);
    let findings = derive_hygiene_findings(&surface);
    let unresolved: Vec<&HygieneFinding> = findings
        .iter()
        .filter(|finding| finding.kind == FINDING_UNRESOLVED_REF)
        .collect();
    assert_eq!(unresolved.len(), 3, "{unresolved:?}");
    let request_body = unresolved
        .iter()
        .find(|finding| finding.pointer == append_token(&base, "requestBody"))
        .expect("requestBody unresolved ref");
    assert_eq!(request_body.element_kind, "requestField");
    assert!(
        request_body.detail.contains("MissingBody"),
        "{}",
        request_body.detail
    );
    let not_found = unresolved
        .iter()
        .find(|finding| finding.pointer.ends_with("/responses/404"))
        .expect("404 unresolved ref");
    assert_eq!(
        not_found.pointer,
        append_token(&append_token(&base, "responses"), "404")
    );
    assert_eq!(not_found.element_kind, "statusCode");
    assert!(not_found.detail.contains("Missing"), "{}", not_found.detail);
    let server_error = unresolved
        .iter()
        .find(|finding| finding.pointer.ends_with("/responses/500"))
        .expect("500 dangling reference id");
    assert_eq!(
        server_error.pointer,
        append_token(&append_token(&base, "responses"), "500")
    );
    assert!(
        server_error.detail.contains("unknown_entity_id"),
        "{}",
        server_error.detail
    );
    // The resolved $ref and matched references id produce no finding.
    assert!(
        findings
            .iter()
            .all(|finding| !finding.pointer.ends_with("/responses/200"))
    );
}

#[test]
fn unused_component_schema_detects_only_unreferenced_types() {
    let surface = surface_from(vec![
        operation("op", "GET", "/api/runs", json!("List"), json!(null)),
        result_entity(
            "r200",
            "op",
            "200",
            json!({ "$ref": "#/components/schemas/Used" }),
            vec!["type_used"],
        ),
        entity(
            "type",
            "type_used",
            "Used",
            json!({ "format": "openapi" }),
            json!({ "type": "object" }),
            vec![],
        ),
        entity(
            "type",
            "type_unused",
            "Unused",
            json!({ "format": "openapi" }),
            json!({ "type": "object" }),
            vec![],
        ),
        entity(
            "type",
            "type_self",
            "SelfOnly",
            json!({ "format": "openapi" }),
            json!({ "type": "object" }),
            vec!["type_self"],
        ),
    ]);
    let findings = derive_hygiene_findings(&surface);
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert_eq!(findings[0].kind, FINDING_UNUSED_COMPONENT_SCHEMA);
    assert_eq!(findings[0].task_id, "schema:SelfOnly");
    assert_eq!(findings[0].target_key, "SelfOnly");
    assert_eq!(findings[0].pointer, schema_pointer("SelfOnly"));
    assert_eq!(findings[0].element_kind, "requestField");
    assert_eq!(findings[1].task_id, "schema:Unused");
    assert_eq!(findings[1].pointer, schema_pointer("Unused"));
}

#[test]
fn clean_surface_yields_no_findings() {
    let surface = surface_from(vec![
        operation("op", "GET", "/api/runs", json!("List runs"), json!(null)),
        result_entity(
            "r200",
            "op",
            "200",
            json!({ "$ref": "#/components/schemas/RunSummary" }),
            vec!["type_run"],
        ),
        entity(
            "type",
            "type_run",
            "RunSummary",
            json!({ "format": "openapi" }),
            json!({ "type": "object", "properties": {} }),
            vec![],
        ),
    ]);
    assert!(derive_hygiene_findings(&surface).is_empty());
}

#[test]
fn findings_are_deduplicated_and_deterministically_sorted() {
    let surface = surface_from(vec![
        operation("op_b", "POST", "/api/runs", json!(null), json!(null)),
        operation("op_a", "GET", "/api/runs", json!(null), json!(null)),
        // Same unresolved pointer triggered by both a missing schema name
        // and an unknown reference id deduplicates to one finding.
        result_entity(
            "r404",
            "op_a",
            "404",
            json!({ "$ref": "#/components/schemas/Missing" }),
            vec!["unknown_entity_id"],
        ),
        result_entity(
            "r404_dup",
            "op_a",
            "404",
            json!({ "$ref": "#/components/schemas/Missing" }),
            vec!["unknown_entity_id"],
        ),
    ]);
    let findings = derive_hygiene_findings(&surface);
    let keys: Vec<&str> = findings.iter().map(|f| f.kind.as_str()).collect();
    assert_eq!(
        keys,
        vec![
            FINDING_MISSING_OPERATION_DESCRIPTION,
            FINDING_MISSING_OPERATION_DESCRIPTION,
            FINDING_UNRESOLVED_REF,
        ],
        "{findings:?}"
    );
    assert_eq!(findings[0].task_id, "route:GET /api/runs");
    assert_eq!(findings[1].task_id, "route:POST /api/runs");
    assert_eq!(findings[2].task_id, "route:GET /api/runs");
    let mut dedup_keys: Vec<&str> = findings.iter().map(|f| f.dedup_key.as_str()).collect();
    dedup_keys.sort_unstable();
    dedup_keys.dedup();
    assert_eq!(dedup_keys.len(), findings.len());
}

#[test]
fn version_parsing() {
    assert_eq!(
        parse_version("vimanam 2.7.0\n").map(|v| v.to_string()),
        Some("2.7.0".to_owned())
    );
    assert_eq!(
        parse_version("vimanam 1.7.0\n").map(|v| v.to_string()),
        Some("1.7.0".to_owned())
    );
    assert_eq!(
        parse_version("vimanam v2.10.3-rc1\n").map(|v| v.to_string()),
        Some("2.10.3".to_owned())
    );
    assert_eq!(
        parse_version("vimanam 3.0.0\n").map(|v| v.to_string()),
        Some("3.0.0".to_owned())
    );
    assert!(parse_version("vimanam unknown\n").is_none());
}

#[test]
fn binary_selection_prefers_non_blank_env_override() {
    assert_eq!(
        binary_from_env_value(Some(OsString::from("/opt/vimanam"))),
        PathBuf::from("/opt/vimanam")
    );
    assert_eq!(
        binary_from_env_value(Some(OsString::from("   "))),
        PathBuf::from(DEFAULT_VIMANAM_BIN)
    );
    assert_eq!(
        binary_from_env_value(Some(OsString::new())),
        PathBuf::from(DEFAULT_VIMANAM_BIN)
    );
    assert_eq!(
        binary_from_env_value(None),
        PathBuf::from(DEFAULT_VIMANAM_BIN)
    );
}

#[cfg(unix)]
#[test]
fn surface_help_functional_requires_surface_or_empty_output() {
    let output = |stdout: &str, stderr: &str| ProcessOutput {
        status: exit_status_success(),
        stdout: stdout.as_bytes().to_vec(),
        stdout_truncated: false,
        stderr: stderr.as_bytes().to_vec(),
    };
    assert!(subcommand_help_is_functional(&output("", ""), "surface"));
    assert!(subcommand_help_is_functional(
        &output("  \n", ""),
        "surface"
    ));
    assert!(subcommand_help_is_functional(
        &output("Usage: vimanam surface <FILE>", ""),
        "surface"
    ));
    assert!(subcommand_help_is_functional(
        &output("", "Run a Surface inspection"),
        "surface"
    ));
    assert!(!subcommand_help_is_functional(
        &output("usage: vimanam [OPTIONS] <FILE>\ncommands: diff help", ""),
        "surface"
    ));
    assert!(!subcommand_help_is_functional(
        &output("vimanam help", ""),
        "surface"
    ));
}

#[cfg(unix)]
fn exit_status_success() -> std::process::ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    std::process::ExitStatus::from_raw(0)
}

#[cfg(unix)]
fn write_stub(dir: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("vimanam-stub");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write stub");
    let mut permissions = fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod stub");
    path
}

#[cfg(unix)]
const VALID_SURFACE: &str = r#"{
      "schema_version": 2,
      "generator": { "name": "vimanam", "version": "2.7.0" },
      "file_sha256": "deadbeef",
      "contract": {
        "format": "openapi",
        "title": "Stub",
        "version": "1.0.0",
        "entities": [
          {
            "id": "op",
            "kind": "operation",
            "name": "/api/runs",
            "parent": null,
            "services": [],
            "native": { "format": "openapi", "method": "GET", "path": "/api/runs" },
            "attributes": { "summary": null, "description": null },
            "references": []
          }
        ]
      }
    }"#;

#[cfg(unix)]
fn write_success_stub(dir: &Path) -> PathBuf {
    let body = format!(
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  echo "Usage: vimanam surface <FILE>"
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{VALID_SURFACE}
JSON
  exit 0
fi
exit 2"#
    );
    write_stub(dir, &body)
}

#[cfg(unix)]
#[test]
fn detect_and_surface_parse_stub_contract_v2() {
    let dir = tempdir().expect("tempdir");
    let stub = write_success_stub(dir.path());
    let options = VimanamOptions::default().with_binary(&stub);
    let runner = VimanamRunner::new(options.clone());
    assert_eq!(
        runner.detect(),
        VimanamStatus::Ready {
            version: "2.7.0".to_owned()
        }
    );
    let spec = dir.path().join("openapi.yaml");
    fs::write(&spec, "openapi: 3.1.0\n").expect("write spec");
    let surface = runner.surface(&spec).expect("surface");
    assert_eq!(surface.schema_version, 2);
    assert_eq!(surface.generator.version, "2.7.0");
    assert_eq!(surface.file_sha256, "deadbeef");
    assert_eq!(surface.contract.entities.len(), 1);
}

#[cfg(unix)]
#[test]
fn detect_accepts_older_binary_when_surface_help_succeeds() {
    let dir = tempdir().expect("tempdir");
    let empty_help = write_stub(
        dir.path(),
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.6.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
exit 2"#,
    );
    let options = VimanamOptions::default().with_binary(empty_help);
    assert_eq!(
        detect(&options),
        VimanamStatus::Ready {
            version: "2.6.0".to_owned()
        }
    );

    let functional_help = write_stub(
        dir.path(),
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 1.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  echo "Usage: vimanam surface <FILE>"
  exit 0
fi
exit 2"#,
    );
    let options = VimanamOptions::default().with_binary(functional_help);
    assert_eq!(
        detect(&options),
        VimanamStatus::Ready {
            version: "1.7.0".to_owned()
        }
    );
}

#[cfg(unix)]
#[test]
fn detect_reports_missing_too_old_and_surface_unavailable() {
    let dir = tempdir().expect("tempdir");
    let missing = VimanamOptions::default().with_binary(dir.path().join("does-not-exist"));
    assert_eq!(detect(&missing), VimanamStatus::Missing);

    let old_stub = write_stub(
        dir.path(),
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 1.7.0"
  exit 0
fi
if [ "$1" = "surface" ]; then
  echo "usage: vimanam [OPTIONS] <FILE>"
  echo "commands: diff help"
  exit 0
fi
exit 2"#,
    );
    assert_eq!(
        detect(&VimanamOptions::default().with_binary(old_stub)),
        VimanamStatus::TooOld {
            version: "1.7.0".to_owned()
        }
    );

    let broken_new_stub = write_stub(
        dir.path(),
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  echo "surface disabled" >&2
  exit 1
fi
exit 2"#,
    );
    match detect(&VimanamOptions::default().with_binary(broken_new_stub)) {
        VimanamStatus::SurfaceUnavailable { version, reason } => {
            assert_eq!(version, "2.7.0");
            assert!(reason.contains("surface disabled"), "{reason}");
        }
        other => panic!("expected SurfaceUnavailable, got {other:?}"),
    }

    // Older binaries may treat `surface --help` as top-level help and
    // exit 0 while never mentioning a `surface` subcommand.
    let stale_stub = write_stub(
        dir.path(),
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 1.7.0"
  exit 0
fi
if [ "$1" = "surface" ]; then
  echo "usage: vimanam [OPTIONS] <FILE>"
  echo "commands: diff help"
  exit 0
fi
exit 2"#,
    );
    assert_eq!(
        detect(&VimanamOptions::default().with_binary(stale_stub)),
        VimanamStatus::TooOld {
            version: "1.7.0".to_owned()
        }
    );
}

#[cfg(unix)]
#[test]
fn surface_reports_exit_status_json_errors_and_timeouts() {
    let dir = tempdir().expect("tempdir");
    let spec = dir.path().join("openapi.yaml");
    fs::write(&spec, "openapi: 3.1.0\n").expect("write spec");

    let failing = write_stub(
        dir.path(),
        r#"if [ "$1" = "surface" ]; then
  echo "boom" >&2
  exit 3
fi
exit 2"#,
    );
    let err =
        surface(&VimanamOptions::default().with_binary(failing), &spec).expect_err("nonzero exit");
    match err {
        VimanamError::ExitStatus {
            code,
            stderr_excerpt,
            ..
        } => {
            assert_eq!(code, Some(3));
            assert!(stderr_excerpt.contains("boom"), "{stderr_excerpt}");
        }
        other => panic!("expected ExitStatus, got {other:?}"),
    }

    let invalid_json = write_stub(
        dir.path(),
        r#"if [ "$1" = "surface" ]; then
  printf 'not json'
  exit 0
fi
exit 2"#,
    );
    let err = surface(&VimanamOptions::default().with_binary(invalid_json), &spec)
        .expect_err("invalid JSON");
    assert!(matches!(err, VimanamError::Json { .. }), "{err:?}");

    let slow = write_stub(
        dir.path(),
        r#"if [ "$1" = "surface" ]; then
  exec sleep 2
fi
exit 2"#,
    );
    let options = VimanamOptions::default()
        .with_binary(slow)
        .with_timeout(Duration::from_millis(50));
    let err = surface(&options, &spec).expect_err("timeout");
    assert!(matches!(err, VimanamError::Timeout { .. }), "{err:?}");
}

#[cfg(unix)]
#[test]
fn surface_timeout_kills_background_descendants_and_returns_promptly() {
    let dir = tempdir().expect("tempdir");
    let spec = dir.path().join("openapi.yaml");
    fs::write(&spec, "openapi: 3.1.0\n").expect("write spec");

    // The shell spawns a descendant that inherits stdout/stderr and waits
    // for it. Killing only the direct child leaves the descendant holding
    // the pipes open forever; the process group kill must end both.
    let stubborn = write_stub(
        dir.path(),
        r#"if [ "$1" = "surface" ]; then
  echo start
  sleep 4 &
  wait
fi
exit 2"#,
    );
    let options = VimanamOptions::default()
        .with_binary(stubborn)
        .with_timeout(Duration::from_secs(1));
    let started = Instant::now();
    let err = surface(&options, &spec).expect_err("descendant timeout");
    let elapsed = started.elapsed();
    assert!(matches!(err, VimanamError::Timeout { .. }), "{err:?}");
    assert!(
        elapsed < Duration::from_millis(2500),
        "timeout took {elapsed:?}, expected near 1s"
    );
}

#[cfg(unix)]
#[test]
fn surface_normal_exit_with_pipe_holding_descendant_is_bounded() {
    let dir = tempdir().expect("tempdir");
    let spec = dir.path().join("openapi.yaml");
    fs::write(&spec, "openapi: 3.1.0\n").expect("write spec");

    // The direct child exits immediately, but its background descendant
    // keeps stdout/stderr open. The overall deadline must still bound the
    // reader teardown instead of hanging forever.
    let leaky = write_stub(
        dir.path(),
        r#"if [ "$1" = "surface" ]; then
  echo start
  sleep 4 &
  exit 0
fi
exit 2"#,
    );
    let options = VimanamOptions::default()
        .with_binary(leaky)
        .with_timeout(Duration::from_secs(1));
    let started = Instant::now();
    let err = surface(&options, &spec).expect_err("pipe-holding descendant");
    let elapsed = started.elapsed();
    assert!(matches!(err, VimanamError::Timeout { .. }), "{err:?}");
    assert!(
        elapsed < Duration::from_millis(2500),
        "normal-exit reader wait took {elapsed:?}, expected near 1s"
    );
}

#[cfg(unix)]
#[test]
fn surface_rejects_wrong_schema_version_and_format() {
    let dir = tempdir().expect("tempdir");
    let spec = dir.path().join("openapi.yaml");
    fs::write(&spec, "openapi: 3.1.0\n").expect("write spec");
    let wrong_version = write_stub(
        dir.path(),
        r#"if [ "$1" = "surface" ]; then
  printf '{"schema_version":1,"generator":{"name":"vimanam","version":"2.7.0"},"file_sha256":"x","contract":{"format":"openapi","title":"T","version":"1","entities":[]}}'
  exit 0
fi
exit 2"#,
    );
    let err = surface(&VimanamOptions::default().with_binary(wrong_version), &spec)
        .expect_err("wrong schema version");
    assert!(err.to_string().contains("schema_version 1"), "{err}");

    let wrong_format = write_stub(
        dir.path(),
        r#"if [ "$1" = "surface" ]; then
  printf '{"schema_version":2,"generator":{"name":"vimanam","version":"2.7.0"},"file_sha256":"x","contract":{"format":"graphql","title":"T","version":"1","entities":[]}}'
  exit 0
fi
exit 2"#,
    );
    let err = surface(&VimanamOptions::default().with_binary(wrong_format), &spec)
        .expect_err("wrong format");
    assert!(err.to_string().contains("graphql"), "{err}");
}

#[cfg(not(unix))]
#[test]
fn stub_script_runner_tests_are_unix_only() {
    // Non-Unix builds skip the shell-stub runner tests; the pure
    // derivation and version tests above remain active.
}
