use super::helpers::*;
use super::*;

#[test]
fn tools_init_reports_drift_and_repin_accepts_new_head() {
    if !mcp_git_available() {
        eprintln!("skipping MCP init repin test: git is not available");
        return;
    }
    let (_dir, repo) = axum_repo();
    mcp_git(&repo, &["init", "-q"]);
    let old_sha = mcp_git_commit(&repo, "initial");

    let first = run_init(&repo, &InitArgs::default()).expect("first init");
    assert_eq!(first.git_commit, old_sha);
    assert_eq!(first.previous_commit, None);
    assert_eq!(first.current_commit, old_sha);
    assert!(!first.drifted);
    assert!(!first.repinned);

    fs::write(
        repo.join("src/server.rs"),
        AXUM_SOURCE.replace("seed: u64", "seed: i64"),
    )
    .expect("write changed source");
    let new_sha = mcp_git_commit(&repo, "second");

    let drifted = run_init(&repo, &InitArgs::default()).expect("drifted init");
    assert_eq!(drifted.git_commit, old_sha);
    assert_eq!(drifted.previous_commit, Some(old_sha.clone()));
    assert_eq!(drifted.current_commit, new_sha);
    assert!(drifted.drifted);
    assert!(!drifted.repinned);

    let repinned = run_init(
        &repo,
        &InitArgs {
            repo: None,
            repin: true,
        },
    )
    .expect("repin init");
    assert_eq!(repinned.git_commit, new_sha);
    assert_eq!(repinned.previous_commit, Some(old_sha));
    assert_eq!(repinned.current_commit, new_sha);
    assert!(repinned.drifted);
    assert!(repinned.repinned);

    let stable = run_init(&repo, &InitArgs::default()).expect("stable init");
    assert_eq!(stable.git_commit, new_sha);
    assert!(!stable.drifted);
    assert!(!stable.repinned);
}

#[test]
fn tools_error_clearly_before_init_and_for_missing_root() {
    let (_dir, repo) = axum_repo();
    let err = run_discover(&repo, &DiscoverArgs::default()).expect_err("uninitialized");
    assert_eq!(err.code, "workspace_not_initialized");
    assert!(err.message.contains("nasca_init"), "{}", err.message);

    let err = run_report(&repo, &ReportArgs::default()).expect_err("uninitialized");
    assert_eq!(err.code, "workspace_not_initialized");

    let err = run_next(&repo, &NextArgs::default()).expect_err("uninitialized");
    assert_eq!(err.code, "workspace_not_initialized");

    let missing = repo.join("does-not-exist");
    let err = run_report(&missing, &ReportArgs::default()).expect_err("missing root");
    assert_eq!(err.code, "io_error");
    let payload = err.to_json();
    assert_eq!(payload["error"]["code"], "io_error");
    assert!(
        payload["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );
}

#[test]
fn tools_init_discover_next_submit_assemble_report_roundtrip() {
    let (_dir, repo) = axum_repo();

    // Invalid batch and invalid include are structured tool errors that do
    // not mutate state.
    let init = run_init(&repo, &InitArgs::default()).expect("init");
    assert_eq!(
        init.repo_root,
        fs::canonicalize(&repo).expect("canonicalize")
    );
    assert!(
        init.adapters.iter().any(|adapter| adapter == "rust-axum"),
        "{:?}",
        init.adapters
    );
    assert_eq!(init.workspace_path, init.repo_root.join(".nasca/state.db"));

    let bad_glob = run_discover(
        &repo,
        &DiscoverArgs {
            include: vec!["   ".to_owned()],
            include_tests: false,
            schemas: DiscoverSchemas::Reachable,
        },
    )
    .expect_err("invalid glob");
    assert_eq!(bad_glob.code, "invalid_glob_pattern");

    let zero_batch = run_next(
        &repo,
        &NextArgs {
            kind: None,
            batch: 0,
            lease_secs: DEFAULT_LEASE_TTL_SECS,
        },
    )
    .expect_err("zero batch");
    assert_eq!(zero_batch.code, "invalid_arguments");

    let summary = run_discover(
        &repo,
        &DiscoverArgs {
            include: vec!["src/**".to_owned()],
            include_tests: false,
            schemas: DiscoverSchemas::Reachable,
        },
    )
    .expect("discover");
    assert_eq!(summary.adapters_used, vec!["rust-axum".to_owned()]);
    assert_eq!(summary.schemas_enqueued, 1);
    assert_eq!(summary.routes_enqueued, 1);
    assert_eq!(summary.exclusions, 1);
    assert_eq!(summary.tasks_total, 3);

    let batch = run_next(&repo, &NextArgs::default()).expect("next");
    assert!(!batch.claim_id.is_empty());
    assert_eq!(batch.tasks.len(), 1);
    assert_eq!(batch.tasks[0].task_id, "schema:RunSummary");
    assert_eq!(batch.remaining_counts.route, 1);

    let submitted = run_submit(
        &repo,
        &SubmitArgs {
            claim_id: batch.claim_id.clone(),
            fragment: minimal_schema_fragment(AXUM_SOURCE),
        },
    )
    .expect("submit");
    assert_eq!(submitted.task_id, "schema:RunSummary");
    assert_eq!(submitted.claim_id, batch.claim_id);
    assert_eq!(submitted.proposed, 1);
    assert_eq!(submitted.kept, 1);
    assert_eq!(submitted.dropped, 0);

    let assembled = run_assemble(&repo, &AssembleArgs::default()).expect("assemble");
    let canonical_repo = fs::canonicalize(&repo).expect("canonicalize");
    assert_eq!(assembled.openapi_path, canonical_repo.join("openapi.yaml"));
    assert_eq!(
        assembled.evidence_path,
        canonical_repo.join("evidence.json")
    );
    assert!(assembled.openapi_path.is_file());
    assert!(assembled.evidence_path.is_file());
    assert_eq!(assembled.schemas, 1);
    assert!(assembled.yaml.contains("3.1.0"), "{}", assembled.yaml);
    assert!(assembled.yaml.contains("RunSummary"), "{}", assembled.yaml);

    let report = run_report(&repo, &ReportArgs::default()).expect("report");
    assert_eq!(report.route_coverage.pending, 1);
    assert_eq!(report.route_coverage.excluded, 1);
    assert_eq!(report.route_coverage.total, 2);
    assert_eq!(report.drop_rate.kept, 1);
    assert_eq!(report.drop_rate.dropped, 0);
    assert_eq!(report.drop_rate.proposed, 1);
    assert_eq!(report.evidence_mix.static_count, 1);
    assert_eq!(
        report.completeness.by_status.values().sum::<usize>(),
        report.completeness.rows.len()
    );
    assert!(report.completeness.by_capability.contains_key("operation"));
    assert!(
        report.completeness.rows.iter().any(|row| {
            row.capability == "operation" && row.status == CompletenessStatus::Unknown
        })
    );
}

#[test]
fn tools_submit_accepts_json_string_fragment() {
    let (_dir, repo) = axum_repo();
    run_init(&repo, &InitArgs::default()).expect("init");
    run_discover(&repo, &DiscoverArgs::default()).expect("discover");
    let batch = run_next(&repo, &NextArgs::default()).expect("next");
    let fragment = minimal_schema_fragment(AXUM_SOURCE).to_string();
    let submitted = run_submit(
        &repo,
        &SubmitArgs {
            claim_id: batch.claim_id,
            fragment: Value::String(fragment),
        },
    )
    .expect("submit string fragment");
    assert_eq!(submitted.kept, 1);
    assert_eq!(submitted.dropped, 0);

    let err = run_submit(
        &repo,
        &SubmitArgs {
            claim_id: "claim".to_owned(),
            fragment: Value::Number(7.into()),
        },
    )
    .expect_err("non-object fragment");
    assert_eq!(err.code, "invalid_arguments");
}

#[test]
fn tools_init_accepts_repo_argument_relative_to_configured_root() {
    let (_dir, parent) = write_repo(&[]);
    let nested = parent.join("nested");
    fs::create_dir_all(&nested).expect("nested dir");
    let init = run_init(
        &parent,
        &InitArgs {
            repo: Some("nested".to_owned()),
            repin: false,
        },
    )
    .expect("nested init");
    assert_eq!(
        init.repo_root,
        fs::canonicalize(&nested).expect("canonicalize")
    );
    assert!(nested.join(".nasca/state.db").is_file());

    let err = run_report(&parent, &ReportArgs::default()).expect_err("parent uninitialized");
    assert_eq!(err.code, "workspace_not_initialized");

    let err = run_init(
        &parent,
        &InitArgs {
            repo: Some("   ".to_owned()),
            repin: false,
        },
    )
    .expect_err("blank repo");
    assert_eq!(err.code, "invalid_arguments");
}

#[test]
fn tools_init_rejects_repo_escaping_configured_root() {
    let (_dir, parent) = write_repo(&[]);
    let sibling = parent
        .parent()
        .expect("parent")
        .join("nasca-sibling-escape");
    let escape = run_init(
        &parent,
        &InitArgs {
            repo: Some("../nasca-sibling-escape".to_owned()),
            repin: false,
        },
    )
    .expect_err("parent traversal must be rejected");
    assert_eq!(escape.code, "invalid_arguments");
    assert!(!sibling.join(".nasca").exists());

    let absolute = run_init(
        &parent,
        &InitArgs {
            repo: Some(sibling.to_string_lossy().into_owned()),
            repin: false,
        },
    )
    .expect_err("absolute path must be rejected");
    assert_eq!(absolute.code, "invalid_arguments");
}

#[test]
fn tools_discover_excludes_and_includes_test_code() {
    let test_source = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route("/api/test-only", get(test_route))
}
async fn test_route() {}
"#;
    let write_fixture = || {
        write_repo(&[
            ("Cargo.toml", AXUM_CARGO),
            ("src/server.rs", AXUM_SOURCE),
            ("tests/route_test.rs", test_source),
        ])
    };

    let (_dir, repo) = write_fixture();
    run_init(&repo, &InitArgs::default()).expect("init");
    let default = run_discover(&repo, &DiscoverArgs::default()).expect("discover");
    assert_eq!(default.routes_enqueued, 1);
    assert_eq!(default.exclusions_by_reason.get("test_code"), Some(&1));
    assert!(
        App::open(&repo)
            .expect("open")
            .store()
            .expect("store")
            .get_task("route:GET /api/test-only")
            .expect("get task")
            .is_none()
    );

    let (_dir2, repo2) = write_fixture();
    run_init(&repo2, &InitArgs::default()).expect("init");
    let included = run_discover(
        &repo2,
        &DiscoverArgs {
            include: Vec::new(),
            include_tests: true,
            schemas: DiscoverSchemas::Reachable,
        },
    )
    .expect("discover including tests");
    assert_eq!(included.routes_enqueued, 2);
    assert!(
        !included.exclusions_by_reason.contains_key("test_code"),
        "{:?}",
        included.exclusions_by_reason
    );
    assert!(
        App::open(&repo2)
            .expect("open")
            .store()
            .expect("store")
            .get_task("route:GET /api/test-only")
            .expect("get task")
            .is_some()
    );
}

#[test]
fn tools_next_and_renew_validate_lease_bounds_and_renew_claims() {
    let (_dir, repo) = axum_repo();
    run_init(&repo, &InitArgs::default()).expect("init");
    run_discover(&repo, &DiscoverArgs::default()).expect("discover");

    for bad in [0_i64, -1, MAX_LEASE_TTL_SECS + 1] {
        let err = run_next(
            &repo,
            &NextArgs {
                lease_secs: bad,
                ..NextArgs::default()
            },
        )
        .expect_err("invalid lease_secs");
        assert_eq!(err.code, "invalid_arguments", "value {bad}");
    }
    let renew_bad = run_renew(
        &repo,
        &RenewArgs {
            claim_id: "claim".to_owned(),
            lease_secs: Some(MAX_LEASE_TTL_SECS + 1),
        },
    )
    .expect_err("invalid renew lease_secs");
    assert_eq!(renew_bad.code, "invalid_arguments");

    let batch = run_next(
        &repo,
        &NextArgs {
            lease_secs: 60,
            ..NextArgs::default()
        },
    )
    .expect("next with 60s lease");
    assert_eq!(batch.tasks[0].lease_ttl_secs, Some(60));
    assert!(
        batch.tasks[0]
            .lease_expires_at
            .as_deref()
            .is_some_and(|value| value.ends_with('Z')),
        "{:?}",
        batch.tasks[0].lease_expires_at
    );
    assert_eq!(batch.lease_expires_at, batch.tasks[0].lease_expires_at);

    let renewed = run_renew(
        &repo,
        &RenewArgs {
            claim_id: batch.claim_id.clone(),
            lease_secs: Some(120),
        },
    )
    .expect("renew claim");
    assert_eq!(renewed.claim_id, batch.claim_id);
    assert_eq!(renewed.task_ids, vec!["schema:RunSummary".to_owned()]);
    assert_eq!(renewed.lease_ttl_secs, 120);
    assert!(renewed.lease_expires_at.ends_with('Z'));

    let submitted = run_submit(
        &repo,
        &SubmitArgs {
            claim_id: batch.claim_id.clone(),
            fragment: minimal_schema_fragment(AXUM_SOURCE),
        },
    )
    .expect("submit");
    assert!(submitted.lease_expires_at.ends_with('Z'));

    // The completed task no longer holds the claim.
    let inactive = run_renew(
        &repo,
        &RenewArgs {
            claim_id: batch.claim_id,
            lease_secs: None,
        },
    )
    .expect_err("completed claim");
    assert_eq!(inactive.code, "claim_not_active");
    let unknown = run_renew(
        &repo,
        &RenewArgs {
            claim_id: "claim-unknown".to_owned(),
            lease_secs: None,
        },
    )
    .expect_err("unknown claim");
    assert_eq!(unknown.code, "claim_not_active");
}
