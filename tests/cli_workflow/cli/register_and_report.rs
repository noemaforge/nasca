//! Parser and end-to-end tests for the T4.4 `clap` CLI surface.
//!
//! Uses only std process invocation via `CARGO_BIN_EXE_nasca` plus the
//! existing `tempfile` dev-dependency; no extra test crates.

use std::path::PathBuf;

use clap::Parser;
use clap::error::ErrorKind;
use nasca::cli::{Cli, Command as CliCommand};

use super::helpers::*;

const REGISTER_SOURCE: &str = r#"pub struct Note {
    pub id: String,
}

pub fn register() {
    let router = make();
    router.route("/api/notes", get(list_notes));
    router.route("/api/tags", get(list_tags));
}
"#;

fn unsupported_route_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("src/routes.rs", REGISTER_SOURCE)])
}

fn register_route_args<'a>(
    repo: &'a str,
    path: &'a str,
    line: &'a str,
    snippet: &'a str,
) -> Vec<&'a str> {
    vec![
        "register-route",
        "--repo",
        repo,
        "--method",
        "GET",
        "--path",
        path,
        "--file",
        "src/routes.rs",
        "--start-line",
        line,
        "--end-line",
        line,
        "--snippet",
        snippet,
    ]
}

#[test]
fn parser_register_route_and_report_flags() {
    let cli = Cli::try_parse_from([
        "nasca",
        "register-route",
        "--method",
        "post",
        "--path",
        "/api/notes",
        "--file",
        "src/routes.rs",
        "--start-line",
        "7",
        "--end-line",
        "7",
        "--snippet",
        "router.route(\"/api/notes\", get(list_notes));",
        "--json",
    ])
    .expect("parse register-route");
    assert!(cli.json);
    match cli.command {
        CliCommand::RegisterRoute(args) => {
            assert_eq!(args.method, "post");
            assert_eq!(args.path, "/api/notes");
            assert_eq!(args.file, "src/routes.rs");
            assert_eq!(args.start_line, 7);
            assert_eq!(args.end_line, 7);
            assert_eq!(args.transport, nasca::cli::commands::TransportArg::Http);
            assert!(args.handler_file.is_none());
            assert!(args.handler_start_line.is_none());
            assert!(args.handler_end_line.is_none());
            assert!(args.handler_snippet.is_none());
        }
        other => panic!("expected register-route, got {other:?}"),
    }

    let cli = Cli::try_parse_from([
        "nasca",
        "register-route",
        "--method",
        "GET",
        "--path",
        "/api/sse",
        "--file",
        "src/routes.rs",
        "--start-line",
        "7",
        "--end-line",
        "7",
        "--snippet",
        "router.route(\"/api/sse\", get(events));",
        "--handler-file",
        "src/routes.rs",
        "--handler-start-line",
        "9",
        "--handler-end-line",
        "9",
        "--handler-snippet",
        "async fn events() {",
        "--transport",
        "static-fallback",
    ])
    .expect("parse register-route with handler citation");
    match cli.command {
        CliCommand::RegisterRoute(args) => {
            assert_eq!(
                args.transport,
                nasca::cli::commands::TransportArg::StaticFallback
            );
            assert_eq!(args.handler_file.as_deref(), Some("src/routes.rs"));
            assert_eq!(args.handler_start_line, Some(9));
            assert_eq!(args.handler_end_line, Some(9));
            assert_eq!(args.handler_snippet.as_deref(), Some("async fn events() {"));
        }
        other => panic!("expected register-route, got {other:?}"),
    }

    let err = Cli::try_parse_from([
        "nasca",
        "register-route",
        "--method",
        "GET",
        "--path",
        "/api/x",
        "--file",
        "src/routes.rs",
        "--start-line",
        "1",
        "--end-line",
        "1",
        "--snippet",
        "x",
        "--transport",
        "bogus",
    ])
    .expect_err("invalid transport is a usage error");
    assert_eq!(err.kind(), ErrorKind::InvalidValue);

    let err = Cli::try_parse_from([
        "nasca",
        "register-route",
        "--method",
        "GET",
        "--path",
        "/api/x",
    ])
    .expect_err("missing required citation flags");
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);

    let err = Cli::try_parse_from([
        "nasca",
        "register-route",
        "--method",
        "GET",
        "--path",
        "/api/x",
        "--file",
        "src/routes.rs",
        "--start-line",
        "1",
        "--end-line",
        "1",
        "--snippet",
        "x",
        "--handler-file",
        "src/routes.rs",
    ])
    .expect_err("partial handler citation is a usage error");
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);

    let cli = Cli::try_parse_from(["nasca", "report"]).expect("parse report");
    assert!(matches!(cli.command, CliCommand::Report(_)));
    let cli =
        Cli::try_parse_from(["nasca", "report", "--repo", "/tmp/repo", "--json"]).expect("report");
    assert!(cli.json);
    assert_eq!(cli.repo, Some(PathBuf::from("/tmp/repo")));
}

#[test]
fn register_route_json_human_and_rejection() {
    let (_dir, repo) = unsupported_route_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    let repo_arg = repo_str(&repo);
    let (notes_line, notes_snippet) = find_line(REGISTER_SOURCE, "\"/api/notes\"");
    let notes_line = notes_line.to_string();
    let (tags_line, tags_snippet) = find_line(REGISTER_SOURCE, "\"/api/tags\"");
    let tags_line = tags_line.to_string();

    let mut args = register_route_args(repo_arg, "/api/notes", &notes_line, &notes_snippet);
    args.push("--json");
    let output = run_args(args);
    let result = parse_stdout_json(&output);
    assert_eq!(result["task_id"], "route:GET /api/notes");
    assert_eq!(result["method"], "GET");
    assert_eq!(result["path"], "/api/notes");
    assert_eq!(result["transport"], "http");
    assert_eq!(result["discovery_source"], "agent_registered");
    assert_eq!(result["status"], "pending");
    assert_eq!(result["operation_citation"]["file"], "src/routes.rs");
    assert_eq!(
        result["operation_citation"]["start_line"],
        notes_line.parse::<u32>().expect("line")
    );

    let tags_args = register_route_args(repo_arg, "/api/tags", &tags_line, &tags_snippet);
    let human = run_args(tags_args);
    assert_exit_code(&human, 0);
    assert!(human.stderr.is_empty());
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        stdout.contains("registered route: GET /api/tags"),
        "{stdout}"
    );
    assert!(stdout.contains("task: route:GET /api/tags"), "{stdout}");
    assert!(
        stdout.contains("discovery source: agent_registered"),
        "{stdout}"
    );
    assert!(stdout.contains("status: pending"), "{stdout}");

    // Duplicate registration is a structured runtime error (exit 1).
    let mut duplicate_args =
        register_route_args(repo_arg, "/api/notes", &notes_line, &notes_snippet);
    duplicate_args.push("--json");
    let duplicate = run_args(duplicate_args);
    assert_exit_code(&duplicate, 1);
    assert!(duplicate.stdout.is_empty());
    let error = parse_stderr_json(&duplicate);
    assert_eq!(error["error"]["code"], "register_route_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("already registered")),
        "{error}"
    );

    // Invalid citation is also rejected with exit 1 and no extra task.
    let bad_citation = run_args([
        "register-route",
        "--repo",
        repo_arg,
        "--method",
        "GET",
        "--path",
        "/api/missing",
        "--file",
        "src/routes.rs",
        "--start-line",
        &notes_line,
        "--end-line",
        &notes_line,
        "--snippet",
        "not the cited line",
        "--json",
    ]);
    assert_exit_code(&bad_citation, 1);
    let error = parse_stderr_json(&bad_citation);
    assert_eq!(error["error"]["code"], "register_route_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("snippetMismatch")),
        "{error}"
    );

    let report = run_args(["report", "--repo", repo_arg, "--json"]);
    let report_json = parse_stdout_json(&report);
    assert_eq!(report_json["route_coverage"]["total"], 2);
    assert_eq!(report_json["route_coverage"]["pending"], 2);
    assert_eq!(report_json["route_coverage"]["done"], 0);
    assert_eq!(report_json["drop_rate"]["dropped"], 0);
    assert_eq!(report_json["evidence_mix"]["total"], 0);
    assert_eq!(report_json["completeness"]["totals"]["known"], 0);
    assert!(
        report_json["completeness"]["totals"]["unknown"]
            .as_u64()
            .is_some_and(|unknown| unknown >= 2),
        "{}",
        report_json["completeness"]
    );

    let report_human = run_args(["report", "--repo", repo_arg]);
    assert_exit_code(&report_human, 0);
    let stdout = String::from_utf8_lossy(&report_human.stdout);
    assert!(
        stdout.contains("route coverage: total=2 done=0 pending=2 claimed=0 excluded=0"),
        "{stdout}"
    );
    assert!(stdout.contains("drop rate:"), "{stdout}");
    assert!(stdout.contains("evidence mix:"), "{stdout}");
    assert!(stdout.contains("hygiene:"), "{stdout}");
    assert!(stdout.contains("completeness:"), "{stdout}");
    assert!(stdout.contains("by capability:"), "{stdout}");
    assert!(stdout.contains("probes:"), "{stdout}");
}

#[test]
fn report_json_and_human_on_empty_and_after_discover() {
    let (_dir, empty_repo) = unsupported_route_repo();
    let init = run_args(["init", repo_str(&empty_repo), "--json"]);
    parse_stdout_json(&init);

    let empty_json = run_args(["report", "--repo", repo_str(&empty_repo), "--json"]);
    let report = parse_stdout_json(&empty_json);
    assert_eq!(report["route_coverage"]["total"], 0);
    assert_eq!(report["route_coverage"]["excluded"], 0);
    assert_eq!(report["drop_rate"]["rate"]["numerator"], 0);
    assert_eq!(report["drop_rate"]["rate"]["denominator"], 0);
    assert_eq!(report["drop_rate"]["rate"]["basis_points"], 0);
    assert_eq!(report["evidence_mix"]["static"], 0);
    assert_eq!(report["hygiene"]["requeue_tasks"], 0);
    assert_eq!(report["probes"]["runs"], 0);
    assert_eq!(report["completeness"]["rows"], serde_json::json!([]));
    assert_eq!(report["completeness"]["totals"]["known"], 0);
    assert_eq!(report["completeness"]["totals"]["denominator"], 0);

    let empty_human = run_args(["report", "--repo", repo_str(&empty_repo)]);
    assert_exit_code(&empty_human, 0);
    let stdout = String::from_utf8_lossy(&empty_human.stdout);
    assert!(stdout.contains("route coverage:"), "{stdout}");
    assert!(stdout.contains("drop rate:"), "{stdout}");
    assert!(stdout.contains("completeness:"), "{stdout}");

    let (_axum_dir, axum_repo) = axum_repo();
    init_and_discover(&axum_repo);
    let after_json = run_args(["report", "--repo", repo_str(&axum_repo), "--json"]);
    let after = parse_stdout_json(&after_json);
    assert_eq!(after["route_coverage"]["total"], 2);
    assert_eq!(after["route_coverage"]["pending"], 1);
    assert_eq!(after["route_coverage"]["excluded"], 1);
    assert_eq!(
        after["route_coverage"]["excluded_reasons"]["route_service"],
        1
    );
    assert_eq!(after["hygiene"]["requeue_tasks"], 0);
    assert!(
        after["completeness"]["totals"]["unknown"]
            .as_u64()
            .is_some_and(|unknown| unknown >= 1),
        "{}",
        after["completeness"]
    );

    let after_human = run_args(["report", "--repo", repo_str(&axum_repo)]);
    assert_exit_code(&after_human, 0);
    let stdout = String::from_utf8_lossy(&after_human.stdout);
    assert!(
        stdout.contains("route coverage: total=2 done=0 pending=1 claimed=0 excluded=1"),
        "{stdout}"
    );
    assert!(
        stdout.contains("excluded reasons: route_service=1"),
        "{stdout}"
    );
}

#[test]
fn help_lists_register_route_and_report() {
    let help = run_args(["--help"]);
    assert_exit_code(&help, 0);
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("register-route"), "{stdout}");
    assert!(stdout.contains("report"), "{stdout}");

    let rr_help = run_args(["register-route", "--help"]);
    assert_exit_code(&rr_help, 0);
    let stdout = String::from_utf8_lossy(&rr_help.stdout);
    for flag in [
        "--method",
        "--path",
        "--file",
        "--start-line",
        "--end-line",
        "--snippet",
        "--handler-file",
        "--handler-start-line",
        "--handler-end-line",
        "--handler-snippet",
        "--transport",
    ] {
        assert!(stdout.contains(flag), "missing {flag} in help: {stdout}");
    }

    let report_help = run_args(["report", "--help"]);
    assert_exit_code(&report_help, 0);
    let stdout = String::from_utf8_lossy(&report_help.stdout);
    assert!(stdout.contains("--json"), "{stdout}");
    assert!(stdout.contains("--repo"), "{stdout}");
}
