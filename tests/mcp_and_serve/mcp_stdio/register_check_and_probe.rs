//! End-to-end stdio protocol test for `nasca mcp --repo PATH`.
//!
//! Spawns the real binary with `CARGO_BIN_EXE_nasca` and speaks rmcp's stdio
//! framing: newline-delimited JSON-RPC 2.0, one JSON object per line, no
//! `Content-Length` headers. Every read is time-bounded and the child is
//! killed on failure so the test cannot hang.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use tempfile::tempdir;

use super::helpers::*;

#[test]
fn stdio_server_registers_fallback_route_and_serves_tool_schemas() {
    let route_source = "pub struct Note {\n    pub id: String,\n}\n\npub fn register() {\n    let router = make();\n    router.route(\"/api/notes\", get(list_notes));\n}\n\nasync fn list_notes() -> Json<Vec<Note>> {\n    todo!()\n}\n";
    let (_dir, repo) = write_repo(&[("src/routes.rs", route_source)]);
    let mut server = McpChild::spawn(&repo);
    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    server.notify("notifications/initialized", json!({}));

    // Advertised schemas reflect runtime defaults and shapes.
    let listed = server.request(2, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().expect("tools");
    let next_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_next")
        .expect("nasca_next")["inputSchema"];
    assert_eq!(
        next_schema["properties"]["batch"]["default"],
        json!(1),
        "{next_schema}"
    );
    assert_eq!(
        next_schema["properties"]["batch"]["minimum"],
        json!(1),
        "{next_schema}"
    );
    assert_eq!(
        next_schema["properties"]["lease_secs"]["default"],
        json!(300),
        "{next_schema}"
    );
    assert_eq!(
        next_schema["properties"]["lease_secs"]["minimum"],
        json!(1),
        "{next_schema}"
    );
    assert_eq!(
        next_schema["properties"]["lease_secs"]["maximum"],
        json!(86400),
        "{next_schema}"
    );
    let renew_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_renew")
        .expect("nasca_renew")["inputSchema"];
    assert_eq!(
        renew_schema["properties"]["lease_secs"]["minimum"],
        json!(1),
        "{renew_schema}"
    );
    assert_eq!(
        renew_schema["properties"]["lease_secs"]["maximum"],
        json!(86400),
        "{renew_schema}"
    );
    let probe_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_probe")
        .expect("nasca_probe")["inputSchema"];
    assert_eq!(
        probe_schema["properties"]["config"]["default"],
        json!("nasca.probe.toml"),
        "{probe_schema}"
    );
    let submit_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_submit")
        .expect("nasca_submit")["inputSchema"];
    let one_of = submit_schema["properties"]["fragment"]["oneOf"]
        .as_array()
        .unwrap_or_else(|| panic!("fragment schema lacks oneOf: {submit_schema}"));
    assert!(one_of.iter().any(|entry| entry["type"] == "object"));
    assert!(one_of.iter().any(|entry| entry["type"] == "string"));
    let find_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_find_operation")
        .expect("nasca_find_operation")["inputSchema"];
    assert_eq!(find_schema["properties"]["limit"]["default"], json!(20));
    assert_eq!(find_schema["properties"]["limit"]["minimum"], json!(1));
    assert_eq!(find_schema["properties"]["limit"]["maximum"], json!(200));
    for field in [
        "query", "method", "path", "pattern", "handler", "summary", "tag", "service",
    ] {
        assert!(
            find_schema["properties"][field].is_object(),
            "missing {field}: {find_schema}"
        );
    }
    let impact_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_impact")
        .expect("nasca_impact")["inputSchema"];
    assert!(
        impact_schema["required"]
            .as_array()
            .is_some_and(|required| required.iter().any(|field| field == "target")),
        "{impact_schema}"
    );
    let changes_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_changes")
        .expect("nasca_changes")["inputSchema"];
    assert!(
        changes_schema.get("required").is_none()
            || changes_schema["required"]
                .as_array()
                .is_none_or(|required| required.is_empty()),
        "changes args are all optional: {changes_schema}"
    );
    assert_eq!(changes_schema["properties"]["limit"]["default"], json!(50));
    assert!(changes_schema["properties"]["offset"].is_object());
    let unknowns_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_unknowns")
        .expect("nasca_unknowns")["inputSchema"];
    assert_eq!(unknowns_schema["properties"]["limit"]["default"], json!(50));
    let evidence_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_evidence")
        .expect("nasca_evidence")["inputSchema"];
    assert!(
        evidence_schema["required"]
            .as_array()
            .is_some_and(|required| required.iter().any(|field| field == "target")),
        "{evidence_schema}"
    );
    assert_eq!(evidence_schema["properties"]["limit"]["default"], json!(20));
    assert!(evidence_schema["properties"]["offset"].is_object());
    let find_schema_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_find_schema")
        .expect("nasca_find_schema")["inputSchema"];
    assert_eq!(
        find_schema_schema["properties"]["limit"]["default"],
        json!(20)
    );
    assert_eq!(
        find_schema_schema["properties"]["limit"]["minimum"],
        json!(1)
    );
    assert_eq!(
        find_schema_schema["properties"]["limit"]["maximum"],
        json!(200)
    );
    for field in ["schema", "property", "type", "format", "grade", "observed"] {
        assert!(
            find_schema_schema["properties"][field].is_object(),
            "missing {field}: {find_schema_schema}"
        );
    }
    let usages_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_usages")
        .expect("nasca_usages")["inputSchema"];
    assert_eq!(usages_schema["properties"]["limit"]["default"], json!(20));
    for field in ["schema", "pointer", "target", "offset"] {
        assert!(
            usages_schema["properties"][field].is_object(),
            "missing {field}: {usages_schema}"
        );
    }
    let citations_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "nasca_citations")
        .expect("nasca_citations")["inputSchema"];
    assert!(
        citations_schema["required"]
            .as_array()
            .is_some_and(|required| required.iter().any(|field| field == "file")),
        "{citations_schema}"
    );
    assert_eq!(
        citations_schema["properties"]["limit"]["default"],
        json!(20)
    );
    for field in ["lines", "line_start", "line_end", "line", "offset"] {
        assert!(
            citations_schema["properties"][field].is_object(),
            "missing {field}: {citations_schema}"
        );
    }
    for field in ["line_start", "line_end", "line"] {
        assert_eq!(
            citations_schema["properties"][field]["minimum"],
            json!(1),
            "{field}: {citations_schema}"
        );
    }

    let init_result = server.call_tool(3, "nasca_init", json!({}));
    let init_payload = assert_success_tool_result(&init_result);
    assert_eq!(init_payload["adapters"], json!([]));

    let register = server.call_tool(
        4,
        "nasca_register_route",
        json!({
            "method": "GET",
            "path": "/api/notes",
            "file": "src/routes.rs",
            "start_line": 7,
            "end_line": 7,
            "snippet": "    router.route(\"/api/notes\", get(list_notes));"
        }),
    );
    let registered = assert_success_tool_result(&register);
    assert_eq!(registered["task_id"], "route:GET /api/notes");
    assert_eq!(registered["discovery_source"], "agent_registered");

    // Escaping the configured root through nasca_init is rejected.
    let escape = server.call_tool(5, "nasca_init", json!({ "repo": "../escape" }));
    assert_error_tool_result(&escape, "invalid_arguments");

    server.finish();
}

#[cfg(unix)]
fn write_check_stub(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write stub");
    let mut permissions = fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod stub");
    path
}

#[cfg(unix)]
#[test]
fn stdio_server_check_success_and_degraded_over_ndjson() {
    const SURFACE: &str = r##"{
      "schema_version": 2,
      "generator": { "name": "vimanam", "version": "2.7.0" },
      "file_sha256": "mcp-stub-sha",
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
          },
          {
            "id": "type_ghost",
            "kind": "type",
            "name": "Ghost",
            "parent": null,
            "services": [],
            "native": { "format": "openapi", "pointer": "/types/Ghost" },
            "attributes": { "type": "object" },
            "references": []
          }
        ]
      }
    }"##;
    let (_dir, repo) = write_repo(&[]);
    let stub_body = format!(
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{SURFACE}
JSON
  exit 0
fi
exit 2"#
    );
    let stub = write_check_stub(&repo, "vimanam-ok", &stub_body);
    // A second copy reachable only as the bare name `vimanam` through the
    // server's PATH.
    let bin_dir = tempdir().expect("bin dir");
    write_check_stub(bin_dir.path(), "vimanam", &stub_body);
    let mut search_path = vec![bin_dir.path().to_path_buf()];
    search_path.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let search_path = std::env::join_paths(search_path).expect("join PATH");
    // NASCA_VIMANAM_BIN names a missing binary: naming it verbatim is allowed
    // (it is server-configured) and degrades cleanly.
    let missing_env_binary = repo.join("missing-vimanam");
    let mut server = McpChild::spawn_with(
        &repo,
        &[OsStr::new("--vimanam-bin"), stub.as_os_str()],
        &[
            ("PATH", search_path.as_os_str()),
            ("NASCA_VIMANAM_BIN", missing_env_binary.as_os_str()),
        ],
    );
    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-check-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    server.notify("notifications/initialized", json!({}));

    let workspace = server.call_tool(2, "nasca_init", json!({}));
    assert_success_tool_result(&workspace);

    let check = server.call_tool(
        3,
        "nasca_check",
        json!({ "vimanam": stub.to_string_lossy() }),
    );
    let payload = assert_success_tool_result(&check);
    assert_eq!(payload["status"]["state"], "ready");
    assert_eq!(payload["version"], "2.7.0");
    assert_eq!(payload["file_sha256"], "mcp-stub-sha");
    // The stub surface is foreign to this workspace: its `/api/runs`
    // operation and `Ghost` schema have no stored route/schema task, so both
    // findings are skipped rather than requeued unanswerably.
    assert_eq!(payload["requeues_enqueued"], 0);
    assert_eq!(payload["findings"].as_array().expect("findings").len(), 0);
    assert!(repo.join("openapi.yaml").is_file());

    let report = server.call_tool(4, "nasca_report", json!({}));
    let report_payload = assert_success_tool_result(&report);
    assert_eq!(report_payload["hygiene"]["requeue_tasks"], 0);
    assert_eq!(report_payload["hygiene"]["pending"], 0);

    let missing = server.call_tool(
        5,
        "nasca_check",
        json!({ "vimanam": missing_env_binary.to_string_lossy() }),
    );
    let degraded = assert_success_tool_result(&missing);
    assert_eq!(degraded["status"]["state"], "degraded");
    assert_eq!(degraded["requeues_enqueued"], 0);

    // The --vimanam-bin default applies when the argument is omitted.
    let default_binary = server.call_tool(6, "nasca_check", json!({}));
    let payload = assert_success_tool_result(&default_binary);
    assert_eq!(payload["status"]["state"], "ready");

    // Exactly `vimanam` is accepted and resolved on the server's PATH.
    let bare = server.call_tool(7, "nasca_check", json!({ "vimanam": "vimanam" }));
    let payload = assert_success_tool_result(&bare);
    assert_eq!(payload["status"]["state"], "ready");
    assert_eq!(payload["version"], "2.7.0");

    // Anything else is refused, even a path to a working stub and even
    // programs that exist on PATH (interpreters and dispatchers such as
    // python3, sh and git would run repository-controlled code).
    let other_path = bin_dir.path().join("vimanam");
    for (id, value) in [
        (8, other_path.to_string_lossy().into_owned()),
        (9, "./vimanam-ok".to_owned()),
        (10, "vimanam-ok".to_owned()),
        (11, "not-a-real-vimanam-binary".to_owned()),
        (12, "python3".to_owned()),
        (13, "sh".to_owned()),
        (14, "git".to_owned()),
        (15, "env".to_owned()),
    ] {
        let refused = server.call_tool(id, "nasca_check", json!({ "vimanam": value }));
        assert_error_tool_result(&refused, "invalid_arguments");
    }

    // `spec` is confined to the configured repository root: absolute paths
    // and `..` traversal are refused; a relative path inside the root works.
    let outside = tempdir().expect("outside dir");
    fs::write(outside.path().join("openapi.yaml"), "openapi: 3.1.0\n").expect("write outside");
    let absolute_spec = outside.path().join("openapi.yaml");
    for (id, spec) in [
        (16, absolute_spec.to_string_lossy().into_owned()),
        (17, "/etc/openapi.yaml".to_owned()),
        (18, "../outside.yaml".to_owned()),
        (19, "sub/../../outside.yaml".to_owned()),
    ] {
        let refused = server.call_tool(id, "nasca_check", json!({ "spec": spec }));
        assert_error_tool_result(&refused, "invalid_arguments");
    }
    let relative = server.call_tool(20, "nasca_check", json!({ "spec": "openapi.yaml" }));
    let payload = assert_success_tool_result(&relative);
    assert_eq!(payload["status"]["state"], "ready");

    server.finish();
}

#[test]
fn stdio_server_gates_remote_probes_behind_server_flag() {
    let (_dir, repo) = write_repo(&[]);
    fs::write(
        repo.join("nasca.probe.toml"),
        "base_url = \"https://api.example.invalid\"\n\n[[steps]]\nname = \"runs\"\nmethod = \"GET\"\npath = \"/api/runs\"\n",
    )
    .expect("write remote plan");
    let initialize = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": { "name": "nasca-stdio-remote-gate-test", "version": "0.1.0" },
    });

    // Without --allow-remote-probes the tool arguments cannot unlock remote
    // hosts; the refusal happens before the plan is read or sent.
    let mut locked = McpChild::spawn(&repo);
    let init = locked.request(1, "initialize", initialize.clone());
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    locked.notify("notifications/initialized", json!({}));
    assert_success_tool_result(&locked.call_tool(2, "nasca_init", json!({})));
    let refused = locked.call_tool(
        3,
        "nasca_probe",
        json!({ "allow_remote": true, "confirm_remote": true }),
    );
    let error = assert_error_tool_result(&refused, "remote_not_permitted");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--allow-remote-probes")),
        "{error}"
    );
    locked.finish();

    // With the server flag the arguments pass the gate and reach ordinary
    // plan handling (here: a missing plan), without needing a remote host.
    let mut open = McpChild::spawn_with(&repo, &[OsStr::new("--allow-remote-probes")], &[]);
    let init = open.request(1, "initialize", initialize);
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    open.notify("notifications/initialized", json!({}));
    let passed = open.call_tool(
        2,
        "nasca_probe",
        json!({
            "config": "missing.probe.toml",
            "allow_remote": true,
            "confirm_remote": true,
        }),
    );
    assert_error_tool_result(&passed, "probe_error");
    open.finish();
}

#[cfg(unix)]
#[test]
fn stdio_server_default_vimanam_ignores_relative_and_empty_path_entries() {
    // A `vimanam` or `git` planted in the server's working directory (the
    // repository, which an agent can write) must not run through an empty or
    // `.` PATH entry: bare names resolve only through absolute PATH entries.
    let (_dir, repo) = write_repo(&[]);
    let marker = repo.join("planted-vimanam-ran");
    write_check_stub(
        &repo,
        "vimanam",
        &format!(": > '{}'\nexit 0", marker.display()),
    );
    // The same holds for the `git` that `nasca_init` runs.
    let git_marker = repo.join("planted-git-ran");
    write_check_stub(
        &repo,
        "git",
        &format!(": > '{}'\nexit 0", git_marker.display()),
    );
    let empty_bin = tempdir().expect("empty bin dir");
    let search_path = format!(":.:{}", empty_bin.path().display());
    let mut server = McpChild::spawn_in(
        &repo,
        Some(&repo),
        &[],
        &[("PATH", OsStr::new(&search_path))],
    );
    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-path-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    server.notify("notifications/initialized", json!({}));
    assert_success_tool_result(&server.call_tool(2, "nasca_init", json!({})));
    for (id, arguments) in [(3, json!({})), (4, json!({ "vimanam": "vimanam" }))] {
        let check = server.call_tool(id, "nasca_check", arguments);
        let payload = assert_success_tool_result(&check);
        assert_eq!(payload["status"]["state"], "degraded", "{payload}");
    }
    assert!(!marker.exists(), "planted vimanam in the repository ran");
    assert!(!git_marker.exists(), "planted git in the repository ran");
    server.finish();
}

#[test]
fn stdio_server_discover_schemas_reachable_all_and_invalid_over_tool_call() {
    let source = r#"use axum::{Router, routing::get};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Reachable {
    pub id: String,
}

#[derive(Debug, Serialize)]
pub struct Unused {
    pub id: String,
}

pub fn build() -> Router {
    Router::new().route("/api/reachable", get(get_reachable))
}

async fn get_reachable() -> axum::Json<Reachable> {
    todo!()
}
"#;
    let (_dir, repo) = write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", source)]);
    let mut server = McpChild::spawn(&repo);
    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-discover-schemas-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    server.notify("notifications/initialized", json!({}));
    assert_success_tool_result(&server.call_tool(2, "nasca_init", json!({})));

    let default = server.call_tool(3, "nasca_discover", json!({}));
    let payload = assert_success_tool_result(&default);
    assert_eq!(payload["schema_selection"], "reachable");
    assert_eq!(payload["schemas_discovered"], 2);
    assert_eq!(payload["schemas_reachable"], 1);
    assert_eq!(payload["schemas_parked"], 1);
    assert_eq!(payload["schemas_enqueued"], 1);
    let report = assert_success_tool_result(&server.call_tool(4, "nasca_report", json!({})));
    assert_eq!(report["schema_coverage"]["parked"], 1);
    assert_eq!(report["schema_coverage"]["reachable"], 1);

    let all = server.call_tool(5, "nasca_discover", json!({ "schemas": "all" }));
    let all_payload = assert_success_tool_result(&all);
    assert_eq!(all_payload["schema_selection"], "all");
    assert_eq!(all_payload["schemas_discovered"], 2);
    assert_eq!(all_payload["schemas_reachable"], 2);
    assert_eq!(all_payload["schemas_parked"], 0);
    assert_eq!(all_payload["schemas_enqueued"], 2);
    let report = assert_success_tool_result(&server.call_tool(6, "nasca_report", json!({})));
    assert_eq!(report["schema_coverage"]["parked"], 0);
    assert_eq!(report["schema_coverage"]["pending"], 2);

    let invalid = server.call_tool(7, "nasca_discover", json!({ "schemas": "everything" }));
    assert_error_tool_result(&invalid, "invalid_arguments");
    // Invalid arguments must not have mutated the workspace.
    let report = assert_success_tool_result(&server.call_tool(8, "nasca_report", json!({})));
    assert_eq!(report["schema_coverage"]["parked"], 0);
    server.finish();
}
