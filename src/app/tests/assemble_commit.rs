use super::helpers::*;
use super::*;

#[test]
fn assemble_writes_temp_siblings_and_cleans_up_on_failure() {
    let (_dir, repo) = t43_axum_repo();
    let app = App::init(&repo).expect("init workspace");

    let temp_entries = |repo: &Path| -> Vec<String> {
        fs::read_dir(repo)
            .expect("read repo")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| {
                name.starts_with(".openapi.yaml.tmp")
                    || name.starts_with(".evidence.json.tmp")
                    || name.starts_with(".openapi.yaml.bak")
                    || name.starts_with(".evidence.json.bak")
            })
            .collect()
    };

    // First assemble a good pair so rollback has an old pair to preserve.
    app.assemble(false).expect("initial assemble");
    let old_openapi = fs::read(repo.join(OPENAPI_FILENAME)).expect("old openapi");
    let old_evidence = fs::read(repo.join(EVIDENCE_FILENAME)).expect("old evidence");

    // Make the final evidence rename fail (a directory blocks rename to
    // `evidence.json`): the old openapi.yaml must be restored, the
    // blocking directory left untouched, and temp siblings cleaned up.
    fs::remove_file(repo.join(EVIDENCE_FILENAME)).expect("remove old evidence");
    fs::create_dir(repo.join(EVIDENCE_FILENAME)).expect("blocking directory");
    let err = app.assemble(false).expect_err("rename failure must error");
    assert!(matches!(err, AppError::Io(_)));
    assert_eq!(
        fs::read(repo.join(OPENAPI_FILENAME)).expect("restored openapi"),
        old_openapi,
        "old openapi.yaml must be restored after second-rename failure"
    );
    assert!(repo.join(EVIDENCE_FILENAME).is_dir());
    assert!(
        temp_entries(&repo).is_empty(),
        "temp files leaked after failure: {:?}",
        temp_entries(&repo)
    );
    let _ = old_evidence;

    fs::remove_dir(repo.join(EVIDENCE_FILENAME)).expect("remove blocker");
    app.assemble(false).expect("assemble succeeds");
    assert!(temp_entries(&repo).is_empty());
    assert!(repo.join(OPENAPI_FILENAME).is_file());
    assert!(repo.join(EVIDENCE_FILENAME).is_file());
}

#[test]
fn assemble_commit_restores_old_pair_when_second_rename_fails() {
    let dir = tempdir().expect("tempdir");
    let out_dir = dir.path();
    let openapi_path = out_dir.join(OPENAPI_FILENAME);
    let evidence_path = out_dir.join(EVIDENCE_FILENAME);
    fs::write(&openapi_path, b"old-openapi").expect("old openapi");
    fs::write(&evidence_path, b"old-evidence").expect("old evidence");

    let openapi_tmp = out_dir.join(".new-openapi.tmp");
    let evidence_tmp = out_dir.join(".new-evidence.tmp");
    fs::write(&openapi_tmp, b"new-openapi").expect("new openapi");
    fs::write(&evidence_tmp, b"new-evidence").expect("new evidence");

    let mut calls = 0;
    let mut rename = |from: &Path, to: &Path| {
        if from == evidence_tmp && to == evidence_path {
            calls += 1;
            return Err(std::io::Error::other("injected evidence rename failure"));
        }
        fs::rename(from, to)
    };
    let err = commit_assembled_outputs(
        out_dir,
        &openapi_tmp,
        &evidence_tmp,
        &openapi_path,
        &evidence_path,
        &mut rename,
    )
    .expect_err("second rename failure must roll back");
    assert!(err.to_string().contains("injected"));
    assert_eq!(calls, 1);
    assert_eq!(fs::read(&openapi_path).expect("openapi"), b"old-openapi");
    assert_eq!(fs::read(&evidence_path).expect("evidence"), b"old-evidence");
    for entry in fs::read_dir(out_dir).expect("read out dir") {
        let name = entry
            .expect("entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        assert!(
            !name.starts_with('.'),
            "temp/backup file leaked after rollback: {name}"
        );
    }
}

#[test]
fn assemble_commit_failure_restores_preexisting_output_pair() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let _ = submit_t43_schema_and_route(&mut app);
    let openapi_path = repo.join(OPENAPI_FILENAME);
    let evidence_path = repo.join(EVIDENCE_FILENAME);
    fs::write(&openapi_path, b"old-openapi-bytes").expect("old openapi");
    fs::write(&evidence_path, b"old-evidence-bytes").expect("old evidence");

    crate::io::store::fail_next_commit();
    let err = app
        .assemble_with_options(&AssembleOptions {
            force: true,
            ..AssembleOptions::default()
        })
        .expect_err("injected commit failure must fail assembly");
    assert!(
        err.to_string().contains("injected commit failure"),
        "unexpected error: {err}"
    );
    assert_eq!(
        fs::read(&openapi_path).expect("openapi"),
        b"old-openapi-bytes"
    );
    assert_eq!(
        fs::read(&evidence_path).expect("evidence"),
        b"old-evidence-bytes"
    );
    let leaked: Vec<String> = fs::read_dir(&repo)
        .expect("read repo")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".openapi.yaml.") || name.starts_with(".evidence.json."))
        .collect();
    assert!(leaked.is_empty(), "temp/backup files leaked: {leaked:?}");
}

#[test]
fn assemble_commit_failure_removes_newly_created_output_pair() {
    let (_dir, repo) = t43_axum_repo();
    let app = App::init(&repo).expect("init workspace");
    let openapi_path = repo.join(OPENAPI_FILENAME);
    let evidence_path = repo.join(EVIDENCE_FILENAME);
    assert!(!openapi_path.exists());
    assert!(!evidence_path.exists());

    crate::io::store::fail_next_commit();
    let err = app
        .assemble(false)
        .expect_err("injected commit failure must fail assembly");
    assert!(
        err.to_string().contains("injected commit failure"),
        "unexpected error: {err}"
    );
    assert!(
        !openapi_path.exists(),
        "newly created openapi.yaml must be removed after failed commit"
    );
    assert!(
        !evidence_path.exists(),
        "newly created evidence.json must be removed after failed commit"
    );
    let leaked: Vec<String> = fs::read_dir(&repo)
        .expect("read repo")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".openapi.yaml.") || name.starts_with(".evidence.json."))
        .collect();
    assert!(leaked.is_empty(), "temp/backup files leaked: {leaked:?}");
}

#[test]
fn output_snapshot_capture_and_restore_distinguish_missing_and_report_errors() {
    let dir = tempdir().expect("tempdir");
    let out = dir.path();
    let openapi_path = out.join(OPENAPI_FILENAME);
    let evidence_path = out.join(EVIDENCE_FILENAME);

    let missing = OutputSnapshot::capture(&openapi_path, &evidence_path)
        .expect("missing outputs capture cleanly");
    assert!(matches!(missing.openapi, OutputSnapshotEntry::Missing));
    fs::write(&openapi_path, b"new-openapi").expect("write new openapi");
    fs::write(&evidence_path, b"new-evidence").expect("write new evidence");
    missing
        .restore(&openapi_path, &evidence_path)
        .expect("missing snapshot restore removes newly created pair");
    assert!(!openapi_path.exists());
    assert!(!evidence_path.exists());

    fs::write(&openapi_path, b"old-openapi").expect("write old openapi");
    let existing =
        OutputSnapshot::capture(&openapi_path, &evidence_path).expect("existing outputs capture");
    assert!(matches!(
        &existing.openapi,
        OutputSnapshotEntry::Existing(bytes) if bytes == b"old-openapi"
    ));
    fs::remove_file(&openapi_path).expect("remove old openapi");
    fs::create_dir(&openapi_path).expect("replace with directory blocker");
    let err = existing
        .restore(&openapi_path, &evidence_path)
        .expect_err("restore failure must be reported, not swallowed");
    assert!(
        err.contains(OPENAPI_FILENAME),
        "restore error should name the failing path: {err}"
    );

    let appended = AppError::Store(StoreError::InvalidValue(
        "injected commit failure".to_owned(),
    ))
    .with_appended_context("failed to restore previous output files: boom");
    assert!(appended.to_string().contains("injected commit failure"));
    assert!(appended.to_string().contains("boom"));
}

#[cfg(unix)]
#[test]
fn output_snapshot_capture_fails_on_unreadable_existing_output() {
    use std::os::unix::fs::symlink;

    let dir = tempdir().expect("tempdir");
    let out = dir.path();
    let openapi_path = out.join(OPENAPI_FILENAME);
    let loop_path = out.join("loop");
    symlink("loop", &openapi_path).expect("create symlink loop a");
    symlink(OPENAPI_FILENAME, &loop_path).expect("create symlink loop b");
    let err = OutputSnapshot::capture(&openapi_path, &out.join(EVIDENCE_FILENAME))
        .expect_err("unreadable existing output must fail capture");
    assert!(
        err.to_string()
            .contains("failed to inspect existing output"),
        "unexpected capture error: {err}"
    );
}

#[test]
fn assemble_apply_detects_a_response_captured_after_the_snapshot() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let _ = submit_t43_schema_and_route(&mut app);
    let plan = plan_assembly(app.store().expect("store"), &repo).expect("snapshot plan");
    let mut other = Store::open_workspace(&repo).expect("second connection");
    let mut apply = |captured: bool| {
        other
            .with_transaction(|tx| {
                if captured {
                    tx.put_captured_example(&CapturedExample {
                        pointer: "/paths/GET ~1api~1runs/responses/200".to_owned(),
                        step: "runs".to_owned(),
                        run: 1,
                        captured_at: "2026-01-01T00:00:00Z".to_owned(),
                        body_json: "[]".to_owned(),
                    })?;
                }
                apply_assembly_plan_tx(tx, &plan, "2026-01-01T00:00:00Z")
            })
            .expect("apply transaction")
    };
    assert_eq!(apply(false), ApplyAssemblyOutcome::Applied);
    assert_eq!(apply(true), ApplyAssemblyOutcome::Conflict);
}

#[test]
fn assemble_apply_detects_row_changed_between_snapshot_and_apply() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let _ = submit_t43_schema_and_route(&mut app);

    // Make the snapshot plan want to mutate the schema row (drop stale
    // seed), so an unchecked apply would overwrite the concurrent row.
    fs::write(
        repo.join("src/server.rs"),
        T43_AXUM_SOURCE.replace("pub seed: u64,", "pub seed: String,"),
    )
    .expect("mutate source");
    let plan = plan_assembly(app.store().expect("store"), &repo).expect("snapshot plan");
    assert!(
        plan.report.rows.iter().any(|outcome| outcome.changed),
        "snapshot plan should contain a pending row mutation"
    );

    // Commit a concurrent submit-like update through a separate
    // connection after the snapshot was computed.
    let mut other = Store::open_workspace(&repo).expect("second connection");
    let mut concurrent_row = other
        .get_verified_fragment("schema:RunSummary")
        .expect("get row")
        .expect("row exists");
    let mut evidence: FragmentEvidence =
        serde_json::from_str(&concurrent_row.evidence_json).expect("parse evidence");
    for record in &mut evidence.kept {
        if record.pointer == "/components/schemas/RunSummary" {
            record.evidence = "observed:5".to_owned();
        }
    }
    concurrent_row.evidence_json = serde_json::to_string(&evidence).expect("serialize");
    concurrent_row.updated_at = "2030-01-02T03:04:05Z".to_owned();
    other
        .upsert_verified_fragment(&concurrent_row)
        .expect("commit concurrent row update");

    let store_path = app.store().expect("store").path().to_path_buf();
    let mut writer = Store::open(&store_path).expect("open writer");
    let outcome = writer
        .with_transaction(|tx| apply_assembly_plan_tx(tx, &plan, "2026-01-01T00:00:00Z"))
        .expect("apply transaction");
    assert_eq!(outcome, ApplyAssemblyOutcome::Conflict);

    let stored = app
        .store()
        .expect("store")
        .get_verified_fragment("schema:RunSummary")
        .expect("get row")
        .expect("row exists");
    assert_eq!(
        stored.evidence_json, concurrent_row.evidence_json,
        "concurrent row update must not be overwritten by stale plan"
    );
    assert_eq!(stored.updated_at, "2030-01-02T03:04:05Z");
    assert_eq!(
        app.store().expect("store").count_drops().expect("drops"),
        0,
        "aborted apply must not append drops"
    );
}

#[test]
fn assemble_retries_when_submit_commits_during_planning() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let schema_batch = app
        .next(Some(TaskKind::Schema), 10)
        .expect("claim schema task");
    app.submit_fragment(
        &schema_batch.claim_id,
        &DraftFragment::Schema(t43_schema_fragment()),
    )
    .expect("submit schema");
    let route_batch = app
        .next(Some(TaskKind::Route), 10)
        .expect("claim route task");
    assert_eq!(route_batch.tasks[0].task_id, "route:GET /api/runs");
    let route_claim = route_batch.claim_id.clone();
    let route_fragment = DraftFragment::Route(Box::new(t43_full_route()));
    let repo_for_hook = repo.clone();
    set_after_assembly_plan_hook(move || {
        let mut submitter = App::open(&repo_for_hook).expect("open submit connection");
        let result = submitter
            .submit_fragment(&route_claim, &route_fragment)
            .expect("concurrent submit");
        assert_eq!(result.task_id, "route:GET /api/runs");
    });

    let assembled = app
        .assemble(false)
        .expect("assemble retries after concurrent submit");
    assert_eq!(assembled.schemas, 1);
    assert_eq!(assembled.routes, 1);
    assert!(
        assembled.yaml.contains("/api/runs"),
        "retry must emit the concurrently submitted route: {}",
        assembled.yaml
    );
    let stored = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/runs")
        .expect("get route row")
        .expect("concurrently submitted route row must be preserved");
    assert_eq!(stored.kept_element_count, 11);
}

#[test]
fn assemble_retries_when_probe_updates_commit_during_planning() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let _ = submit_t43_schema_and_route(&mut app);
    let server = crate::app::probe_tests::TestServer::start(|_| {
        (200, r#"{"id":"run-1","seed":7}"#.to_owned())
    });
    fs::write(
            repo.join("nasca.probe.toml"),
            format!(
                "base_url = \"{}\"\n[[steps]]\nname = \"get-runs\"\nmethod = \"GET\"\npath = \"/api/runs\"\n",
                server.base_url
            ),
        )
        .expect("write plan");
    let repo_for_hook = repo.clone();
    set_after_assembly_plan_hook(move || {
        let mut prober = App::open(&repo_for_hook).expect("open probe connection");
        let probed = prober
            .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
            .expect("concurrent probe");
        assert!(
            probed.updates_applied > 0,
            "probe must update stored evidence: {probed:?}"
        );
    });

    let assembled = app
        .assemble(false)
        .expect("assemble retries after concurrent probe update");
    assert_eq!(assembled.schemas, 1);
    assert_eq!(assembled.routes, 1);
    let stored = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/runs")
        .expect("get route row")
        .expect("route row exists");
    assert!(
        stored.evidence_json.contains("\"observed:1\""),
        "concurrent probe evidence update must be preserved: {}",
        stored.evidence_json
    );
    assert!(
        assembled.evidence_json.contains("\"observed:1\""),
        "retry assembly must emit the concurrently observed evidence: {}",
        assembled.evidence_json
    );
    let _ = server.finish();
}
