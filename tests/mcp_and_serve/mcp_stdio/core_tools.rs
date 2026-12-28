//! End-to-end stdio protocol test for `nasca mcp --repo PATH`.
//!
//! Spawns the real binary with `CARGO_BIN_EXE_nasca` and speaks rmcp's stdio
//! framing: newline-delimited JSON-RPC 2.0, one JSON object per line, no
//! `Content-Length` headers. Every read is time-bounded and the child is
//! killed on failure so the test cannot hang.

use std::ffi::OsStr;
use std::fs;

use serde_json::{Value, json};

use super::helpers::*;

#[test]
fn stdio_server_initializes_lists_tools_and_serves_app_payloads() {
    let (_dir, repo) = axum_repo();
    // The server-configured vimanam binary is missing, so nasca_check degrades.
    let missing_vimanam = repo.join("missing-vimanam");
    let mut server = McpChild::spawn_with(
        &repo,
        &[OsStr::new("--vimanam-bin"), missing_vimanam.as_os_str()],
        &[],
    );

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
    assert_eq!(init["result"]["serverInfo"]["name"], "nasca");
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["capabilities"]["prompts"].is_object());

    server.notify("notifications/initialized", json!({}));

    let listed = server.request(2, "tools/list", json!({}));
    assert!(listed.get("error").is_none(), "tools/list failed: {listed}");
    let mut names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name").to_owned())
        .collect();
    names.sort();
    let mut expected = vec![
        "nasca_assemble",
        "nasca_changes",
        "nasca_check",
        "nasca_citations",
        "nasca_discover",
        "nasca_evidence",
        "nasca_explain",
        "nasca_find_operation",
        "nasca_find_schema",
        "nasca_impact",
        "nasca_init",
        "nasca_next",
        "nasca_probe",
        "nasca_refresh",
        "nasca_register_route",
        "nasca_report",
        "nasca_renew",
        "nasca_submit",
        "nasca_unknowns",
        "nasca_usages",
    ];
    expected.sort_unstable();
    assert_eq!(names, expected);

    // Every tool exposes an object input schema.
    for tool in listed["result"]["tools"].as_array().expect("tools") {
        assert_eq!(
            tool["inputSchema"]["type"], "object",
            "tool schema not object: {tool}"
        );
    }

    // Before init, workspace tools return a structured tool error, not a crash.
    let before_init = server.call_tool(3, "nasca_report", json!({}));
    let before_error = assert_error_tool_result(&before_init, "workspace_not_initialized");
    assert!(
        before_error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("nasca_init"))
    );

    let init_result = server.call_tool(4, "nasca_init", json!({}));
    let init_payload = assert_success_tool_result(&init_result);
    assert_eq!(
        init_payload["repo_root"],
        json!(fs::canonicalize(&repo).expect("canonicalize"))
    );
    assert!(
        init_payload["adapters"]
            .as_array()
            .expect("adapters array")
            .iter()
            .any(|adapter| adapter == "rust-axum"),
        "unexpected adapters: {init_payload}"
    );
    assert!(repo.join(".nasca/state.db").is_file());

    let discover_result = server.call_tool(5, "nasca_discover", json!({}));
    let discover_payload = assert_success_tool_result(&discover_result);
    assert_eq!(discover_payload["schemas_enqueued"], 1);
    assert_eq!(discover_payload["routes_enqueued"], 1);

    // nasca_refresh is wired: without a git base (this fixture is not a git
    // repo, so the pin is empty) it reports the structured error, and a bad
    // ref is invalid_git_ref.
    let refresh_no_base = server.call_tool(50, "nasca_refresh", json!({}));
    assert_error_tool_result(&refresh_no_base, "refresh_base_missing");
    let refresh_bad_ref = server.call_tool(51, "nasca_refresh", json!({ "since": "no-such-ref" }));
    assert_error_tool_result(&refresh_bad_ref, "invalid_git_ref");

    let next_result = server.call_tool(6, "nasca_next", json!({}));
    let next_payload = assert_success_tool_result(&next_result);
    assert_eq!(next_payload["tasks"][0]["task_id"], "schema:RunSummary");
    assert!(
        next_payload["claim_id"]
            .as_str()
            .is_some_and(|claim_id| !claim_id.is_empty())
    );

    let report_result = server.call_tool(7, "nasca_report", json!({}));
    let report_payload = assert_success_tool_result(&report_result);
    assert_eq!(report_payload["route_coverage"]["pending"], 1);
    assert!(report_payload["evidence_mix"].is_object());

    // Malformed arguments become a structured tool error and the server stays up.
    let malformed = server.call_tool(8, "nasca_submit", json!({}));
    assert_error_tool_result(&malformed, "invalid_arguments");

    let wrong_type = server.call_tool(9, "nasca_next", json!({ "batch": "many" }));
    assert_error_tool_result(&wrong_type, "invalid_arguments");

    // nasca_check degrades cleanly for a missing vimanam binary and still
    // returns a successful structured result; nasca_probe is wired and reports
    // a structured probe_error when its plan is missing.
    let check = server.call_tool(10, "nasca_check", json!({}));
    let check_payload = assert_success_tool_result(&check);
    assert_eq!(check_payload["status"]["state"], "degraded");
    assert_eq!(check_payload["requeues_enqueued"], 0);
    assert!(
        check_payload["findings"]
            .as_array()
            .expect("findings")
            .is_empty()
    );
    let probe = server.call_tool(11, "nasca_probe", json!({}));
    let missing_plan = assert_error_tool_result(&probe, "probe_error");
    assert!(
        missing_plan["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("nasca.probe.toml")),
        "{missing_plan}"
    );

    // The server is still healthy after error calls.
    let report_again = server.call_tool(12, "nasca_report", json!({}));
    let report_again_payload = assert_success_tool_result(&report_again);
    assert_eq!(report_again_payload["route_coverage"]["pending"], 1);

    // Successful submit of the claimed schema over JSON-RPC dispatch.
    let schema_claim = next_payload["claim_id"]
        .as_str()
        .expect("schema claim id")
        .to_owned();
    let schema_fragment = json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": {
            "file": "src/server.rs",
            "start_line": 5,
            "end_line": 5,
            "snippet": "pub struct RunSummary {"
        },
        "properties": {}
    });
    let submit_schema = server.call_tool(
        13,
        "nasca_submit",
        json!({ "claim_id": schema_claim, "fragment": schema_fragment }),
    );
    let schema_result = assert_success_tool_result(&submit_schema);
    assert_eq!(schema_result["task_id"], "schema:RunSummary");
    assert_eq!(schema_result["kept"], 1);
    assert_eq!(schema_result["dropped"], 0);

    // Claim and submit the route task over JSON-RPC.
    let route_next = server.call_tool(14, "nasca_next", json!({}));
    let route_next_payload = assert_success_tool_result(&route_next);
    assert_eq!(
        route_next_payload["tasks"][0]["task_id"],
        "route:GET /api/runs"
    );
    let route_claim = route_next_payload["claim_id"]
        .as_str()
        .expect("route claim id")
        .to_owned();
    let route_fragment = json!({
        "kind": "route",
        "task_id": "route:GET /api/runs",
        "method": "GET",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": {
            "file": "src/server.rs",
            "start_line": 12,
            "end_line": 12,
            "snippet": "        .route(\"/api/runs\", get(get_runs))"
        },
        "handler_citation": {
            "file": "src/server.rs",
            "start_line": 15,
            "end_line": 15,
            "snippet": "async fn get_runs() -> Json<RunSummary> {"
        },
        "parameters": [],
        "responses": {
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "headers": {},
                "citation": {
                    "file": "src/server.rs",
                    "start_line": 17,
                    "end_line": 17,
                    "snippet": "    Json(summary)"
                }
            }
        }
    });
    let submit_route = server.call_tool(
        15,
        "nasca_submit",
        json!({ "claim_id": route_claim, "fragment": route_fragment }),
    );
    let route_result = assert_success_tool_result(&submit_route);
    assert_eq!(route_result["task_id"], "route:GET /api/runs");
    assert_eq!(route_result["dropped"], 0);

    // Strict assembly over the stdio JSON-RPC tool path fails with
    // stale_citations before writing outputs, then succeeds once restored.
    // Remove the empty on-demand outputs written by the earlier nasca_check
    // call so the strict failure is unambiguously non-writing.
    let _ = fs::remove_file(repo.join("openapi.yaml"));
    let _ = fs::remove_file(repo.join("evidence.json"));
    let original_source =
        fs::read_to_string(repo.join("src/server.rs")).expect("read original source");
    fs::write(
        repo.join("src/server.rs"),
        original_source.replace("pub struct RunSummary {", "pub struct Changed {"),
    )
    .expect("write stale source");
    let strict_stale = server.call_tool(100, "nasca_assemble", json!({ "strict": true }));
    let strict_error = assert_error_tool_result(&strict_stale, "stale_citations");
    assert!(
        strict_error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("stale citation")),
        "{strict_error}"
    );
    assert!(!repo.join("openapi.yaml").exists());
    assert!(!repo.join("evidence.json").exists());
    fs::write(repo.join("src/server.rs"), &original_source).expect("restore original source");
    let strict_clean = server.call_tool(101, "nasca_assemble", json!({ "strict": true }));
    let strict_payload = assert_success_tool_result(&strict_clean);
    assert_eq!(strict_payload["routes"], 1);
    assert_eq!(strict_payload["schemas"], 1);
    assert!(strict_payload["stale"].is_null() || strict_payload["stale"] == json!([]));

    // Assemble with the default sidecar and with inline evidence.
    let assemble = server.call_tool(16, "nasca_assemble", json!({}));
    let assembled = assert_success_tool_result(&assemble);
    assert_eq!(assembled["routes"], 1);
    assert_eq!(assembled["schemas"], 1);
    assert!(assembled["yaml"].as_str().expect("yaml").contains("3.1.0"));
    assert!(repo.join("openapi.yaml").is_file());
    assert!(repo.join("evidence.json").is_file());

    let inline = server.call_tool(17, "nasca_assemble", json!({ "inline_evidence": true }));
    let inline_payload = assert_success_tool_result(&inline);
    let inline_yaml = inline_payload["yaml"].as_str().expect("inline yaml");
    assert!(inline_yaml.contains("x-evidence"), "{inline_yaml}");

    // Unknown tool names are protocol invalidParams, not tool errors.
    let unknown = server.request(
        18,
        "tools/call",
        json!({ "name": "nasca_unknown", "arguments": {} }),
    );
    assert_eq!(unknown["error"]["code"], json!(-32602), "{unknown}");

    // Live probe success path over NDJSON using a plan file in the repo and a
    // deterministic local HTTP server.
    let probe_server = LocalMcpProbeServer::start("{}");
    std::fs::write(
        repo.join("nasca.probe.toml"),
        format!(
            "base_url = \"{}\"\n[[steps]]\nname = \"get-runs\"\nmethod = \"GET\"\npath = \"/api/runs\"\n",
            probe_server.base_url
        ),
    )
    .expect("write probe plan");
    let probe_success = server.call_tool(19, "nasca_probe", json!({}));
    let probe_payload = assert_success_tool_result(&probe_success);
    assert_eq!(probe_payload["probe_run_id"], 1);
    assert_eq!(probe_payload["base_url"], probe_server.base_url.as_str());
    assert_eq!(probe_payload["steps"].as_array().expect("steps").len(), 1);
    assert_eq!(probe_payload["steps"][0]["name"], "get-runs");
    assert_eq!(probe_payload["steps"][0]["status"], 200);
    assert_eq!(probe_payload["confirmed"], 1);
    assert_eq!(probe_payload["mismatched"], 0);
    assert_eq!(probe_payload["updates_applied"], 1);
    assert_eq!(probe_payload["updates_skipped"], 0);
    assert_eq!(probe_payload["requeues_enqueued"], 0);
    assert_eq!(probe_server.finish(), 1);

    // Remote refusal is a structured tool error and the server survives.
    std::fs::write(
        repo.join("remote.probe.toml"),
        "base_url = \"http://example.com:8080\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
    )
    .expect("write remote plan");
    let refused = server.call_tool(20, "nasca_probe", json!({ "config": "remote.probe.toml" }));
    let refusal = assert_error_tool_result(&refused, "probe_error");
    assert!(
        refusal["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--allow-remote")),
        "{refusal}"
    );

    let report_after_probe = server.call_tool(21, "nasca_report", json!({}));
    let report_after_probe_payload = assert_success_tool_result(&report_after_probe);
    assert_eq!(report_after_probe_payload["probes"]["runs"], 1);
    assert_eq!(report_after_probe_payload["probes"]["finished"], 1);

    server.finish();
}

#[test]
fn stdio_server_init_repin_over_jsonrpc() {
    if !git_available() {
        eprintln!("skipping MCP stdio repin test: git is not available");
        return;
    }
    let (_dir, repo) = axum_repo();
    git(&repo, &["init", "-q"]);
    let old_sha = git_commit(&repo, "initial");

    let mut server = McpChild::spawn(&repo);
    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-repin-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    server.notify("notifications/initialized", json!({}));

    let first = server.call_tool(2, "nasca_init", json!({}));
    let first_payload = assert_success_tool_result(&first);
    assert_eq!(first_payload["git_commit"], old_sha);
    assert_eq!(first_payload["previous_commit"], Value::Null);
    assert_eq!(first_payload["current_commit"], old_sha);
    assert_eq!(first_payload["drifted"], false);
    assert_eq!(first_payload["repinned"], false);

    fs::write(
        repo.join("src/server.rs"),
        AXUM_SOURCE.replace("seed: u64", "seed: i64"),
    )
    .expect("write changed source");
    let new_sha = git_commit(&repo, "second");

    let drifted = server.call_tool(3, "nasca_init", json!({}));
    let drifted_payload = assert_success_tool_result(&drifted);
    assert_eq!(drifted_payload["git_commit"], old_sha);
    assert_eq!(drifted_payload["previous_commit"], old_sha);
    assert_eq!(drifted_payload["current_commit"], new_sha);
    assert_eq!(drifted_payload["drifted"], true);
    assert_eq!(drifted_payload["repinned"], false);

    let repinned = server.call_tool(4, "nasca_init", json!({ "repin": true }));
    let repinned_payload = assert_success_tool_result(&repinned);
    assert_eq!(repinned_payload["git_commit"], new_sha);
    assert_eq!(repinned_payload["previous_commit"], old_sha);
    assert_eq!(repinned_payload["current_commit"], new_sha);
    assert_eq!(repinned_payload["drifted"], true);
    assert_eq!(repinned_payload["repinned"], true);

    let stable = server.call_tool(5, "nasca_init", json!({}));
    let stable_payload = assert_success_tool_result(&stable);
    assert_eq!(stable_payload["git_commit"], new_sha);
    assert_eq!(stable_payload["drifted"], false);
    assert_eq!(stable_payload["repinned"], false);

    server.finish();
}

#[test]
fn stdio_server_advertises_and_serves_spec_repo_prompt() {
    let (_dir, repo) = axum_repo();
    let mut server = McpChild::spawn(&repo);

    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-prompt-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    assert!(
        init["result"]["capabilities"]["prompts"].is_object(),
        "prompts capability missing: {init}"
    );

    server.notify("notifications/initialized", json!({}));

    let listed = server.request(2, "prompts/list", json!({}));
    assert!(
        listed.get("error").is_none(),
        "prompts/list failed: {listed}"
    );
    let prompts = listed["result"]["prompts"]
        .as_array()
        .expect("prompts array");
    let prompt = prompts
        .iter()
        .find(|prompt| prompt["name"] == "nasca_spec_repo")
        .unwrap_or_else(|| panic!("nasca_spec_repo missing from prompts/list: {listed}"));
    assert!(
        prompt["description"]
            .as_str()
            .is_some_and(|description| !description.is_empty()),
        "prompt description missing: {prompt}"
    );
    let argument_names: Vec<&str> = prompt["arguments"]
        .as_array()
        .expect("prompt arguments")
        .iter()
        .map(|argument| argument["name"].as_str().expect("argument name"))
        .collect();
    assert!(
        argument_names.contains(&"include") && argument_names.contains(&"max_tasks"),
        "unexpected prompt arguments: {argument_names:?}"
    );
    for argument in prompt["arguments"].as_array().expect("prompt arguments") {
        assert_eq!(argument["required"], json!(false), "{argument}");
    }

    let got = server.request(
        3,
        "prompts/get",
        json!({ "name": "nasca_spec_repo", "arguments": {} }),
    );
    assert!(got.get("error").is_none(), "prompts/get failed: {got}");
    let messages = got["result"]["messages"]
        .as_array()
        .expect("prompt messages");
    assert!(!messages.is_empty(), "prompt returned no messages: {got}");
    assert_eq!(messages[0]["role"], json!("user"), "{got}");
    let text = messages[0]["content"]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("prompt message lacks text content: {got}"));
    for token in [
        "nasca_init",
        "nasca_discover",
        "nasca_next",
        "DraftFragment",
        "nasca_submit",
        "nasca_renew",
        "nasca_assemble",
        "nasca_register_route",
        "nasca_report",
        "nasca_find_schema",
        "nasca_usages",
        "nasca_citations",
        "Citation rules",
        "file:line",
        "16 lines",
        "verbatim",
        "Comments (// and #) are stripped",
        "Non-200 statuses",
        "implicit-OK marker",
        "inferred",
        "parent element",
        "source_kind",
        "OpenAPI YAML",
        "output-mode skill",
        "vimanam diff",
        "vimanam history",
        "not nasca MCP tools",
    ] {
        assert!(
            text.contains(token),
            "prompt text missing {token:?}: {text}"
        );
    }

    let with_args = server.request(
        4,
        "prompts/get",
        json!({
            "name": "nasca_spec_repo",
            "arguments": {
                "include": "src/api/**, src/routes/**",
                "max_tasks": "3",
            },
        }),
    );
    assert!(
        with_args.get("error").is_none(),
        "prompts/get with arguments failed: {with_args}"
    );
    let with_args_text = with_args["result"]["messages"][0]["content"]["text"]
        .as_str()
        .expect("argument prompt text");
    assert!(
        with_args_text.contains("src/api/**"),
        "include glob not reflected: {with_args_text}"
    );
    assert!(
        with_args_text.contains("src/routes/**"),
        "include glob not reflected: {with_args_text}"
    );
    assert!(
        with_args_text.contains("max_tasks: 3"),
        "max_tasks not reflected: {with_args_text}"
    );

    // Unknown prompt names and invalid arguments are protocol invalidParams errors.
    let unknown = server.request(5, "prompts/get", json!({ "name": "nasca_does_not_exist" }));
    assert_eq!(unknown["error"]["code"], json!(-32602), "{unknown}");
    assert!(
        unknown["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("prompt not found: nasca_does_not_exist")),
        "{unknown}"
    );

    let invalid_max = server.request(
        6,
        "prompts/get",
        json!({
            "name": "nasca_spec_repo",
            "arguments": { "max_tasks": "0" },
        }),
    );
    assert_eq!(invalid_max["error"]["code"], json!(-32602), "{invalid_max}");

    let non_string = server.request(
        7,
        "prompts/get",
        json!({
            "name": "nasca_spec_repo",
            "arguments": { "include": ["src/**"] },
        }),
    );
    assert_eq!(non_string["error"]["code"], json!(-32602), "{non_string}");

    // Brace-comma globs survive prompt argument forwarding intact.
    let brace = server.request(
        8,
        "prompts/get",
        json!({
            "name": "nasca_spec_repo",
            "arguments": { "include": "homeassistant/components/{api,history}/**" },
        }),
    );
    assert!(
        brace.get("error").is_none(),
        "brace glob prompt failed: {brace}"
    );
    let brace_text = brace["result"]["messages"][0]["content"]["text"]
        .as_str()
        .expect("brace prompt text");
    assert!(
        brace_text.contains("homeassistant/components/{api,history}/**"),
        "{brace_text}"
    );

    for (id, arguments) in [
        (9, json!({ "max_tasks": "-1" })),
        (10, json!({ "max_tasks": "abc" })),
        (11, json!({ "max_tasks": "18446744073709551616" })),
        (12, json!({ "include": " , " })),
        (13, json!({ "scope": "src" })),
    ] {
        let rejected = server.request(
            id,
            "prompts/get",
            json!({ "name": "nasca_spec_repo", "arguments": arguments }),
        );
        assert_eq!(
            rejected["error"]["code"],
            json!(-32602),
            "arguments {arguments} should fail: {rejected}"
        );
    }

    server.finish();
}
