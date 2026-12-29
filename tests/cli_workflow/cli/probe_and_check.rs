//! Parser and end-to-end tests for the T4.4 `clap` CLI surface.
//!
//! Uses only std process invocation via `CARGO_BIN_EXE_nasca` plus the
//! existing `tempfile` dev-dependency; no extra test crates.

use std::fs;
use std::path::{Path, PathBuf};

use clap::Parser;
use clap::error::ErrorKind;
use nasca::cli::{Cli, Command as CliCommand};
use tempfile::tempdir;

use super::helpers::*;

// ---------------------------------------------------------------------------
// T5.4: `nasca probe` integration against a deterministic local server.
// ---------------------------------------------------------------------------

struct LocalProbeServer {
    base_url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    hits: std::sync::Arc<std::sync::Mutex<usize>>,
}

impl LocalProbeServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(usize) -> (u16, String) + Send + Sync + 'static,
    {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        use std::thread;
        use std::time::Duration;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind local server");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(Mutex::new(0usize));
        let stop_thread = Arc::clone(&stop);
        let hits_thread = Arc::clone(&hits);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 1024];
                        loop {
                            match stream.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(read) => {
                                    buffer.extend_from_slice(&chunk[..read]);
                                    if buffer.windows(4).any(|w| w == b"\r\n\r\n")
                                        || buffer.len() > 16 * 1024
                                    {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        let mut guard = hits_thread.lock().unwrap();
                        let index = *guard;
                        *guard += 1;
                        drop(guard);
                        let (status, body) = handler(index);
                        let reason = if status == 200 { "OK" } else { "Status" };
                        let response = format!(
                            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
            hits,
        }
    }

    fn hits(&self) -> usize {
        *self.hits.lock().unwrap()
    }
}

impl Drop for LocalProbeServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn seed_probe_route(repo: &Path) {
    use std::collections::BTreeMap;

    use nasca::app::{FragmentEvidence, KeptElementRecord, verified_fragment_from_draft};
    use nasca::core::discovery::{Method as CoreMethod, Transport};
    use nasca::core::evidence::{ElementKind, Evidence};
    use nasca::core::fragment::{
        Citation, DraftFragment, PropertyDraft, ResponseDraft, RouteFragment, SchemaType,
    };
    use nasca::io::pointer::{append_token, route_pointer};
    use nasca::io::store::{VerifiedFragment, format_timestamp};

    let cite = Citation {
        file: "src/server.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "pub struct Route {".to_owned(),
    };
    let property = PropertyDraft {
        constraints: nasca::core::fragment::Constraints::default(),
        pattern: None,
        nullable: false,
        schema_type: SchemaType::String,
        format: None,
        schema_ref: None,
        required: true,
        citation: cite.clone(),
        description: None,
        properties: BTreeMap::new(),
        items: None,
    };
    let route = RouteFragment {
        task_id: "route:GET /api/runs".to_owned(),
        method: CoreMethod::Get,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: cite.clone(),
        handler_citation: cite.clone(),
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::from([("id".to_owned(), property)]),
                headers: BTreeMap::new(),
                citation: cite.clone(),
                description: None,
                sse: None,
            },
        )]),
    };
    let draft = DraftFragment::Route(Box::new(route));
    let base = route_pointer("GET", "/api/runs");
    let response = append_token(&append_token(&base, "responses"), "200");
    let records = vec![
        KeptElementRecord {
            pointer: base,
            element_kind: ElementKind::Operation.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(cite.clone()),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        },
        KeptElementRecord {
            pointer: response.clone(),
            element_kind: ElementKind::StatusCode.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(cite.clone()),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        },
        KeptElementRecord {
            pointer: append_token(&append_token(&response, "properties"), "id"),
            element_kind: ElementKind::ResponseField.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(cite),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        },
    ];
    let evidence = FragmentEvidence {
        task_id: "route:GET /api/runs".to_owned(),
        kind: "route".to_owned(),
        target_key: "GET /api/runs".to_owned(),
        kept: records.clone(),
    };
    let row: VerifiedFragment = verified_fragment_from_draft(
        &draft,
        serde_json::to_string(&evidence).expect("evidence"),
        records.len(),
        format_timestamp(1_000),
    )
    .expect("row");
    let mut app = nasca::app::App::init(repo).expect("init probe fixture");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&row)
        .expect("seed verified fragment");
}

#[test]
fn parser_probe_flags_and_timeout_validation() {
    let cli = Cli::try_parse_from([
        "nasca",
        "probe",
        "--config",
        "custom.toml",
        "--allow-remote",
        "--confirm-remote",
        "--check-unauthenticated",
        "--timeout-secs",
        "3",
        "--json",
    ])
    .expect("parse probe");
    assert!(cli.json);
    match cli.command {
        CliCommand::Probe(args) => {
            assert_eq!(args.config, PathBuf::from("custom.toml"));
            assert!(args.allow_remote);
            assert!(args.confirm_remote);
            assert!(args.check_unauthenticated);
            assert_eq!(args.timeout_secs, Some(3));
        }
        other => panic!("expected probe, got {other:?}"),
    }
    let defaults = Cli::try_parse_from(["nasca", "probe"]).expect("probe defaults");
    match defaults.command {
        CliCommand::Probe(args) => {
            assert_eq!(args.config, PathBuf::from("nasca.probe.toml"));
            assert!(!args.allow_remote);
            assert!(!args.confirm_remote);
            assert!(!args.check_unauthenticated);
            assert!(args.timeout_secs.is_none());
        }
        other => panic!("expected probe, got {other:?}"),
    }
    let err = Cli::try_parse_from(["nasca", "probe", "--timeout-secs", "0"])
        .expect_err("zero timeout is a usage error");
    assert!(
        matches!(
            err.kind(),
            ErrorKind::ValueValidation | ErrorKind::InvalidValue
        ),
        "unexpected kind: {:?}",
        err.kind()
    );
    let process = run_args(["probe", "--timeout-secs", "0"]);
    assert_exit_code(&process, 2);
    assert!(process.stdout.is_empty());
}

#[test]
fn probe_cli_preflight_error_exits_one_with_probe_run_error() {
    let (_dir, repo) = write_repo(&[]);
    let _ = nasca::app::App::init(&repo).expect("init workspace");
    fs::write(
        repo.join("auth.probe.toml"),
        "base_url = \"http://127.0.0.1:9\"\n[auth]\nheader = \"Authorization\"\nvalue = \"Bearer ${NASCA_TEST_CLI_MISSING_TOKEN}\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
    )
    .expect("write auth plan");
    let output = nasca_command()
        .env_remove("NASCA_TEST_CLI_MISSING_TOKEN")
        .args([
            "probe",
            "--repo",
            repo_str(&repo),
            "--config",
            "auth.probe.toml",
            "--json",
        ])
        .output()
        .expect("spawn nasca");
    assert_exit_code(&output, 1);
    assert!(output.stdout.is_empty());
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "probe_run_error");
    let message = error["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("NASCA_TEST_CLI_MISSING_TOKEN"),
        "{message}"
    );
    assert!(!message.contains("Bearer "), "{message}");

    let report = run_args(["report", "--repo", repo_str(&repo), "--json"]);
    let report_json = parse_stdout_json(&report);
    assert_eq!(report_json["probes"]["runs"], 1);
    assert_eq!(report_json["probes"]["finished"], 1);
}

#[test]
fn probe_json_success_mismatch_exit_zero_human_output_and_remote_refusal() {
    let (_dir, repo) = write_repo(&[]);
    seed_probe_route(&repo);
    let server = LocalProbeServer::start(|index| match index {
        0 => (200, r#"{"id":"run-ok"}"#.to_owned()),
        _ => (200, r#"{"id":"run-ok","extra":true}"#.to_owned()),
    });
    let plan = format!(
        "base_url = \"{}\"\n[[steps]]\nname = \"get-run\"\nmethod = \"GET\"\npath = \"/api/runs\"\n",
        server.base_url
    );
    fs::write(repo.join("nasca.probe.toml"), plan).expect("write plan");
    fs::write(
        repo.join("remote.probe.toml"),
        "base_url = \"http://example.com:8080\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
    )
    .expect("write remote plan");

    // Success: default --config nasca.probe.toml, --json structured result.
    let success = run_args(["probe", "--repo", repo_str(&repo), "--json"]);
    let success_json = parse_stdout_json(&success);
    assert_eq!(success_json["probe_run_id"], 1);
    assert_eq!(success_json["base_url"], server.base_url.as_str());
    assert_eq!(success_json["steps"].as_array().expect("steps").len(), 1);
    assert_eq!(success_json["steps"][0]["name"], "get-run");
    assert_eq!(success_json["steps"][0]["status"], 200);
    assert_eq!(success_json["confirmed"], 2);
    assert_eq!(success_json["mismatched"], 0);
    assert_eq!(success_json["updates_applied"], 2);
    assert_eq!(success_json["updates_skipped"], 0);
    assert_eq!(success_json["requeues_enqueued"], 0);

    // Mismatch run still exits 0 (structured data, not runtime error).
    let mismatch = run_args(["probe", "--repo", repo_str(&repo), "--json"]);
    let mismatch_json = parse_stdout_json(&mismatch);
    assert_eq!(mismatch_json["probe_run_id"], 2);
    assert_eq!(mismatch_json["mismatched"], 1);
    assert_eq!(mismatch_json["requeues_enqueued"], 1);
    assert_eq!(mismatch_json["updates_applied"], 2);

    // Human output is concise and names run id, counts, updates, requeues.
    let human = run_args(["probe", "--repo", repo_str(&repo)]);
    assert_exit_code(&human, 0);
    assert!(human.stderr.is_empty());
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("probe run: 3"), "{stdout}");
    assert!(stdout.contains("steps: 1"), "{stdout}");
    assert!(stdout.contains("confirmed: 2"), "{stdout}");
    assert!(stdout.contains("mismatched: 1"), "{stdout}");
    assert!(stdout.contains("updates: applied=2 skipped=0"), "{stdout}");
    assert!(stdout.contains("requeues enqueued: 1"), "{stdout}");

    // Remote plan without both flags exits 1 with structured error JSON and
    // persists no probe run.
    let refused = run_args([
        "probe",
        "--repo",
        repo_str(&repo),
        "--config",
        "remote.probe.toml",
        "--json",
    ]);
    assert_exit_code(&refused, 1);
    assert!(refused.stdout.is_empty());
    let error = parse_stderr_json(&refused);
    assert_eq!(error["error"]["code"], "probe_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--allow-remote")),
        "{error}"
    );
    assert_eq!(server.hits(), 3);

    let report = run_args(["report", "--repo", repo_str(&repo), "--json"]);
    let report_json = parse_stdout_json(&report);
    assert_eq!(report_json["probes"]["runs"], 3);
    assert_eq!(report_json["probes"]["finished"], 3);
    assert_eq!(report_json["hygiene"]["requeue_tasks"], 1);
}

#[test]
fn parser_check_flags() {
    let cli = Cli::try_parse_from([
        "nasca",
        "check",
        "--spec",
        "custom.yaml",
        "--vimanam",
        "/opt/vimanam",
        "--json",
    ])
    .expect("parse check");
    assert!(cli.json);
    match cli.command {
        CliCommand::Check(args) => {
            assert_eq!(args.spec, Some(PathBuf::from("custom.yaml")));
            assert_eq!(args.vimanam, Some(PathBuf::from("/opt/vimanam")));
        }
        other => panic!("expected check, got {other:?}"),
    }
    let defaults = Cli::try_parse_from(["nasca", "check"]).expect("check defaults");
    match defaults.command {
        CliCommand::Check(args) => {
            assert!(args.spec.is_none());
            assert!(args.vimanam.is_none());
        }
        other => panic!("expected check, got {other:?}"),
    }
}

#[cfg(unix)]
pub(super) fn write_vimanam_stub(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write stub");
    let mut permissions = fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod stub");
    path
}

#[cfg(unix)]
const CHECK_STUB_SURFACE: &str = r##"{
  "schema_version": 2,
  "generator": { "name": "vimanam", "version": "2.7.0" },
  "file_sha256": "cli-stub-sha",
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

#[cfg(unix)]
#[test]
fn check_cli_json_and_human_with_stub() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let stub = write_vimanam_stub(
        repo,
        "vimanam-ok",
        &format!(
            r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{CHECK_STUB_SURFACE}
JSON
  exit 0
fi
exit 2"#
        ),
    );
    let stub_arg = stub.to_str().expect("stub path UTF-8");
    let json_output = run_args([
        "check",
        "--repo",
        repo_str(repo),
        "--vimanam",
        stub_arg,
        "--json",
    ]);
    let payload = parse_stdout_json(&json_output);
    assert_eq!(payload["status"]["state"], "ready");
    assert_eq!(payload["version"], "2.7.0");
    assert_eq!(payload["file_sha256"], "cli-stub-sha");
    // The stub surface is foreign to this workspace: its `/api/runs`
    // operation and `Ghost` schema have no stored route/schema task, so both
    // findings are skipped rather than requeued unanswerably.
    assert_eq!(payload["requeues_enqueued"], 0);
    assert_eq!(payload["findings"].as_array().expect("findings").len(), 0);
    assert!(repo.join("openapi.yaml").is_file());

    let human = run_args(["check", "--repo", repo_str(repo), "--vimanam", stub_arg]);
    assert_exit_code(&human, 0);
    assert!(
        human.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("vimanam: 2.7.0"), "{stdout}");
    assert!(stdout.contains("status: ready"), "{stdout}");
    assert!(stdout.contains("findings: 0"), "{stdout}");
    assert!(
        !stdout.contains("missing-operation-description"),
        "{stdout}"
    );
    assert!(!stdout.contains("unused-component-schema"), "{stdout}");
    assert!(stdout.contains("requeues enqueued: 0"), "{stdout}");

    let report = run_args(["report", "--repo", repo_str(repo), "--json"]);
    let report_json = parse_stdout_json(&report);
    assert_eq!(report_json["hygiene"]["requeue_tasks"], 0);
    assert_eq!(report_json["hygiene"]["pending"], 0);
    assert_eq!(report_json["hygiene"]["hygiene_findings"], 0);
}

#[cfg(unix)]
#[test]
fn check_cli_resolves_binary_from_env_with_explicit_flag_precedence() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let env_stub = write_vimanam_stub(
        repo,
        "vimanam-env",
        &format!(
            r#"if [ "$1" = "--version" ]; then
  echo "vimanam 9.9.9"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  echo "Usage: vimanam surface <FILE>"
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{CHECK_STUB_SURFACE}
JSON
  exit 0
fi
exit 2"#
        ),
    );
    let output = nasca_command()
        .env("NASCA_VIMANAM_BIN", &env_stub)
        .args(["check", "--repo", repo_str(repo), "--json"])
        .output()
        .expect("spawn nasca");
    let payload = parse_stdout_json(&output);
    assert_eq!(payload["status"]["state"], "ready");
    assert_eq!(payload["version"], "9.9.9");

    let explicit_stub = write_vimanam_stub(
        repo,
        "vimanam-explicit",
        &format!(
            r#"if [ "$1" = "--version" ]; then
  echo "vimanam 3.2.1"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  echo "Usage: vimanam surface <FILE>"
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{CHECK_STUB_SURFACE}
JSON
  exit 0
fi
exit 2"#
        ),
    );
    let explicit_arg = explicit_stub.to_str().expect("explicit stub UTF-8");
    let override_output = nasca_command()
        .env("NASCA_VIMANAM_BIN", repo.join("missing-env-vimanam"))
        .args([
            "check",
            "--repo",
            repo_str(repo),
            "--vimanam",
            explicit_arg,
            "--json",
        ])
        .output()
        .expect("spawn nasca");
    let override_payload = parse_stdout_json(&override_output);
    assert_eq!(override_payload["status"]["state"], "ready");
    assert_eq!(override_payload["version"], "3.2.1");
}

#[cfg(unix)]
#[test]
fn check_cli_degraded_warning_exits_zero_and_surface_failure_exits_one() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let missing = repo.join("no-such-vimanam");
    let missing_arg = missing.to_str().expect("missing path UTF-8");

    let degraded = run_args(["check", "--repo", repo_str(repo), "--vimanam", missing_arg]);
    assert_exit_code(&degraded, 0);
    let stdout = String::from_utf8_lossy(&degraded.stdout);
    assert!(stdout.contains("status: degraded"), "{stdout}");
    assert!(stdout.contains("warning:"), "{stdout}");
    assert!(stdout.contains("not found"), "{stdout}");
    assert!(stdout.contains("requeues enqueued: 0"), "{stdout}");

    let degraded_json = run_args([
        "check",
        "--repo",
        repo_str(repo),
        "--vimanam",
        missing_arg,
        "--json",
    ]);
    let payload = parse_stdout_json(&degraded_json);
    assert_eq!(payload["status"]["state"], "degraded");
    assert!(payload["version"].is_null());
    assert!(payload["findings"].as_array().expect("findings").is_empty());
    assert_eq!(payload["requeues_enqueued"], 0);
    assert!(payload["file_sha256"].is_null());

    let failing_stub = write_vimanam_stub(
        repo,
        "vimanam-fail",
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
if [ "$1" = "surface" ]; then
  echo "surface exploded" >&2
  exit 3
fi
exit 2"#,
    );
    let failing_arg = failing_stub.to_str().expect("failing stub UTF-8");
    let failure = run_args([
        "check",
        "--repo",
        repo_str(repo),
        "--vimanam",
        failing_arg,
        "--json",
    ]);
    assert_exit_code(&failure, 1);
    assert!(failure.stdout.is_empty());
    let error = parse_stderr_json(&failure);
    assert_eq!(error["error"]["code"], "check_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("surface exploded")),
        "{error}"
    );
    let human_failure = run_args(["check", "--repo", repo_str(repo), "--vimanam", failing_arg]);
    assert_exit_code(&human_failure, 1);
    let stderr = String::from_utf8_lossy(&human_failure.stderr);
    assert!(stderr.contains("nasca: check error:"), "{stderr}");
}

#[test]
fn help_avoids_blueprint_phase_jargon_and_lists_mcp_server_flags() {
    for args in [
        vec!["--help"],
        vec!["next", "--help"],
        vec!["discover", "--help"],
        vec!["mcp", "--help"],
    ] {
        let help = run_args(args.clone());
        assert_exit_code(&help, 0);
        let stdout = String::from_utf8_lossy(&help.stdout);
        assert!(
            !stdout.contains("Phase"),
            "{args:?} help leaks Phase: {stdout}"
        );
    }
    let discover = run_args(["--help"]);
    let stdout = String::from_utf8_lossy(&discover.stdout);
    assert!(stdout.contains("shared schema tasks"), "{stdout}");

    let mcp = run_args(["mcp", "--help"]);
    let stdout = String::from_utf8_lossy(&mcp.stdout);
    assert!(stdout.contains("--allow-remote-probes"), "{stdout}");
    assert!(stdout.contains("--vimanam-bin"), "{stdout}");
}
