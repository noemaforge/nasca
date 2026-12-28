//! Parser and end-to-end tests for the T4.4 `clap` CLI surface.
//!
//! Uses only std process invocation via `CARGO_BIN_EXE_nasca` plus the
//! existing `tempfile` dev-dependency; no extra test crates.

use std::fs;
use std::path::PathBuf;

use clap::Parser;
use clap::error::ErrorKind;
use nasca::cli::commands::KindArg;
use nasca::cli::{Cli, Command as CliCommand};
use serde_json::Value;

use super::helpers::*;

#[test]
fn parser_defaults_and_global_flags() {
    let cli = Cli::try_parse_from(["nasca", "init"]).expect("parse init");
    assert!(cli.repo.is_none());
    assert!(!cli.json);
    match cli.command {
        CliCommand::Init(args) => assert!(args.repo.is_none()),
        other => panic!("expected init, got {other:?}"),
    }

    let cli =
        Cli::try_parse_from(["nasca", "init", "/tmp/repo", "--json"]).expect("parse init repo");
    assert!(cli.json);
    match cli.command {
        CliCommand::Init(args) => assert_eq!(args.repo, Some(PathBuf::from("/tmp/repo"))),
        other => panic!("expected init, got {other:?}"),
    }

    // Global options are accepted after the subcommand too.
    let cli = Cli::try_parse_from(["nasca", "next", "--repo", "/tmp/repo", "--json"])
        .expect("parse global flags after subcommand");
    assert!(cli.json);
    assert_eq!(cli.repo, Some(PathBuf::from("/tmp/repo")));
    match cli.command {
        CliCommand::Next(args) => {
            assert!(args.kind.is_none());
            assert_eq!(args.batch, 1);
            assert_eq!(args.lease_secs, 300);
        }
        other => panic!("expected next, got {other:?}"),
    }
}

#[test]
fn parser_discover_includes_and_repo_positional() {
    let cli = Cli::try_parse_from([
        "nasca",
        "discover",
        "/tmp/repo",
        "--include",
        "src/**",
        "--include",
        "tests/**",
    ])
    .expect("parse discover");
    match cli.command {
        CliCommand::Discover(args) => {
            assert_eq!(args.repo, Some(PathBuf::from("/tmp/repo")));
            assert_eq!(
                args.include,
                vec!["src/**".to_owned(), "tests/**".to_owned()]
            );
            assert!(!args.include_tests);
        }
        other => panic!("expected discover, got {other:?}"),
    }
}

#[test]
fn parser_next_flags_and_validation() {
    let cli = Cli::try_parse_from(["nasca", "next", "--kind", "route", "--batch", "3"])
        .expect("parse next");
    match cli.command {
        CliCommand::Next(args) => {
            assert_eq!(args.kind, Some(KindArg::Route));
            assert_eq!(args.batch, 3);
            assert_eq!(args.lease_secs, 300);
        }
        other => panic!("expected next, got {other:?}"),
    }

    let cli =
        Cli::try_parse_from(["nasca", "next", "--lease-secs", "60"]).expect("parse next lease");
    match cli.command {
        CliCommand::Next(args) => assert_eq!(args.lease_secs, 60),
        other => panic!("expected next, got {other:?}"),
    }

    for kind in ["schema", "route", "requeue"] {
        let cli = Cli::try_parse_from(["nasca", "next", "--kind", kind]).expect("parse kind");
        match cli.command {
            CliCommand::Next(args) => assert!(args.kind.is_some()),
            other => panic!("expected next, got {other:?}"),
        }
    }

    let err =
        Cli::try_parse_from(["nasca", "next", "--batch", "0"]).expect_err("reject zero batch");
    assert_eq!(err.kind(), ErrorKind::ValueValidation);
    let err = Cli::try_parse_from(["nasca", "next", "--batch", "abc"])
        .expect_err("reject non-numeric batch");
    assert_eq!(err.kind(), ErrorKind::ValueValidation);
    let err =
        Cli::try_parse_from(["nasca", "next", "--kind", "bogus"]).expect_err("reject unknown kind");
    assert_eq!(err.kind(), ErrorKind::InvalidValue);
    let err =
        Cli::try_parse_from(["nasca", "next", "--batch=-1"]).expect_err("reject negative batch");
    assert_eq!(err.kind(), ErrorKind::ValueValidation);
    for bad in ["0", "-1", "86401", "many"] {
        let err = Cli::try_parse_from(["nasca", "next", "--lease-secs", bad])
            .expect_err("reject invalid lease-secs");
        assert_eq!(err.kind(), ErrorKind::ValueValidation, "value {bad}");
    }
}

#[test]
fn parser_submit_and_assemble_flags() {
    let cli = Cli::try_parse_from(["nasca", "submit", "fragment.json", "--claim-id", "claim-1"])
        .expect("parse submit");
    match cli.command {
        CliCommand::Submit(args) => {
            assert_eq!(args.file, PathBuf::from("fragment.json"));
            assert_eq!(args.claim_id, "claim-1");
        }
        other => panic!("expected submit, got {other:?}"),
    }

    let cli =
        Cli::try_parse_from(["nasca", "submit", "-", "--claim-id", "c"]).expect("stdin submit");
    match cli.command {
        CliCommand::Submit(args) => assert_eq!(args.file, PathBuf::from("-")),
        other => panic!("expected submit, got {other:?}"),
    }

    let cli =
        Cli::try_parse_from(["nasca", "renew", "--claim-id", "claim-1"]).expect("parse renew");
    match cli.command {
        CliCommand::Renew(args) => {
            assert_eq!(args.claim_id, "claim-1");
            assert_eq!(args.lease_secs, None);
        }
        other => panic!("expected renew, got {other:?}"),
    }
    let cli = Cli::try_parse_from([
        "nasca",
        "renew",
        "--claim-id",
        "claim-1",
        "--lease-secs",
        "120",
    ])
    .expect("parse renew lease");
    match cli.command {
        CliCommand::Renew(args) => {
            assert_eq!(args.claim_id, "claim-1");
            assert_eq!(args.lease_secs, Some(120));
        }
        other => panic!("expected renew, got {other:?}"),
    }
    let err = Cli::try_parse_from(["nasca", "renew"]).expect_err("renew needs claim-id");
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    for bad in ["0", "-1", "86401", "many"] {
        let err = Cli::try_parse_from(["nasca", "renew", "--claim-id", "c", "--lease-secs", bad])
            .expect_err("reject invalid renew lease-secs");
        assert_eq!(err.kind(), ErrorKind::ValueValidation, "value {bad}");
    }

    let err = Cli::try_parse_from(["nasca", "submit", "fragment.json"])
        .expect_err("claim id is required");
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    let err =
        Cli::try_parse_from(["nasca", "submit", "--claim-id", "c"]).expect_err("file required");
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);

    let cli = Cli::try_parse_from(["nasca", "assemble"]).expect("parse assemble");
    match cli.command {
        CliCommand::Assemble(args) => {
            assert!(!args.inline_evidence);
            assert!(!args.strict);
            assert!(args.out.is_none());
            assert!(args.title.is_none());
            assert!(args.api_version.is_none());
            assert!(args.server.is_empty());
            assert!(!args.force);
        }
        other => panic!("expected assemble, got {other:?}"),
    }
    let cli = Cli::try_parse_from(["nasca", "assemble", "--inline-evidence"])
        .expect("parse assemble inline");
    match cli.command {
        CliCommand::Assemble(args) => assert!(args.inline_evidence),
        other => panic!("expected assemble, got {other:?}"),
    }
    let cli = Cli::try_parse_from([
        "nasca",
        "assemble",
        "--inline-evidence",
        "--strict",
        "--out",
        "docs/spec",
        "--title",
        "Widgets API",
        "--api-version",
        "2.3.4",
        "--server",
        "https://api.example.com",
        "--server",
        "http://localhost:8080",
        "--force",
    ])
    .expect("parse assemble flags");
    match cli.command {
        CliCommand::Assemble(args) => {
            assert!(args.inline_evidence);
            assert!(args.strict);
            assert_eq!(args.out, Some(PathBuf::from("docs/spec")));
            assert_eq!(args.title.as_deref(), Some("Widgets API"));
            assert_eq!(args.api_version.as_deref(), Some("2.3.4"));
            assert_eq!(
                args.server,
                vec![
                    "https://api.example.com".to_owned(),
                    "http://localhost:8080".to_owned()
                ]
            );
            assert!(args.force);
        }
        other => panic!("expected assemble, got {other:?}"),
    }
}

#[test]
fn parser_rejects_unknown_flags_and_subcommands() {
    let err = Cli::try_parse_from(["nasca", "next", "--bogus"]).expect_err("unknown flag");
    assert_eq!(err.kind(), ErrorKind::UnknownArgument);
    let err = Cli::try_parse_from(["nasca", "--nope"]).expect_err("unknown global flag");
    assert_eq!(err.kind(), ErrorKind::UnknownArgument);
    let err = Cli::try_parse_from(["nasca", "frobnicate"]).expect_err("unknown subcommand");
    assert_eq!(err.kind(), ErrorKind::InvalidSubcommand);
}

#[test]
fn init_json_and_human_outputs() {
    let (_dir, repo) = axum_repo();

    let output = run_args(["init", repo_str(&repo), "--json"]);
    let json = parse_stdout_json(&output);
    assert_eq!(
        json["repo_root"],
        Value::String(
            fs::canonicalize(&repo)
                .expect("canonicalize")
                .display()
                .to_string()
        )
    );
    assert!(
        json["workspace_path"]
            .as_str()
            .expect("workspace_path")
            .ends_with(".nasca/state.db")
    );
    assert_eq!(json["git_commit"], Value::String(git_head(&repo)));
    assert_eq!(json["adapters"], serde_json::json!(["rust-axum"]));
    assert!(
        json["created_at"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );

    let human = run_args(["init", "--repo", repo_str(&repo)]);
    assert_exit_code(&human, 0);
    assert!(human.stderr.is_empty());
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("initialized workspace at"), "{stdout}");
    assert!(stdout.contains("adapters: rust-axum"), "{stdout}");
}

#[test]
fn discover_json_with_axum_fixture() {
    let (_dir, repo) = axum_repo();
    let summary = init_and_discover(&repo);

    assert_eq!(summary["adapters_used"], serde_json::json!(["rust-axum"]));
    assert_eq!(summary["schemas_enqueued"], 1);
    assert_eq!(summary["routes_enqueued"], 1);
    assert_eq!(summary["exclusions"], 1);
    assert_eq!(summary["exclusions_by_reason"]["route_service"], 1);
    assert_eq!(summary["tasks_total"], 3);

    let with_tests = run_args(["discover", repo_str(&repo), "--include-tests", "--json"]);
    let summary_with_tests = parse_stdout_json(&with_tests);
    assert_eq!(summary_with_tests["routes_enqueued"], 1);
}

#[test]
fn discover_include_tests_flag_parses_and_scans_test_code() {
    let cli = Cli::try_parse_from(["nasca", "discover", "--include-tests"])
        .expect("parse discover --include-tests");
    match cli.command {
        CliCommand::Discover(args) => assert!(args.include_tests),
        other => panic!("expected discover, got {other:?}"),
    }

    let test_source = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route("/api/test-only", get(test_route))
}
async fn test_route() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_SOURCE),
        ("tests/route_test.rs", test_source),
    ]);
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);

    let default = run_args(["discover", repo_str(&repo), "--json"]);
    let default_summary = parse_stdout_json(&default);
    assert_eq!(default_summary["routes_enqueued"], 1);
    assert_eq!(default_summary["exclusions_by_reason"]["test_code"], 1);

    let included = run_args(["discover", repo_str(&repo), "--include-tests", "--json"]);
    let included_summary = parse_stdout_json(&included);
    assert_eq!(included_summary["routes_enqueued"], 2);
    assert!(
        included_summary["exclusions_by_reason"]
            .get("test_code")
            .is_none(),
        "{included_summary}"
    );
}

#[test]
fn discover_honors_include_and_positional_repo() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);

    let output = run_args(["discover", repo_str(&repo), "--include", "src/**", "--json"]);
    let summary = parse_stdout_json(&output);
    assert_eq!(summary["routes_enqueued"], 1);
    assert_eq!(summary["schemas_enqueued"], 1);

    let human = run_args(["discover", "--repo", repo_str(&repo)]);
    assert_exit_code(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("adapters: rust-axum"), "{stdout}");
    assert!(stdout.contains("tasks total:"), "{stdout}");
}

#[test]
fn next_json_claims_batch_and_human_output() {
    let (_dir, repo) = axum_repo();
    init_and_discover(&repo);

    let output = run_args(["next", "--repo", repo_str(&repo), "--json"]);
    let batch = parse_stdout_json(&output);
    assert!(batch["claim_id"].as_str().is_some_and(|id| !id.is_empty()));
    let tasks = batch["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["task_id"], "schema:RunSummary");
    assert_eq!(tasks[0]["kind"], "schema");
    assert_eq!(tasks[0]["lease_ttl_secs"], 300);
    assert!(
        tasks[0]["lease_expires_at"]
            .as_str()
            .is_some_and(|value| value.ends_with('Z')),
        "next payload missing task lease_expires_at: {batch}"
    );
    assert_eq!(batch["lease_expires_at"], tasks[0]["lease_expires_at"]);
    assert_eq!(batch["remaining_counts"]["schema"], 0);
    assert_eq!(batch["remaining_counts"]["route"], 1);
    assert_eq!(batch["remaining_counts"]["total"], 1);

    let route = run_args([
        "next",
        "--repo",
        repo_str(&repo),
        "--kind",
        "route",
        "--batch",
        "5",
        "--json",
    ]);
    let batch = parse_stdout_json(&route);
    assert_eq!(batch["tasks"].as_array().expect("tasks").len(), 1);
    assert_eq!(batch["tasks"][0]["kind"], "route");
    assert_eq!(batch["remaining_counts"]["total"], 0);

    let human = run_args(["next", "--repo", repo_str(&repo)]);
    assert_exit_code(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("claim id:"), "{stdout}");
    assert!(stdout.contains("claimed tasks: 0"), "{stdout}");
    assert!(stdout.contains("remaining:"), "{stdout}");
}

#[test]
fn next_custom_lease_and_renew_cli() {
    let (_dir, repo) = axum_repo();
    init_and_discover(&repo);

    let next = run_args([
        "next",
        "--repo",
        repo_str(&repo),
        "--lease-secs",
        "60",
        "--json",
    ]);
    let batch = parse_stdout_json(&next);
    assert_eq!(batch["tasks"][0]["lease_ttl_secs"], 60);
    let claim_id = batch["claim_id"].as_str().expect("claim id").to_owned();
    let expires = batch["tasks"][0]["lease_expires_at"]
        .as_str()
        .expect("lease_expires_at");
    assert!(expires.ends_with('Z'), "{expires}");
    assert_eq!(batch["lease_expires_at"], expires);

    let renew = run_args([
        "renew",
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
        "--json",
    ]);
    let renewal = parse_stdout_json(&renew);
    assert_eq!(renewal["claim_id"], claim_id);
    assert_eq!(
        renewal["task_ids"],
        serde_json::json!(["schema:RunSummary"])
    );
    assert_eq!(renewal["lease_ttl_secs"], 60);
    assert!(
        renewal["lease_expires_at"]
            .as_str()
            .is_some_and(|value| value.ends_with('Z')),
        "{renewal}"
    );

    let renew_lease = run_args([
        "renew",
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
        "--lease-secs",
        "120",
        "--json",
    ]);
    let renewal = parse_stdout_json(&renew_lease);
    assert_eq!(renewal["lease_ttl_secs"], 120);

    let human = run_args(["renew", "--repo", repo_str(&repo), "--claim-id", &claim_id]);
    assert_exit_code(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("lease expires:"), "{stdout}");

    let missing = run_args([
        "renew",
        "--repo",
        repo_str(&repo),
        "--claim-id",
        "claim-does-not-exist",
        "--json",
    ]);
    assert_exit_code(&missing, 1);
    let error = parse_stderr_json(&missing);
    assert_eq!(error["error"]["code"], "claim_not_active");

    let bad = run_args([
        "renew",
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
        "--lease-secs",
        "0",
        "--json",
    ]);
    assert_exit_code(&bad, 2);
    assert_eq!(parse_stderr_json(&bad)["error"]["code"], "usage_error");
}

#[test]
fn usage_errors_exit_2() {
    let zero_batch = run_args(["next", "--batch", "0"]);
    assert_exit_code(&zero_batch, 2);
    assert!(zero_batch.stdout.is_empty());
    assert!(!zero_batch.stderr.is_empty());

    let bad_kind = run_args(["next", "--kind", "bogus"]);
    assert_exit_code(&bad_kind, 2);
    assert!(bad_kind.stdout.is_empty());

    for bad_lease in ["0", "-1", "86401", "many"] {
        let output = run_args(["next", "--lease-secs", bad_lease, "--json"]);
        assert_exit_code(&output, 2);
        assert!(output.stdout.is_empty());
        let error = parse_stderr_json(&output);
        assert_eq!(error["error"]["code"], "usage_error");
    }

    let unknown = run_args(["next", "--bogus"]);
    assert_exit_code(&unknown, 2);

    let missing_claim = run_args(["submit", "fragment.json"]);
    assert_exit_code(&missing_claim, 2);

    let no_subcommand = run_args(Vec::<&str>::new());
    assert_exit_code(&no_subcommand, 2);

    // With --json, usage errors emit a structured JSON error on stderr.
    let json_zero = run_args(["next", "--batch", "0", "--json"]);
    assert_exit_code(&json_zero, 2);
    assert!(json_zero.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&json_zero.stderr);
    let parsed: Value = serde_json::from_str(stderr.trim()).expect("json usage error");
    assert_eq!(parsed["error"]["code"], "usage_error");
    assert!(
        parsed["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );
}
