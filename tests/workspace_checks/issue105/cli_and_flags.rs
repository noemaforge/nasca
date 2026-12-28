//! End-to-end tests for issue #105: `nasca refresh` incrementally reconciles
//! the workspace with source changes since a git ref.

use std::ffi::OsStr;
use std::fs;

use nasca::app::{App, RefreshOptions};
use nasca::io::store::{Task, TaskKind};
use tempfile::tempdir;

use super::helpers::*;

#[test]
fn issue105_invalid_since_ref_is_an_error() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    for bad in ["does-not-exist", ""] {
        let output = nasca(&[
            "refresh",
            "--repo",
            repo_str(&repo),
            "--since",
            bad,
            "--json",
        ]);
        assert!(!output.status.success(), "{bad:?} unexpectedly succeeded");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("invalid_git_ref"), "{bad:?}: {stderr}");
    }
}

#[test]
fn issue105_refresh_without_since_or_pin_needs_a_base() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    git(repo, &["init", "-q"]);
    commit(repo, "initial");
    // No `init`: no pin, so refresh has no base.
    let output = nasca(&["refresh", "--repo", repo_str(repo), "--json"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("refresh_base_missing"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Explicit --since works without a pin.
    let summary = refresh(repo, &["--since", "HEAD"]);
    assert_eq!(summary["pinned_commit"], "");
}

#[test]
fn issue105_dry_run_reports_without_mutating() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    let changed = AXUM_SOURCE.replace("pub id: String,", "pub id: u64,");
    fs::write(repo.join("src/server.rs"), &changed).expect("write change");
    let before_tasks = task_ids(&repo, TaskKind::Schema).len();
    let summary = refresh(&repo, &["--dry-run", "--repin"]);
    assert_eq!(summary["dry_run"], true);
    assert_eq!(summary["repinned"], false);
    assert!(summary["invalidated_citations"].as_u64().unwrap_or(0) > 0);
    assert!(!strings(&summary, "tasks_requeued").is_empty());
    // Nothing was written.
    let app = App::open(&repo).expect("open");
    assert!(
        app.store()
            .expect("store")
            .get_task("requeue:RunSummary")
            .expect("get")
            .is_none()
    );
    assert_eq!(app.store().expect("store").count_drops().expect("drops"), 0);
    assert_eq!(task_ids(&repo, TaskKind::Schema).len(), before_tasks);
    assert_eq!(pinned(&repo), sha);
}

#[test]
fn issue105_repin_moves_the_workspace_pin() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    // A comment-only change keeps discovery identical.
    let commented = format!("// {}\n{}", "note", AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &commented).expect("write change");
    let head = commit(&repo, "comment");
    let without = refresh(&repo, &[]);
    assert_eq!(without["repinned"], false);
    assert_eq!(pinned(&repo), sha);
    let with = refresh(&repo, &["--repin"]);
    assert_eq!(with["repinned"], true, "{with}");
    assert_eq!(with["head"], head);
    assert_eq!(pinned(&repo), head);
    // The next refresh diffs from the new pin: nothing changed.
    let after = refresh(&repo, &[]);
    assert_eq!(after["since"], head);
    assert!(strings(&after, "changed_files").is_empty(), "{after}");
}

#[test]
fn issue105_explicit_since_overrides_the_pin() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    let commented = format!("// note\n{}", AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &commented).expect("write change");
    let head = commit(&repo, "comment");
    let summary = refresh(&repo, &["--since", &head]);
    assert_eq!(summary["since"], head);
    assert_eq!(summary["pinned_commit"], sha);
    assert!(strings(&summary, "changed_files").is_empty(), "{summary}");
}

#[test]
fn issue105_nested_workspace_root_refreshes_with_root_relative_paths() {
    // Issue #153: a tracked subdirectory of a larger repository (a monorepo
    // service) refreshes against the enclosing repository's commits, sees
    // only its own subtree, and reports root-relative paths.
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let service = repo.join("service");
    fs::create_dir_all(service.join("src")).expect("mkdir service src");
    fs::write(service.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::write(service.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    fs::write(repo.join("README.md"), "top\n").expect("write readme");
    git(repo, &["init", "-q"]);
    let base = commit(repo, "initial");
    let init = nasca_json(&["init", repo_str(&service), "--json"]);
    assert_eq!(init["git_commit"], base, "{init}");
    assert_eq!(init["git_location"]["kind"], "subdirectory", "{init}");
    assert_eq!(init["git_location"]["prefix"], "service/", "{init}");
    fs::write(
        service.join("src/server.rs"),
        format!("// note\n{AXUM_SOURCE}"),
    )
    .expect("edit service source");
    fs::write(repo.join("README.md"), "changed\n").expect("edit readme");
    commit(repo, "edit");
    let summary = nasca_json(&["refresh", "--repo", repo_str(&service), "--json"]);
    assert_eq!(summary["since"], base, "{summary}");
    assert_eq!(
        strings(&summary, "changed_files"),
        vec!["src/server.rs".to_owned()],
        "{summary}"
    );
}

#[test]
fn issue105_json_shape_is_stable() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let summary = refresh(&repo, &[]);
    let object = summary.as_object().expect("summary object");
    for field in [
        "since",
        "since_commit",
        "head",
        "pinned_commit",
        "repinned",
        "dry_run",
        "changed_files",
        "new_routes",
        "removed_routes",
        "new_schemas",
        "removed_schemas",
        "changed_schemas",
        "invalidated_citations",
        "relocated_citations",
        "unaffected_operations",
        "tasks_requeued",
        "tasks_enqueued",
        "tasks_removed",
        "tasks_skipped_claimed",
        "stale_elements",
    ] {
        assert!(object.contains_key(field), "missing {field}: {summary}");
    }
}

#[test]
fn issue105_agent_registered_routes_are_not_retired() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    {
        let mut app = App::open(&repo).expect("open");
        let mut task = Task::pending("route:GET /manual", TaskKind::Route, "GET /manual");
        task.discovery_source = Some("agent_registered".to_owned());
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("seed agent route");
    }
    let summary = refresh(&repo, &[]);
    assert!(
        !strings(&summary, "tasks_removed").contains(&"route:GET /manual".to_owned()),
        "{summary}"
    );
    let app = App::open(&repo).expect("open");
    let task = app
        .store()
        .expect("store")
        .get_task("route:GET /manual")
        .expect("get")
        .expect("row");
    assert_eq!(task.status.as_str(), "pending");
}

#[test]
fn issue105_rename_and_delete_appear_in_changed_files() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    fs::write(repo.join("src/notes.txt"), "notes\n").expect("write notes");
    git(&repo, &["init", "-q"]);
    let sha = commit(&repo, "initial");
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    assert_eq!(init["git_commit"], sha);
    nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);

    // A rename lists both the deleted old path and the added new path.
    git(&repo, &["mv", "src/notes.txt", "src/notes-renamed.txt"]);
    let renamed = refresh(&repo, &[]);
    let files = strings(&renamed, "changed_files");
    assert!(files.contains(&"src/notes.txt".to_owned()), "{renamed}");
    assert!(
        files.contains(&"src/notes-renamed.txt".to_owned()),
        "{renamed}"
    );

    // A deletion relative to the pin is still in the change set.
    git(&repo, &["rm", "-q", "-f", "src/notes-renamed.txt"]);
    let deleted = refresh(&repo, &[]);
    assert!(
        strings(&deleted, "changed_files").contains(&"src/notes.txt".to_owned()),
        "{deleted}"
    );
}

#[test]
fn issue105_retirement_survives_requeue_submission() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let route = submit_route(
        &repo,
        AXUM_SOURCE,
        "/api/runs",
        "get_runs",
        "Json(RunSummary { id: \"run\"",
    );
    assert_eq!(route["task_status"], "done", "{route}");
    let removed = AXUM_SOURCE
        .replace("        .route(\"/api/runs\", get(get_runs))\n", "")
        .replace(
            "async fn get_runs() -> Json<RunSummary> {\n    Json(RunSummary { id: \"run\".to_owned() })\n}\n",
            "",
        );
    fs::write(repo.join("src/server.rs"), &removed).expect("write change");
    refresh(&repo, &[]);

    // An in-flight requeue row is cleaned up even when the canonical task is
    // already retired (the already-retired short circuit must not skip it).
    {
        let mut app = App::open(&repo).expect("open");
        app.store_mut()
            .expect("store")
            .enqueue_requeue_task(&Task::pending(
                "requeue:GET /api/runs",
                TaskKind::Requeue,
                "GET /api/runs",
            ))
            .expect("reopen requeue");
    }
    let second = refresh(&repo, &[]);
    assert!(
        strings(&second, "tasks_removed").is_empty(),
        "no new retirement: {second}"
    );
    let app = App::open(&repo).expect("open");
    assert_eq!(
        app.store()
            .expect("store")
            .get_task("requeue:GET /api/runs")
            .expect("get")
            .expect("row")
            .status
            .as_str(),
        "excluded"
    );
    drop(app);

    // Even a claimed requeue cannot resurrect the retired target.
    let mut app = App::open(&repo).expect("open");
    app.store_mut()
        .expect("store")
        .enqueue_requeue_task(&Task::pending(
            "requeue:GET /api/runs",
            TaskKind::Requeue,
            "GET /api/runs",
        ))
        .expect("reopen requeue");
    let claim_id = app
        .next(Some(TaskKind::Requeue), 1)
        .expect("claim requeue")
        .claim_id;
    drop(app);
    let output = submit_fragment_output(
        &repo,
        &claim_id,
        &route_fragment(
            AXUM_SOURCE,
            "/api/runs",
            "get_runs",
            "Json(RunSummary { id: \"run\"",
        ),
    );
    assert!(
        !output.status.success(),
        "retired target must refuse submit"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("task_retired"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn issue105_human_output_reports_counts() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let output = nasca(&["refresh", "--repo", repo_str(&repo)]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    for label in [
        "Files changed",
        "New routes",
        "Removed routes",
        "Changed schemas",
        "Invalidated citations",
        "Unaffected operations reused",
        "Tasks requiring agent review",
    ] {
        assert!(stdout.contains(label), "missing {label:?} in:\n{stdout}");
    }
}

#[test]
fn issue105_parser_accepts_refresh_flags() {
    use clap::Parser;

    use nasca::cli::commands::Cli;

    let cli = Cli::try_parse_from([
        "nasca",
        "refresh",
        "--since",
        "origin/main",
        "--include",
        "src/**",
        "--include-tests",
        "--schemas",
        "all",
        "--dry-run",
        "--repin",
    ])
    .expect("parse refresh");
    match cli.command {
        nasca::cli::commands::Command::Refresh(args) => {
            assert_eq!(args.since.as_deref(), Some("origin/main"));
            assert_eq!(args.include, ["src/**"]);
            assert!(args.include_tests);
            assert!(args.dry_run);
            assert!(args.repin);
        }
        other => panic!("expected refresh, got {other:?}"),
    }
}

#[test]
fn issue105_app_refresh_options_builder() {
    let options = RefreshOptions::new()
        .with_since("main")
        .with_includes(vec!["src/**".to_owned()])
        .with_include_tests(true)
        .with_schemas(nasca::adapters::SchemaSelection::All)
        .with_dry_run(true)
        .with_repin(true);
    assert_eq!(options.since.as_deref(), Some("main"));
    assert_eq!(options.includes, ["src/**"]);
    assert!(options.include_tests);
    assert!(options.dry_run);
    assert!(options.repin);
}

fn _assert_os_str(_: &OsStr) {}
