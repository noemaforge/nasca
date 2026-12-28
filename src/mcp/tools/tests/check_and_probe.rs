use super::helpers::*;
use super::*;

#[test]
fn tools_check_degrades_cleanly_and_probe_requires_plan() {
    let (_dir, repo) = axum_repo();
    run_init(&repo, &InitArgs::default()).expect("init");
    let missing_binary = repo.join("missing-vimanam");
    let policy = ServerPolicy {
        vimanam_bin: Some(missing_binary.clone()),
        ..ServerPolicy::default()
    };
    let check = run_check(&repo, &policy, &CheckArgs::default())
        .expect("missing server-configured vimanam degrades cleanly");
    assert!(matches!(
        check.status,
        crate::app::CheckStatus::Degraded { .. }
    ));
    assert_eq!(check.requeues_enqueued, 0);
    assert!(check.findings.is_empty());
    let check = run_check(
        &repo,
        &policy,
        &CheckArgs {
            vimanam: Some(missing_binary.to_string_lossy().into_owned()),
            ..CheckArgs::default()
        },
    )
    .expect("the server-configured binary is accepted verbatim");
    assert!(matches!(
        check.status,
        crate::app::CheckStatus::Degraded { .. }
    ));

    let zero_timeout = run_check(
        &repo,
        &policy,
        &CheckArgs {
            timeout_secs: Some(0),
            ..CheckArgs::default()
        },
    )
    .expect_err("zero timeout");
    assert_eq!(zero_timeout.code, "invalid_arguments");

    // `spec` is confined to the configured repository root.
    for spec in ["../outside.yaml", "/etc/openapi.yaml"] {
        let err = run_check(
            &repo,
            &policy,
            &CheckArgs {
                spec: Some(spec.to_owned()),
                ..CheckArgs::default()
            },
        )
        .expect_err("escaping spec");
        assert_eq!(err.code, "invalid_arguments", "{spec}");
    }
    let missing = run_check(
        &repo,
        &policy,
        &CheckArgs {
            spec: Some("does-not-exist.yaml".to_owned()),
            ..CheckArgs::default()
        },
    )
    .expect_err("missing confined spec");
    assert_eq!(missing.code, "io_error", "{}", missing.message);

    assert_eq!(
        ProbeArgs::default().config.as_deref(),
        Some("nasca.probe.toml")
    );
    let err = run_probe(&repo, &policy, &ProbeArgs::default()).expect_err("missing plan");
    assert_eq!(err.code, "probe_error");
    assert!(err.message.contains("nasca.probe.toml"), "{}", err.message);
    let err = run_probe(
        &repo,
        &policy,
        &ProbeArgs {
            config: None,
            ..ProbeArgs::default()
        },
    )
    .expect_err("missing plan with explicit None config");
    assert_eq!(err.code, "probe_error");
    assert!(err.message.contains("nasca.probe.toml"), "{}", err.message);

    let zero = run_probe(
        &repo,
        &policy,
        &ProbeArgs {
            timeout_secs: Some(0),
            ..ProbeArgs::default()
        },
    )
    .expect_err("zero timeout");
    assert_eq!(zero.code, "invalid_arguments");
}

#[cfg(unix)]
fn write_executable(dir: &Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, "#!/bin/sh\nexit 0\n").expect("write executable");
    let mut permissions = fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod");
    path
}

#[cfg(unix)]
#[test]
fn mcp_vimanam_policy_accepts_only_default_name_and_configured_binary() {
    let other_dir = tempdir().expect("other dir");
    let configured = write_executable(other_dir.path(), "configured-vimanam");
    let configured_list = vec![configured.clone()];

    // Omitted: the configured binary, else the default name.
    assert_eq!(
        select_mcp_vimanam(None, &configured_list).expect("default"),
        configured
    );
    assert_eq!(
        select_mcp_vimanam(None, &[]).expect("default"),
        PathBuf::from("vimanam")
    );
    // Exactly `vimanam`: accepted with or without a configured binary.
    assert_eq!(
        select_mcp_vimanam(Some("vimanam"), &configured_list).expect("vimanam"),
        PathBuf::from("vimanam")
    );
    assert_eq!(
        select_mcp_vimanam(Some("vimanam"), &[]).expect("vimanam"),
        PathBuf::from("vimanam")
    );
    // Exactly the server-configured binary: accepted verbatim.
    assert_eq!(
        select_mcp_vimanam(Some(configured.to_str().expect("utf-8")), &configured_list)
            .expect("configured binary"),
        configured
    );

    // Any other program name (interpreters and dispatchers included),
    // any path, drive-prefixed names and blanks are rejected.
    let absolute_other = other_dir
        .path()
        .join("vimanam")
        .to_string_lossy()
        .into_owned();
    for value in [
        absolute_other.as_str(),
        "python3",
        "sh",
        "bash",
        "git",
        "env",
        "node",
        "perl",
        "vimanam2",
        "VIMANAM",
        " vimanam",
        "vimanam ",
        "./vimanam",
        "bin/vimanam",
        "../vimanam",
        "..",
        "sub\\vimanam",
        "C:vimanam",
        "vimanam:stream",
        "",
        "   ",
    ] {
        let err = select_mcp_vimanam(Some(value), &configured_list).expect_err(value);
        assert_eq!(err.code, "invalid_arguments", "{value:?}");
    }
}

#[test]
fn tools_check_rejects_vimanam_paths_over_mcp() {
    let (_dir, repo) = axum_repo();
    run_init(&repo, &InitArgs::default()).expect("init");
    let outside = tempdir().expect("outside");
    let arbitrary = outside.path().join("payload.sh");
    for value in [
        arbitrary.to_string_lossy().into_owned(),
        "./payload.sh".to_owned(),
        "python3".to_owned(),
        "sh".to_owned(),
        "git".to_owned(),
    ] {
        let err = run_check(
            &repo,
            &ServerPolicy::default(),
            &CheckArgs {
                vimanam: Some(value.clone()),
                ..CheckArgs::default()
            },
        )
        .expect_err("path vimanam must be rejected");
        assert_eq!(err.code, "invalid_arguments", "{value}");
    }
}

#[test]
fn tools_probe_refuses_remote_flags_without_server_opt_in() {
    let (_dir, repo) = axum_repo();
    run_init(&repo, &InitArgs::default()).expect("init");
    // A plan pointing at a remote host: the refusal must come from the
    // server gate, before the plan is read or any request is sent.
    fs::write(
            repo.join("nasca.probe.toml"),
            "base_url = \"https://api.example.invalid\"\n\n[[steps]]\nname = \"runs\"\nmethod = \"GET\"\npath = \"/api/runs\"\n",
        )
        .expect("write plan");
    let locked = ServerPolicy::default();
    for (allow_remote, confirm_remote) in [(true, true), (true, false), (false, true)] {
        let err = run_probe(
            &repo,
            &locked,
            &ProbeArgs {
                allow_remote,
                confirm_remote,
                ..ProbeArgs::default()
            },
        )
        .expect_err("remote flags refused without --allow-remote-probes");
        assert_eq!(err.code, "remote_not_permitted", "{}", err.message);
        assert!(
            err.message.contains("--allow-remote-probes"),
            "{}",
            err.message
        );
    }

    // With the server opt-in the flags pass the gate and reach the
    // ordinary plan handling (a missing plan here), proving the gate is
    // what refused above without needing a real remote host.
    let open = ServerPolicy {
        allow_remote_probes: true,
        ..ServerPolicy::default()
    };
    let err = run_probe(
        &repo,
        &open,
        &ProbeArgs {
            config: Some("missing.probe.toml".to_owned()),
            allow_remote: true,
            confirm_remote: true,
            ..ProbeArgs::default()
        },
    )
    .expect_err("missing plan after the gate");
    assert_eq!(err.code, "probe_error", "{}", err.message);
    assert!(
        err.message.contains("missing.probe.toml"),
        "{}",
        err.message
    );

    // Without the flags, the remote plan is still refused by the
    // existing base-URL lock, whatever the server policy.
    let err = run_probe(&repo, &open, &ProbeArgs::default()).expect_err("remote plan");
    assert_ne!(err.code, "remote_not_permitted");
}

#[test]
fn tools_probe_plan_from_spec_generates_confined_plan_and_validates_conflicts() {
    let (_dir, repo) = axum_repo();
    run_init(&repo, &InitArgs::default()).expect("init");
    run_discover(&repo, &DiscoverArgs::default()).expect("discover");
    let policy = ServerPolicy::default();

    let empty = run_probe(
        &repo,
        &policy,
        &ProbeArgs {
            plan_from_spec: true,
            ..ProbeArgs::default()
        },
    )
    .expect_err("empty workspace");
    assert_eq!(empty.code, "probe_error", "{}", empty.message);
    assert!(
        empty.message.contains("no verified fragments"),
        "{}",
        empty.message
    );
    assert!(!repo.join("nasca.probe.toml").exists());

    let capture: ProbeArgs =
        serde_json::from_value(json!({"plan_from_spec": true, "capture_examples": true}))
            .expect("arguments");
    let refused = run_probe(&repo, &policy, &capture).expect_err("nothing to capture");
    assert_eq!(refused.code, "invalid_arguments", "{}", refused.message);

    let schema_batch = run_next(&repo, &NextArgs::default()).expect("claim schema");
    run_submit(
        &repo,
        &SubmitArgs {
            claim_id: schema_batch.claim_id,
            fragment: minimal_schema_fragment(AXUM_SOURCE),
        },
    )
    .expect("submit schema");
    let route_batch = run_next(&repo, &NextArgs::default()).expect("claim route");
    assert_eq!(route_batch.tasks[0].task_id, "route:GET /api/runs");
    let route_fragment = json!({
        "kind": "route",
        "task_id": "route:GET /api/runs",
        "method": "GET",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": citation_json(AXUM_SOURCE, "src/server.rs", ".route(\"/api/runs\""),
        "handler_citation": citation_json(AXUM_SOURCE, "src/server.rs", "async fn get_runs()"),
        "responses": {
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "citation": citation_json(AXUM_SOURCE, "src/server.rs", "Json(summary)"),
            }
        }
    });
    let submitted = run_submit(
        &repo,
        &SubmitArgs {
            claim_id: route_batch.claim_id,
            fragment: route_fragment,
        },
    )
    .expect("submit route");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");

    let generated = run_probe(
        &repo,
        &policy,
        &ProbeArgs {
            plan_from_spec: true,
            ..ProbeArgs::default()
        },
    )
    .expect("generate plan");
    let ProbeToolResult::Plan(plan) = generated else {
        panic!("expected plan result");
    };
    assert_eq!(plan.path, repo.join("nasca.probe.toml"));
    assert_eq!(plan.base_url, "http://127.0.0.1:8080");
    assert_eq!(plan.steps, 1);
    assert_eq!(plan.ready_steps, 1);
    assert!(!plan.overwritten);
    assert!(plan.toml.contains("name = \"get-api-runs\""));
    assert!(repo.join("nasca.probe.toml").is_file());

    let existing = run_probe(
        &repo,
        &policy,
        &ProbeArgs {
            plan_from_spec: true,
            ..ProbeArgs::default()
        },
    )
    .expect_err("no overwrite");
    assert_eq!(existing.code, "output_exists", "{}", existing.message);

    let custom = run_probe(
        &repo,
        &policy,
        &ProbeArgs {
            plan_from_spec: true,
            out: Some("plans/custom.probe.toml".to_owned()),
            force: true,
            ..ProbeArgs::default()
        },
    )
    .expect("custom out");
    let ProbeToolResult::Plan(custom_plan) = custom else {
        panic!("expected plan result");
    };
    assert_eq!(custom_plan.path, repo.join("plans/custom.probe.toml"));
    assert!(!custom_plan.overwritten);
    assert!(custom_plan.toml.contains("expect_status = [200]"));

    for out in ["../escape.toml", "/abs/escape.toml", ""] {
        let err = run_probe(
            &repo,
            &policy,
            &ProbeArgs {
                plan_from_spec: true,
                out: Some(out.to_owned()),
                ..ProbeArgs::default()
            },
        )
        .expect_err("escaping out");
        assert_eq!(err.code, "invalid_arguments", "{out}: {}", err.message);
    }

    for args in [
        ProbeArgs {
            plan_from_spec: true,
            config: Some("other.toml".to_owned()),
            ..ProbeArgs::default()
        },
        ProbeArgs {
            plan_from_spec: true,
            allow_remote: true,
            ..ProbeArgs::default()
        },
        ProbeArgs {
            plan_from_spec: true,
            confirm_remote: true,
            ..ProbeArgs::default()
        },
        ProbeArgs {
            plan_from_spec: true,
            check_unauthenticated: true,
            ..ProbeArgs::default()
        },
        ProbeArgs {
            plan_from_spec: true,
            timeout_secs: Some(3),
            ..ProbeArgs::default()
        },
        ProbeArgs {
            out: Some("x.toml".to_owned()),
            ..ProbeArgs::default()
        },
    ] {
        let err = run_probe(&repo, &policy, &args).expect_err("conflicting arguments");
        assert_eq!(err.code, "invalid_arguments", "{}", err.message);
    }
}
