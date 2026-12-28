//! End-to-end reproduction tests for issue #84: citation re-verification on
//! assemble, verification provenance, observed resets, and init drift.

use std::ffi::OsStr;
use std::fs;

use serde_json::{Value, json};
use tempfile::tempdir;

use super::helpers::*;

#[test]
fn issue84_touched_optimization_rename_and_delete_detect_stale() {
    if !git_available() {
        eprintln!("skipping issue84 touched rename/delete test: git is not available");
        return;
    }
    for mode in ["rename", "delete"] {
        let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
        let (_dir, repo, old_sha) = init_source_repo(source, &[]);
        nasca_json(&["init", repo_str(&repo), "--json"]);
        let declaration = find_citation(source, "src/server.rs", "pub struct RunSummary {");
        seed_schema_row(&repo, &old_sha, declaration, &[]);
        let clean = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        assert_eq!(
            clean["stale"].as_array().expect("stale").len(),
            0,
            "{mode}: {clean}"
        );

        if mode == "rename" {
            git(&repo, &["mv", "src/server.rs", "src/moved.rs"]);
            commit(&repo, "rename cited file");
        } else {
            git(&repo, &["rm", "-q", "src/server.rs"]);
            commit(&repo, "delete cited file");
        }
        let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        let stale = verified["stale"].as_array().expect("stale array");
        assert_eq!(stale.len(), 1, "{mode}: {verified}");
        assert_eq!(stale[0]["task_id"], "schema:RunSummary");
        assert_eq!(
            stale[0]["pointer"], "/components/schemas/RunSummary",
            "{mode}: {verified}"
        );
        assert_eq!(stale[0]["drop_reason"], "fileMissing", "{mode}: {verified}");
    }
}

#[test]
fn issue84_touched_optimization_skips_only_gate_verified_rows() {
    if !git_available() {
        eprintln!("skipping issue84 gate-verified skip test: git is not available");
        return;
    }
    let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
    let (_dir, repo, old_sha) = init_source_repo(source, &[]);
    nasca_json(&["init", repo_str(&repo), "--json"]);
    // The stored citation does not match the (unchanged) file: only a
    // re-verification can notice.
    let bad_declaration = json!({
        "file": "src/server.rs",
        "start_line": 1,
        "end_line": 1,
        "snippet": "pub struct Missing {",
    });
    seed_schema_row(&repo, &old_sha, bad_declaration, &[]);

    // Control: a legacy record without `gate_verified` is re-verified in full
    // even though every cited file is tracked and unchanged.
    let legacy = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(
        legacy["stale"].as_array().expect("stale array").len(),
        1,
        "{legacy}"
    );

    // With recorded gate passage the unchanged-file shortcut applies: the row
    // is skipped, so the stale stored snippet is not reported.
    mark_seeded_row_gate_verified(&repo);
    let skipped = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(
        skipped["stale"].as_array().map_or(0, Vec::len),
        0,
        "{skipped}"
    );
    assert_eq!(skipped["checked_elements"], 1, "{skipped}");
    assert_eq!(skipped["valid_elements"], 1, "{skipped}");

    // Touching the cited file disables the shortcut and the stale citation is
    // reported again, proving the skip above came from the optimization.
    fs::write(
        repo.join("src/server.rs"),
        "pub struct RunSummary {\n    pub id: u64,\n}\n",
    )
    .expect("touch source");
    let touched = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    let stale = touched["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1, "{touched}");
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{touched}");
}

#[test]
fn issue84_touched_optimization_untracked_create_and_delete_fail_closed() {
    if !git_available() {
        eprintln!("skipping issue84 touched untracked test: git is not available");
        return;
    }
    // Ignored untracked cited file: first created/valid, then mutated. The
    // file is absent from the base tree so the optimization must not trust
    // `git diff` / non-ignored untracked listings to skip it.
    {
        let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
        let (_dir, repo, old_sha) =
            init_source_repo(source, &[(".gitignore", "src/generated.rs\n")]);
        nasca_json(&["init", repo_str(&repo), "--json"]);
        let untracked = "pub struct RunSummary {\n}\n";
        fs::write(repo.join("src/generated.rs"), untracked).expect("write untracked file");
        let declaration = find_citation(untracked, "src/generated.rs", "pub struct RunSummary {");
        seed_schema_row(&repo, &old_sha, declaration, &[]);
        let clean = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        assert_eq!(
            clean["stale"].as_array().expect("stale").len(),
            0,
            "{clean}"
        );

        fs::write(repo.join("src/generated.rs"), "pub struct Changed {\n}\n")
            .expect("mutate untracked file");
        let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        let stale = verified["stale"].as_array().expect("stale array");
        assert_eq!(stale.len(), 1, "{verified}");
        assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{verified}");
    }

    // Untracked cited file deleted before any commit: must not be skipped.
    {
        let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
        let (_dir, repo, old_sha) = init_source_repo(source, &[]);
        nasca_json(&["init", repo_str(&repo), "--json"]);
        let untracked = "pub struct RunSummary {\n}\n";
        fs::write(repo.join("src/generated.rs"), untracked).expect("write untracked file");
        let declaration = find_citation(untracked, "src/generated.rs", "pub struct RunSummary {");
        seed_schema_row(&repo, &old_sha, declaration, &[]);
        let clean = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        assert_eq!(
            clean["stale"].as_array().expect("stale").len(),
            0,
            "{clean}"
        );

        fs::remove_file(repo.join("src/generated.rs")).expect("delete untracked file");
        let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
        let stale = verified["stale"].as_array().expect("stale array");
        assert_eq!(stale.len(), 1, "{verified}");
        assert_eq!(stale[0]["drop_reason"], "fileMissing", "{verified}");
    }
}

#[test]
fn issue84_legacy_empty_verified_commit_verifies_in_full() {
    let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
    let (_dir, repo, _old_sha) = if git_available() {
        init_source_repo(source, &[])
    } else {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path().to_path_buf();
        fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
        fs::create_dir_all(repo.join("src")).expect("mkdir src");
        fs::write(repo.join("src/server.rs"), source).expect("write source");
        (dir, repo, String::new())
    };
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    if git_available() {
        assert_eq!(init["git_commit"], init["current_commit"]);
    }
    // Stored row has empty verified_commit (legacy/migrated) and a citation
    // that no longer matches the unchanged file. It must verify in full
    // rather than falling back to meta.git_commit and skipping the file.
    let bad_declaration = json!({
        "file": "src/server.rs",
        "start_line": 1,
        "end_line": 1,
        "snippet": "pub struct Missing {",
    });
    seed_schema_row(&repo, "", bad_declaration, &[]);
    let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    let stale = verified["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1, "{verified}");
    assert_eq!(
        stale[0]["pointer"], "/components/schemas/RunSummary",
        "{verified}"
    );
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{verified}");
}

#[test]
fn issue84_ambiguous_duplicate_snippet_relocation_fails_closed() {
    if !git_available() {
        eprintln!("skipping issue84 ambiguous relocation test: git is not available");
        return;
    }
    const V1: &str = "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}\n// gap\npub struct Other {\n    pub id: String,\n}\n";
    const V2: &str = "// preamble\npub struct Other {\n    pub id: String,\n}\n// gap\npub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}\n";
    let (_dir, repo, old_sha) = init_source_repo(V1, &[]);
    nasca_json(&["init", repo_str(&repo), "--json"]);
    let declaration = json!({
        "file": "src/server.rs",
        "start_line": 1,
        "end_line": 1,
        "snippet": "pub struct RunSummary {",
    });
    let id_pointer = "/components/schemas/RunSummary/properties/id";
    let decl_pointer = "/components/schemas/RunSummary";
    let id_citation = json!({
        "file": "src/server.rs",
        "start_line": 2,
        "end_line": 2,
        "snippet": "    pub id: String,",
    });
    seed_schema_row(
        &repo,
        &old_sha,
        declaration,
        &[("id", id_citation, "observed:2")],
    );
    fs::write(repo.join("src/server.rs"), V2).expect("rewrite source");
    commit(
        &repo,
        "reorder structs so duplicate id is nearer original line",
    );

    let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    let stale = verified["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1, "{verified}");
    assert_eq!(stale[0]["pointer"], id_pointer, "{verified}");
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{verified}");
    assert_eq!(
        verified["observed_resets"]
            .as_array()
            .expect("resets")
            .len(),
        0,
        "ambiguous duplicate must not relocate/reset: {verified}"
    );

    let assembled = nasca_json(&["assemble", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(assembled["stale"][0]["pointer"], id_pointer, "{assembled}");
    let sidecar: Value =
        serde_json::from_str(assembled["evidence_json"].as_str().expect("evidence json"))
            .expect("parse sidecar");
    let elements = sidecar["elements"].as_object().expect("elements");
    assert_eq!(elements[decl_pointer]["citation"]["start_line"], 6);
    assert!(
        !elements.contains_key(id_pointer),
        "ambiguous id must be dropped, not relocated: {sidecar}"
    );
    for entry in elements.values() {
        assert_ne!(
            entry["citation"]["start_line"], 3,
            "must never relocate to Other.id at line 3: {sidecar}"
        );
    }
    {
        use nasca::app::App;
        let app = App::open(&repo).expect("open");
        let store = app.store().expect("store");
        let row = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        let evidence: Value = serde_json::from_str(&row.evidence_json).expect("evidence");
        let kept = evidence["kept"].as_array().expect("kept");
        assert_eq!(kept.len(), 1, "{evidence}");
        assert_eq!(kept[0]["pointer"], decl_pointer);
        assert_eq!(kept[0]["citation"]["start_line"], 6);
        assert!(!row.evidence_json.contains("observed:2"));
        let drops = store.list_drops().expect("drops");
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].pointer, id_pointer);
    }
}

#[test]
fn issue84_concurrent_assemble_serializes_mutations() {
    use std::sync::{Arc, Barrier};

    if !git_available() {
        eprintln!("skipping issue84 concurrent assemble test: git is not available");
        return;
    }
    let (_dir, repo, old_sha) = init_source_repo(AXUM_SOURCE, &[]);
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    assert_eq!(init["git_commit"], old_sha);
    let discover = nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(discover["schemas_enqueued"], 1);
    let batch = nasca_json(&[
        "next",
        "--repo",
        repo_str(&repo),
        "--kind",
        "schema",
        "--json",
    ]);
    let claim_id = batch["claim_id"].as_str().expect("claim id");
    let submitted = submit_fragment(&repo, claim_id, &schema_fragment(AXUM_SOURCE));
    assert_eq!(submitted["kept"], 3);

    let changed = format!(
        "// preamble line 1\n// preamble line 2\n{}",
        AXUM_SOURCE.replace("pub seed: u64,", "pub seed: String,")
    );
    fs::write(repo.join("src/server.rs"), changed).expect("write changed source");
    commit(&repo, "stale source for concurrent assemble");

    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let repo = repo.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            use nasca::app::App;
            barrier.wait();
            let app = App::open(&repo).expect("open workspace");
            app.assemble(false)
        }));
    }
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| {
            handle
                .join()
                .expect("join assemble thread")
                .expect("assemble")
        })
        .collect();
    assert_eq!(results.len(), 2);
    let stale_total: usize = results.iter().map(|result| result.stale.len()).sum();
    assert_eq!(stale_total, 1, "expected one serialized stale detection");
    for result in &results {
        assert!(
            !result.yaml.contains("seed"),
            "stale element leaked into assembled YAML: {}",
            result.yaml
        );
        assert!(
            result
                .stale
                .iter()
                .all(|stale| stale.pointer.ends_with("/properties/seed"))
        );
    }
    use nasca::app::App;
    let app = App::open(&repo).expect("open");
    let store = app.store().expect("store");
    let drops = store.list_drops().expect("list drops");
    assert_eq!(
        drops.len(),
        1,
        "concurrent assemble duplicated drops: {drops:?}"
    );
    assert!(
        drops[0].pointer.ends_with("/properties/seed"),
        "{:?}",
        drops[0]
    );
    let task = store
        .get_task("requeue:RunSummary")
        .expect("get requeue")
        .expect("requeue task");
    assert_eq!(task.kind, nasca::io::store::TaskKind::Requeue);
}

#[test]
fn issue84_assemble_output_failure_rolls_back_verification_mutations() {
    if !git_available() {
        eprintln!("skipping issue84 output rollback test: git is not available");
        return;
    }
    let (_dir, repo, old_sha) = init_source_repo(AXUM_SOURCE, &[]);
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    assert_eq!(init["git_commit"], old_sha);
    let discover = nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(discover["schemas_enqueued"], 1);
    let batch = nasca_json(&[
        "next",
        "--repo",
        repo_str(&repo),
        "--kind",
        "schema",
        "--json",
    ]);
    let submitted = submit_fragment(
        &repo,
        batch["claim_id"].as_str().expect("claim id"),
        &schema_fragment(AXUM_SOURCE),
    );
    assert_eq!(submitted["kept"], 3);

    let initial = nasca_json(&["assemble", "--repo", repo_str(&repo), "--json"]);
    let old_openapi = initial["yaml"].as_str().expect("initial yaml").to_owned();
    assert_eq!(
        fs::read_to_string(repo.join("openapi.yaml")).expect("openapi file"),
        old_openapi
    );

    let changed = format!(
        "// preamble line 1\n// preamble line 2\n{}",
        AXUM_SOURCE.replace("pub seed: u64,", "pub seed: String,")
    );
    fs::write(repo.join("src/server.rs"), changed).expect("write stale source");
    commit(&repo, "stale source before failed assemble");

    let evidence_path = repo.join("evidence.json");
    fs::remove_file(&evidence_path).expect("remove old evidence");
    fs::create_dir(&evidence_path).expect("block evidence with directory");
    let failed = nasca(&["assemble", "--repo", repo_str(&repo), "--json"]);
    assert!(
        !failed.status.success(),
        "assembly must fail on blocked output"
    );
    let error: Value = serde_json::from_slice(&failed.stderr).expect("error json");
    assert_eq!(error["error"]["code"], "io_error", "{error}");
    assert_eq!(
        fs::read_to_string(repo.join("openapi.yaml")).expect("restored openapi"),
        old_openapi,
        "previous openapi.yaml must be restored on output failure"
    );

    // The stale verification mutation was rolled back with the transaction.
    {
        use nasca::app::App;
        let app = App::open(&repo).expect("open");
        let store = app.store().expect("store");
        let row = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        let evidence: Value = serde_json::from_str(&row.evidence_json).expect("evidence");
        let kept = evidence["kept"].as_array().expect("kept");
        assert_eq!(kept.len(), 3, "failed assemble must not mutate the row");
        assert!(
            kept.iter().any(|record| record["pointer"]
                .as_str()
                .is_some_and(|pointer| pointer.ends_with("/properties/seed"))),
            "{evidence}"
        );
        assert_eq!(store.count_drops().expect("drops"), 0);
        assert!(
            store
                .get_task("requeue:RunSummary")
                .expect("get requeue")
                .is_none()
        );
    }

    fs::remove_dir(&evidence_path).expect("remove blocker");
    let assembled = nasca_json(&["assemble", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(assembled["stale"].as_array().expect("stale").len(), 1);
    {
        use nasca::app::App;
        let app = App::open(&repo).expect("open");
        let store = app.store().expect("store");
        assert_eq!(store.count_drops().expect("drops"), 1);
        let row = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        assert_eq!(row.kept_element_count, 2);
    }
}

#[test]
fn issue84_init_reports_drift_and_requires_repin() {
    if !git_available() {
        eprintln!("skipping issue84 init drift test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    git(repo, &["init", "-q"]);
    let old_sha = commit(repo, "initial");

    let first = nasca_json(&["init", repo_str(repo), "--json"]);
    assert_eq!(first["git_commit"], old_sha);
    assert_eq!(first["drifted"], false);

    fs::write(repo.join("src/server.rs"), "pub fn build() {}\n").expect("write change");
    let new_sha = commit(repo, "second");

    // Second init reports drift and keeps the old pin.
    let drifted = nasca_json(&["init", repo_str(repo), "--json"]);
    assert_eq!(drifted["git_commit"], old_sha);
    assert_eq!(drifted["previous_commit"], old_sha);
    assert_eq!(drifted["current_commit"], new_sha);
    assert_eq!(drifted["drifted"], true);
    assert_eq!(drifted["repinned"], false);
    {
        use nasca::app::App;
        let app = App::open(repo).expect("open");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("row");
        assert_eq!(meta.git_commit, old_sha);
    }

    // Human init warns and keeps the old pin.
    let human = nasca(&["init", "--repo", repo_str(repo)]);
    assert!(human.status.success());
    let stdout = String::from_utf8_lossy(&human.stdout);
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(stdout.contains("drift:"), "{stdout}");
    assert!(stderr.contains("--repin"), "{stderr}");

    // Explicit --repin accepts the new SHA.
    let repinned = nasca_json(&["init", "--repin", repo_str(repo), "--json"]);
    assert_eq!(repinned["git_commit"], new_sha);
    assert_eq!(repinned["previous_commit"], old_sha);
    assert_eq!(repinned["current_commit"], new_sha);
    assert_eq!(repinned["drifted"], true);
    assert_eq!(repinned["repinned"], true);
    {
        use nasca::app::App;
        let app = App::open(repo).expect("open");
        let meta = app
            .store()
            .expect("store")
            .get_meta()
            .expect("meta")
            .expect("row");
        assert_eq!(meta.git_commit, new_sha);
    }
    let stable = nasca_json(&["init", repo_str(repo), "--json"]);
    assert_eq!(stable["git_commit"], new_sha);
    assert_eq!(stable["drifted"], false);
}

#[test]
fn issue84_touched_optimization_falls_back_for_nested_repo_root() {
    if !git_available() {
        eprintln!("skipping issue84 nested-root test: git is not available");
        return;
    }
    let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
    let dir = tempdir().expect("tempdir");
    let top = dir.path();
    let service = top.join("service");
    fs::create_dir_all(service.join("src")).expect("mkdir service src");
    fs::write(service.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::write(service.join("src/server.rs"), source).expect("write source");
    git(top, &["init", "-q"]);
    let old_sha = commit(top, "initial nested fixture");
    nasca_json(&["init", repo_str(&service), "--json"]);

    let bad_declaration = json!({
        "file": "src/server.rs",
        "start_line": 1,
        "end_line": 1,
        "snippet": "pub struct Missing {",
    });
    seed_schema_row(&service, &old_sha, bad_declaration, &[]);

    // The service root is not the git work-tree top level, so the touched-file
    // optimization must decline to skip and full re-verification must detect
    // the stale citation in the unchanged nested file.
    let verified = nasca_json(&["verify", "--repo", repo_str(&service), "--json"]);
    let stale = verified["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1, "{verified}");
    assert_eq!(stale[0]["task_id"], "schema:RunSummary", "{verified}");
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{verified}");
}

#[test]
fn issue84_touched_optimization_falls_back_for_non_ancestor_verified_commit() {
    if !git_available() {
        eprintln!("skipping issue84 non-ancestor test: git is not available");
        return;
    }
    let source = "pub struct RunSummary {\n    pub id: String,\n}\n";
    let (_dir, repo, old_sha) = init_source_repo(source, &[]);
    nasca_json(&["init", repo_str(&repo), "--json"]);

    // Create a side branch commit whose tree still contains the cited file
    // unchanged, then move HEAD back to the original commit. The side commit
    // exists and tracks the file but is not an ancestor of HEAD.
    git(&repo, &["checkout", "-q", "-b", "side"]);
    fs::write(repo.join("extra.txt"), "side branch\n").expect("write extra");
    let side_sha = commit(&repo, "side branch commit");
    git(&repo, &["checkout", "-q", "--detach", &old_sha]);
    assert_ne!(side_sha, old_sha);

    let bad_declaration = json!({
        "file": "src/server.rs",
        "start_line": 1,
        "end_line": 1,
        "snippet": "pub struct Missing {",
    });
    seed_schema_row(&repo, &side_sha, bad_declaration, &[]);

    let verified = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    let stale = verified["stale"].as_array().expect("stale array");
    assert_eq!(stale.len(), 1, "{verified}");
    assert_eq!(stale[0]["task_id"], "schema:RunSummary", "{verified}");
    assert_eq!(stale[0]["drop_reason"], "snippetMismatch", "{verified}");
}

#[test]
fn parser_accepts_verify_strict_and_repin_flags() {
    use clap::Parser;
    use nasca::cli::{Cli, Command as CliCommand};

    let verify = Cli::try_parse_from(["nasca", "verify", "--json"]).expect("parse verify");
    assert!(verify.json);
    assert!(matches!(verify.command, CliCommand::Verify(_)));

    let assemble =
        Cli::try_parse_from(["nasca", "assemble", "--strict"]).expect("parse strict assemble");
    match assemble.command {
        CliCommand::Assemble(args) => {
            assert!(args.strict);
            assert!(!args.inline_evidence);
        }
        other => panic!("expected assemble, got {other:?}"),
    }
    let init = Cli::try_parse_from(["nasca", "init", "--repin"]).expect("parse repin init");
    match init.command {
        CliCommand::Init(args) => assert!(args.repin),
        other => panic!("expected init, got {other:?}"),
    }
}

// Keep OsStr import used on all platforms (helper signature compatibility).
#[allow(dead_code)]
fn _assert_os_str(_: &OsStr) {}
