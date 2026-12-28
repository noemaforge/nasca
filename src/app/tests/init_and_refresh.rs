use super::helpers::*;
use super::*;

#[test]
fn init_preserves_assembly_metadata_committed_before_meta_transaction() {
    let (_dir, repo) = axum_repo();
    App::init(&repo).expect("initial init");
    let repo_for_hook = repo.clone();
    set_before_init_meta_tx_hook(move || {
        let app = App::open(&repo_for_hook).expect("open concurrent connection");
        let assembled = app
            .assemble_with_options(&AssembleOptions {
                title: Some("Concurrent API".to_owned()),
                api_version: Some("7.8.9".to_owned()),
                servers: vec!["https://concurrent.example.com".to_owned()],
                ..AssembleOptions::default()
            })
            .expect("concurrent assemble");
        assert_eq!(assembled.title, "Concurrent API");
    });

    let app = App::init(&repo).expect("re-init after concurrent assemble");
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("get meta")
        .expect("meta row");
    assert_eq!(meta.spec_title.as_deref(), Some("Concurrent API"));
    assert_eq!(meta.spec_version.as_deref(), Some("7.8.9"));
    assert_eq!(
        meta.servers_json.as_deref(),
        Some(r#"["https://concurrent.example.com"]"#)
    );
    assert!(
        meta.emitted_outputs_json
            .as_deref()
            .is_some_and(|raw| raw.contains("openapi_sha256")),
        "emitted output fingerprints must survive re-init: {:?}",
        meta.emitted_outputs_json
    );

    let reused = app
        .assemble_with_options(&AssembleOptions::default())
        .expect("assemble after re-init reuses metadata");
    assert_eq!(reused.title, "Concurrent API");
    assert_eq!(reused.api_version, "7.8.9");
    assert_eq!(
        reused.servers,
        vec!["https://concurrent.example.com".to_owned()]
    );
}

#[test]
fn init_pins_canonical_repo_adapters_and_metadata() {
    let (_dir, repo) = axum_repo();
    let app = App::init(&repo).expect("init workspace");
    let canonical = fs::canonicalize(&repo).expect("canonicalize repo");
    assert_eq!(app.repo_root(), Some(canonical.as_path()));
    assert!(canonical.join(".nasca").join("state.db").is_file());

    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("get meta")
        .expect("meta row");
    assert_eq!(meta.repo_path, canonical.to_string_lossy());
    assert_eq!(meta.git_commit, git_head(&canonical));
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&meta.adapters_json).expect("adapters json"),
        vec!["rust-axum".to_owned()]
    );
    assert!(
        meta.created_at.ends_with('Z') && meta.created_at.len() == 20,
        "unexpected timestamp {:?}",
        meta.created_at
    );
}

#[test]
fn refresh_retries_after_concurrent_meta_change() {
    let Some((_dir, repo)) = committed_git_repo() else {
        return;
    };
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    drop(app);
    let store_path = repo.join(".nasca/state.db");
    let hook_store_path = store_path.clone();
    let mut calls = 0usize;
    set_after_refresh_plan_hook(move || {
        calls += 1;
        if calls == 1 {
            let mut store = Store::open(&hook_store_path).expect("open store");
            let mut meta = store.get_meta().expect("meta").expect("row");
            meta.spec_title = Some("concurrent".to_owned());
            store.set_meta(&meta).expect("set meta");
        }
    });
    let app = App::open(&repo).expect("open");
    let summary = app
        .refresh(&RefreshOptions::new())
        .expect("refresh retries after one conflict");
    clear_after_refresh_plan_hook();
    assert!(
        summary
            .changed_files
            .iter()
            .all(|file| file.starts_with(".nasca/")),
        "{summary:?}"
    );
    let store = Store::open(&store_path).expect("open");
    assert_eq!(
        store
            .get_meta()
            .expect("meta")
            .expect("row")
            .spec_title
            .as_deref(),
        Some("concurrent")
    );
}

#[test]
fn refresh_gives_up_after_bounded_conflicts() {
    let Some((_dir, repo)) = committed_git_repo() else {
        return;
    };
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    drop(app);
    let store_path = repo.join(".nasca/state.db");
    let hook_store_path = store_path.clone();
    let mut calls = 0usize;
    set_after_refresh_plan_hook(move || {
        calls += 1;
        let mut store = Store::open(&hook_store_path).expect("open store");
        let mut meta = store.get_meta().expect("meta").expect("row");
        meta.spec_title = Some(format!("concurrent-{calls}"));
        store.set_meta(&meta).expect("set meta");
    });
    let app = App::open(&repo).expect("open");
    let err = app
        .refresh(&RefreshOptions::new())
        .expect_err("every attempt conflicts");
    clear_after_refresh_plan_hook();
    assert!(
        matches!(err, AppError::ConcurrentModification { attempts: 3, .. }),
        "{err:?}"
    );
}

#[test]
fn init_records_git_commit_when_git_is_available() {
    let Some((_dir, repo)) = committed_git_repo() else {
        return;
    };
    let expected = git_in(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
    assert_eq!(expected.len(), 40);

    let app = App::init(&repo).expect("init git repo");
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("get meta")
        .expect("meta row");
    assert_eq!(meta.git_commit, expected);
}

#[test]
fn init_never_runs_repository_configured_fsmonitor_or_hooks() {
    let Some((dir, repo)) = committed_git_repo() else {
        return;
    };
    // A hostile `.git/config`: an fsmonitor command and a hooks dir whose
    // hooks all write a marker file outside the repository.
    let marker = dir.path().join("repo-config-command-ran");
    let hooks = dir.path().join("hostile-hooks");
    fs::create_dir_all(&hooks).expect("hooks dir");
    let payload = format!("echo ran >> '{}'; false", marker.display());
    #[cfg(unix)]
    for hook in [
        "post-checkout",
        "pre-commit",
        "post-index-change",
        "fsmonitor-watchman",
    ] {
        use std::os::unix::fs::PermissionsExt;
        let path = hooks.join(hook);
        fs::write(&path, format!("#!/bin/sh\n{payload}\n")).expect("write hook");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod hook");
    }
    git_in(&repo, &["config", "core.fsmonitor", &payload]);
    git_in(
        &repo,
        &["config", "core.hooksPath", hooks.to_str().expect("utf8")],
    );

    // Control: an index-reading git command does run the fsmonitor
    // command, so the assertion below is meaningful on this git.
    let _ = try_git_in(&repo, &["status", "--porcelain"]);
    assert!(
        marker.exists(),
        "control: git status should have run the configured fsmonitor"
    );
    fs::remove_file(&marker).expect("reset marker");

    // `nasca init` = App::init (records HEAD) + the exclude step.
    App::init(&repo).expect("init");
    assert!(matches!(
        exclude_workspace_from_git(&repo),
        GitExcludeStatus::Added { .. }
    ));
    assert_eq!(
        exclude_workspace_from_git(&repo),
        GitExcludeStatus::AlreadyIgnored
    );
    assert!(
        !marker.exists(),
        "nasca init ran a repository-configured command: {}",
        fs::read_to_string(&marker).unwrap_or_default()
    );
    // The exclude was still written.
    assert_eq!(count_pattern_lines(&repo.join(".git/info/exclude")), 1);
}

#[test]
fn init_is_idempotent_and_preserves_tasks_and_fragments() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let batch = app.next(Some(TaskKind::Schema), 1).expect("claim schema");
    let claimed_task_id = batch.tasks[0].task_id.clone();
    let claim_id = batch.claim_id.clone();

    let schema_claim = &batch.tasks[0];
    let schema_fragment = DraftFragment::Schema(SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: schema_claim
            .source_spans
            .declaration_span
            .clone()
            .expect("declaration span"),
        description: None,
        properties: BTreeMap::new(),
    });
    let row = verified_fragment_from_draft(&schema_fragment, "{}", 1, "2026-01-01T00:00:00Z")
        .expect("verified fragment row");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&row)
        .expect("upsert fragment");

    let first_meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("row");
    let task_count = app.store().expect("store").count_tasks().expect("count");
    let fragment_count = app
        .store()
        .expect("store")
        .count_verified_fragments()
        .expect("fragment count");

    let app = App::init(&repo).expect("re-init workspace");
    let second_meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("row");
    assert_eq!(second_meta.created_at, first_meta.created_at);
    assert_eq!(second_meta.repo_path, first_meta.repo_path);
    assert_eq!(
        app.store().expect("store").count_tasks().expect("count"),
        task_count
    );
    assert_eq!(
        app.store()
            .expect("store")
            .count_verified_fragments()
            .expect("fragment count"),
        fragment_count
    );
    let task = app
        .store()
        .expect("store")
        .get_task(&claimed_task_id)
        .expect("get task")
        .expect("task row");
    assert_eq!(task.status, TaskStatus::Claimed);
    assert_eq!(task.claim_id.as_deref(), Some(claim_id.as_str()));
    assert!(
        app.store()
            .expect("store")
            .get_verified_fragment("schema:RunSummary")
            .expect("get fragment")
            .is_some()
    );
}

#[test]
fn init_leaves_git_commit_empty_for_non_git_repo() {
    let (_dir, repo) = axum_repo();
    let app = App::init(&repo).expect("init workspace");
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("meta row");
    assert_eq!(meta.git_commit, "");
}

#[test]
fn unopened_workspace_is_rejected_before_adapter_discovery() {
    let (_dir, repo) = axum_repo();
    let mut app = App::new(&repo);
    let err = app.discover(&[]).expect_err("workspace not open");
    assert!(matches!(err, AppError::WorkspaceNotOpen { .. }));
    let err = app.next(None, 1).expect_err("workspace not open");
    assert!(matches!(err, AppError::WorkspaceNotOpen { .. }));
}
