//! End-to-end tests for issue #85: assemble output location, foreign-output
//! overwrite protection, metadata flags persisted in `meta`, and servers.

use crate::harness::{nasca_command, parse_stderr_json, parse_stdout_json, repo_str, write_repo};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use tempfile::tempdir;

fn cargo_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[(
        "Cargo.toml",
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    )])
}

fn run_args<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    nasca_command().args(args).output().expect("spawn nasca")
}

fn assert_exit_code(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "unexpected exit code; stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init(repo: &Path) -> Value {
    parse_stdout_json(&run_args(["init", repo_str(repo), "--json"]))
}

#[test]
fn issue85_foreign_outputs_are_refused_unless_forced() {
    let (_dir, repo) = cargo_repo();
    init(&repo);
    let openapi_path = repo.join("openapi.yaml");
    let evidence_path = repo.join("evidence.json");
    let foreign_openapi =
        "openapi: \"3.1.0\"\ninfo:\n  title: Hand-written\n  version: 1.0.0\npaths: {}\n";
    let foreign_evidence = "{\"hand\":true}\n";
    fs::write(&openapi_path, foreign_openapi).expect("write foreign openapi");
    fs::write(&evidence_path, foreign_evidence).expect("write foreign evidence");

    let refused = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&refused, 1);
    assert!(refused.stdout.is_empty());
    let error = parse_stderr_json(&refused);
    assert_eq!(error["error"]["code"], "foreign_output", "{error}");
    let message = error["error"]["message"].as_str().expect("message");
    assert!(message.contains("--force"), "{message}");
    assert_eq!(
        fs::read_to_string(&openapi_path).expect("foreign openapi untouched"),
        foreign_openapi
    );
    assert_eq!(
        fs::read_to_string(&evidence_path).expect("foreign evidence untouched"),
        foreign_evidence
    );

    // --force overwrites the foreign pair and records hashes.
    let forced = run_args(["assemble", "--repo", repo_str(&repo), "--force", "--json"]);
    let forced_result = parse_stdout_json(&forced);
    assert_eq!(forced_result["title"], "fixture");
    assert!(openapi_path.is_file());
    assert!(evidence_path.is_file());
    assert_ne!(
        fs::read_to_string(&openapi_path).expect("overwritten openapi"),
        foreign_openapi
    );
    assert_ne!(
        fs::read_to_string(&evidence_path).expect("overwritten evidence"),
        foreign_evidence
    );

    // Nasca-written outputs are overwritten freely on later runs without force.
    let rewritten = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    let rewritten_result = parse_stdout_json(&rewritten);
    assert_eq!(rewritten_result["title"], "fixture");

    // A hand edit after Nasca wrote the file makes it foreign again.
    fs::write(&openapi_path, "hand-edited\n").expect("tamper openapi");
    let refused_again = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&refused_again, 1);
    let error = parse_stderr_json(&refused_again);
    assert_eq!(error["error"]["code"], "foreign_output", "{error}");
    assert_eq!(
        fs::read_to_string(&openapi_path).expect("tampered openapi untouched"),
        "hand-edited\n"
    );
}

#[test]
fn issue85_out_dir_creates_missing_directory_and_accepts_absolute_paths() {
    let (_dir, repo) = cargo_repo();
    init(&repo);

    let out = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--out",
        "nested/spec",
        "--title",
        "Out API",
        "--json",
    ]);
    let result = parse_stdout_json(&out);
    let canonical_repo = fs::canonicalize(&repo).expect("canonicalize repo");
    let openapi_path = PathBuf::from(result["openapi_path"].as_str().expect("openapi_path"));
    let evidence_path = PathBuf::from(result["evidence_path"].as_str().expect("evidence_path"));
    assert_eq!(
        openapi_path,
        canonical_repo.join("nested/spec/openapi.yaml")
    );
    assert_eq!(
        evidence_path,
        canonical_repo.join("nested/spec/evidence.json")
    );
    assert!(openapi_path.is_file());
    assert!(evidence_path.is_file());
    assert!(!canonical_repo.join("openapi.yaml").exists());
    assert!(!canonical_repo.join("evidence.json").exists());
    let yaml = result["yaml"].as_str().expect("yaml");
    assert!(yaml.contains("title: \"Out API\""), "{yaml}");

    // Absolute --out is accepted anywhere by the CLI.
    let external = tempdir().expect("external tempdir");
    let abs_out = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--out",
        external.path().to_str().expect("external path"),
        "--json",
    ]);
    let abs_result = parse_stdout_json(&abs_out);
    let abs_openapi = external.path().join("openapi.yaml");
    assert!(abs_openapi.is_file());
    assert_eq!(
        PathBuf::from(abs_result["openapi_path"].as_str().expect("openapi_path")),
        fs::canonicalize(external.path())
            .expect("canonicalize external")
            .join("openapi.yaml")
    );

    // A foreign file in the --out directory is subject to the same guard.
    let foreign_out = tempdir().expect("foreign out");
    fs::write(foreign_out.path().join("openapi.yaml"), "foreign\n").expect("foreign file");
    let refused = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--out",
        foreign_out.path().to_str().expect("foreign path"),
        "--json",
    ]);
    assert_exit_code(&refused, 1);
    let error = parse_stderr_json(&refused);
    assert_eq!(error["error"]["code"], "foreign_output", "{error}");
    assert_eq!(
        fs::read_to_string(foreign_out.path().join("openapi.yaml")).expect("unchanged"),
        "foreign\n"
    );
}

#[test]
fn issue85_metadata_flags_persist_reuse_check_and_are_overridden() {
    let (_dir, repo) = cargo_repo();
    init(&repo);

    let first = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--title",
        "Widgets API",
        "--api-version",
        "2.3.4",
        "--server",
        "https://api.example.com",
        "--server",
        "http://localhost:8080",
        "--json",
    ]);
    let first = parse_stdout_json(&first);
    assert_eq!(first["title"], "Widgets API");
    assert_eq!(first["api_version"], "2.3.4");
    assert_eq!(
        first["servers"],
        serde_json::json!(["https://api.example.com", "http://localhost:8080"])
    );
    let yaml = first["yaml"].as_str().expect("yaml");
    assert!(yaml.contains("title: \"Widgets API\""), "{yaml}");
    assert!(yaml.contains("version: \"2.3.4\""), "{yaml}");
    assert!(
        yaml.contains(
            "servers:\n  - url: \"https://api.example.com\"\n  - url: \"http://localhost:8080\"\n"
        ),
        "{yaml}"
    );

    let app = nasca::app::App::open(&repo).expect("open workspace");
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("meta row");
    assert_eq!(meta.spec_title.as_deref(), Some("Widgets API"));
    assert_eq!(meta.spec_version.as_deref(), Some("2.3.4"));
    let stored_servers: Vec<String> =
        serde_json::from_str(meta.servers_json.as_deref().expect("servers_json"))
            .expect("servers json");
    assert_eq!(
        stored_servers,
        vec![
            "https://api.example.com".to_owned(),
            "http://localhost:8080".to_owned()
        ]
    );
    let emitted = meta
        .emitted_outputs_json
        .as_deref()
        .expect("emitted outputs recorded");
    assert!(emitted.contains("openapi_sha256"), "{emitted}");
    assert!(emitted.contains("evidence_sha256"), "{emitted}");

    // Without flags, the persisted title/version/servers are reused.
    let reused = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    let reused = parse_stdout_json(&reused);
    let yaml = reused["yaml"].as_str().expect("yaml");
    assert!(yaml.contains("title: \"Widgets API\""), "{yaml}");
    assert!(yaml.contains("version: \"2.3.4\""), "{yaml}");
    assert!(yaml.contains("https://api.example.com"), "{yaml}");
    assert!(yaml.contains("http://localhost:8080"), "{yaml}");

    // CLI flags override persisted values and persist the new ones.
    let overridden = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--title",
        "Other API",
        "--api-version",
        "9.9.9",
        "--server",
        "https://override.example",
        "--json",
    ]);
    let overridden = parse_stdout_json(&overridden);
    assert_eq!(overridden["title"], "Other API");
    assert_eq!(overridden["api_version"], "9.9.9");
    assert_eq!(
        overridden["servers"],
        serde_json::json!(["https://override.example"])
    );
    let yaml = overridden["yaml"].as_str().expect("yaml");
    assert!(yaml.contains("title: \"Other API\""), "{yaml}");
    assert!(yaml.contains("version: \"9.9.9\""), "{yaml}");
    assert!(yaml.contains("https://override.example"), "{yaml}");
    assert!(!yaml.contains("https://api.example.com"), "{yaml}");

    // `check` assembling on demand reuses the persisted metadata.
    fs::remove_file(repo.join("openapi.yaml")).expect("remove openapi");
    fs::remove_file(repo.join("evidence.json")).expect("remove evidence");
    let missing_vimanam = repo.join("no-such-vimanam");
    let checked = run_args([
        "check",
        "--repo",
        repo_str(&repo),
        "--vimanam",
        missing_vimanam.to_str().expect("vimanam path"),
        "--json",
    ]);
    let checked = parse_stdout_json(&checked);
    assert_eq!(checked["status"]["state"], "degraded", "{checked}");
    let regenerated = fs::read_to_string(repo.join("openapi.yaml")).expect("openapi");
    assert!(
        regenerated.contains("title: \"Other API\""),
        "{regenerated}"
    );
    assert!(regenerated.contains("version: \"9.9.9\""), "{regenerated}");
    assert!(
        regenerated.contains("https://override.example"),
        "{regenerated}"
    );
}

#[test]
fn issue85_default_title_prefers_cargo_package_then_repo_directory() {
    let (_dir, cargo) = cargo_repo();
    init(&cargo);
    let result = parse_stdout_json(&run_args([
        "assemble",
        "--repo",
        repo_str(&cargo),
        "--json",
    ]));
    assert_eq!(result["title"], "fixture");
    assert!(
        result["yaml"]
            .as_str()
            .expect("yaml")
            .contains("title: \"fixture\"")
    );

    // No Cargo package: use the repository directory name.
    let (_dir2, plain) = write_repo(&[("src/lib.rs", "pub fn x() {}\n")]);
    init(&plain);
    let dir_name = plain
        .file_name()
        .and_then(|name| name.to_str())
        .expect("repo dir name");
    let result = parse_stdout_json(&run_args([
        "assemble",
        "--repo",
        repo_str(&plain),
        "--json",
    ]));
    assert_eq!(result["title"], dir_name);
    assert!(
        result["yaml"]
            .as_str()
            .expect("yaml")
            .contains(&format!("title: \"{dir_name}\""))
    );

    // Workspace-only Cargo.toml has no [package] name: use the directory name.
    let (_dir3, workspace) = write_repo(&[("Cargo.toml", "[workspace]\nmembers = []\n")]);
    init(&workspace);
    let workspace_name = workspace
        .file_name()
        .and_then(|name| name.to_str())
        .expect("workspace dir name");
    let result = parse_stdout_json(&run_args([
        "assemble",
        "--repo",
        repo_str(&workspace),
        "--json",
    ]));
    assert_eq!(result["title"], workspace_name);
}

#[test]
fn issue85_invalid_server_url_is_rejected_and_api_version_accepts_strings() {
    let (_dir, repo) = cargo_repo();
    init(&repo);

    for invalid in [
        "ftp://example.com",
        "/relative",
        "not-a-url",
        "https://",
        "http://",
        "http:///",
        "http:///example.com",
        "https:///path",
        "http://\\example.com",
        " https://api.example.com",
        "https://api.example.com ",
        "https://api.example.com\t/v1",
        "https://api.example.com\n",
        "https://api.example.com/v1\r",
        "https://api.example.com/\u{0007}v1",
    ] {
        let output = run_args([
            "assemble",
            "--repo",
            repo_str(&repo),
            "--server",
            invalid,
            "--json",
        ]);
        assert_exit_code(&output, 1);
        let error = parse_stderr_json(&output);
        assert_eq!(error["error"]["code"], "invalid_server_url", "{error}");
        assert!(!repo.join("openapi.yaml").exists());
        assert!(!repo.join("evidence.json").exists());
    }

    let output = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--server",
        "https://api.example.com/v1",
        "--api-version",
        "release candidate 1",
        "--json",
    ]);
    let result = parse_stdout_json(&output);
    assert_eq!(result["api_version"], "release candidate 1");
    assert_eq!(
        result["servers"],
        serde_json::json!(["https://api.example.com/v1"])
    );
    let yaml = result["yaml"].as_str().expect("yaml");
    assert!(yaml.contains("version: \"release candidate 1\""), "{yaml}");
    assert!(
        yaml.contains("url: \"https://api.example.com/v1\""),
        "{yaml}"
    );
}

#[test]
fn issue85_blank_title_and_api_version_are_rejected_by_cli_and_mcp() {
    let (_dir, repo) = cargo_repo();
    init(&repo);

    for (flag, value, field) in [
        ("--title", "", "title"),
        ("--title", "   ", "title"),
        ("--title", "\t\n", "title"),
        ("--api-version", "", "api_version"),
        ("--api-version", " \t ", "api_version"),
    ] {
        let output = run_args(["assemble", "--repo", repo_str(&repo), flag, value, "--json"]);
        assert_exit_code(&output, 1);
        assert!(output.stdout.is_empty());
        let error = parse_stderr_json(&output);
        assert_eq!(error["error"]["code"], "invalid_arguments", "{error}");
        let message = error["error"]["message"].as_str().expect("message");
        assert!(message.contains(field), "{field}: {message}");
        assert!(message.contains("blank"), "{field}: {message}");
        assert!(!repo.join("openapi.yaml").exists());
        assert!(!repo.join("evidence.json").exists());
    }

    let app = nasca::app::App::open(&repo).expect("open workspace");
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("meta row");
    assert_eq!(meta.spec_title, None);
    assert_eq!(meta.spec_version, None);

    for (args, field) in [
        (
            nasca::mcp::tools::AssembleArgs {
                title: Some(String::new()),
                ..nasca::mcp::tools::AssembleArgs::default()
            },
            "title",
        ),
        (
            nasca::mcp::tools::AssembleArgs {
                title: Some("   ".to_owned()),
                ..nasca::mcp::tools::AssembleArgs::default()
            },
            "title",
        ),
        (
            nasca::mcp::tools::AssembleArgs {
                api_version: Some(String::new()),
                ..nasca::mcp::tools::AssembleArgs::default()
            },
            "api_version",
        ),
        (
            nasca::mcp::tools::AssembleArgs {
                api_version: Some("\t".to_owned()),
                ..nasca::mcp::tools::AssembleArgs::default()
            },
            "api_version",
        ),
    ] {
        let err = nasca::mcp::tools::run_assemble(&repo, &args)
            .expect_err("blank metadata must be rejected over MCP");
        assert_eq!(err.code, "invalid_arguments");
        assert!(err.message.contains(field), "{}", err.message);
        assert!(err.message.contains("blank"), "{}", err.message);
        assert!(!repo.join("openapi.yaml").exists());
        assert!(!repo.join("evidence.json").exists());
    }
}

#[cfg(unix)]
#[test]
fn issue85_mcp_out_rejects_escaping_symlink() {
    use std::os::unix::fs::symlink;

    let (_dir, repo) = cargo_repo();
    init(&repo);
    let outside = tempdir().expect("outside dir");
    symlink(outside.path(), repo.join("escape-link")).expect("create escaping symlink");

    for out in ["escape-link", "escape-link/nested"] {
        let err = nasca::mcp::tools::run_assemble(
            &repo,
            &nasca::mcp::tools::AssembleArgs {
                out: Some(out.to_owned()),
                ..nasca::mcp::tools::AssembleArgs::default()
            },
        )
        .expect_err("escaping symlink out must be rejected");
        assert_eq!(err.code, "invalid_arguments", "{out}: {}", err.message);
        assert!(
            !outside.path().join("openapi.yaml").exists(),
            "no output may escape through symlink"
        );
        assert!(
            !outside.path().join("evidence.json").exists(),
            "no output may escape through symlink"
        );
        assert!(!outside.path().join("nested").exists());
    }
}

#[test]
fn issue85_non_regular_output_blocker_fails_and_rolls_back() {
    let (_dir, repo) = cargo_repo();
    init(&repo);

    // A directory blocking openapi.yaml is left in place, with no evidence
    // sidecar or temp files created.
    let openapi_path = repo.join("openapi.yaml");
    fs::create_dir(&openapi_path).expect("blocker dir");
    let output = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&output, 1);
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "io_error", "{error}");
    assert!(openapi_path.is_dir(), "blocker directory must remain");
    assert!(!repo.join("evidence.json").exists());
    assert_no_assemble_temp_files(&repo);

    // A directory blocking evidence.json rolls back the newly placed openapi
    // file and restores the previous Nasca-written openapi file.
    fs::remove_dir(&openapi_path).expect("remove blocker");
    let first = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    parse_stdout_json(&first);
    let previous_openapi = fs::read(&openapi_path).expect("read previous openapi");
    let evidence_path = repo.join("evidence.json");
    fs::remove_file(&evidence_path).expect("remove evidence file");
    fs::create_dir(&evidence_path).expect("evidence blocker dir");
    let blocked = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&blocked, 1);
    let error = parse_stderr_json(&blocked);
    assert_eq!(error["error"]["code"], "io_error", "{error}");
    assert_eq!(
        fs::read(&openapi_path).expect("openapi restored"),
        previous_openapi,
        "previous openapi output must be restored when evidence rename fails"
    );
    assert!(evidence_path.is_dir(), "evidence blocker must remain");
    assert_no_assemble_temp_files(&repo);
}

fn assert_no_assemble_temp_files(dir: &Path) {
    for entry in fs::read_dir(dir).expect("read dir") {
        let name = entry
            .expect("dir entry")
            .file_name()
            .to_string_lossy()
            .into_owned();
        assert!(
            !name.starts_with(".openapi.yaml.") && !name.starts_with(".evidence.json."),
            "leftover temp/backup file: {name}"
        );
    }
}

#[test]
fn issue85_out_existing_regular_file_is_rejected_without_mutation() {
    let (_dir, repo) = cargo_repo();
    init(&repo);
    let not_a_dir = repo.join("not-a-dir");
    fs::write(&not_a_dir, "keep me\n").expect("write regular file");

    let output = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--out",
        "not-a-dir",
        "--json",
    ]);
    assert_exit_code(&output, 1);
    assert!(output.stdout.is_empty());
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "io_error", "{error}");
    assert_eq!(
        fs::read_to_string(&not_a_dir).expect("read blocker file"),
        "keep me\n"
    );
    assert!(!repo.join("openapi.yaml").exists());
    assert!(!repo.join("evidence.json").exists());

    let app = nasca::app::App::open(&repo).expect("open workspace");
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("meta row");
    assert_eq!(meta.spec_title, None);
    assert_eq!(meta.emitted_outputs_json, None);
}

#[test]
fn issue85_mutated_evidence_json_is_refused_until_forced() {
    let (_dir, repo) = cargo_repo();
    init(&repo);
    let first = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--title",
        "Evidence Guard API",
        "--json",
    ]);
    parse_stdout_json(&first);
    let openapi_path = repo.join("openapi.yaml");
    let evidence_path = repo.join("evidence.json");
    let original_openapi = fs::read_to_string(&openapi_path).expect("original openapi");
    let tampered = "{\"tampered\":true}\n";
    fs::write(&evidence_path, tampered).expect("tamper evidence");

    let refused = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&refused, 1);
    let error = parse_stderr_json(&refused);
    assert_eq!(error["error"]["code"], "foreign_output", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .expect("message")
            .contains("evidence.json"),
        "{error}"
    );
    assert_eq!(
        fs::read_to_string(&evidence_path).expect("tampered evidence untouched"),
        tampered
    );
    assert_eq!(
        fs::read_to_string(&openapi_path).expect("openapi untouched"),
        original_openapi
    );

    // --force overwrites the tampered evidence and records a fresh hash.
    let forced = run_args(["assemble", "--repo", repo_str(&repo), "--force", "--json"]);
    parse_stdout_json(&forced);
    let rewritten = fs::read_to_string(&evidence_path).expect("rewritten evidence");
    assert_ne!(rewritten, tampered);
    assert!(rewritten.contains("\"openapi\""), "{rewritten}");
    let after_force = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    parse_stdout_json(&after_force);
}

#[test]
fn issue85_reinit_preserves_persisted_assembly_metadata() {
    let (_dir, repo) = cargo_repo();
    init(&repo);
    let set = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--title",
        "Persisted API",
        "--api-version",
        "3.2.1",
        "--server",
        "https://persisted.example.com",
        "--json",
    ]);
    parse_stdout_json(&set);
    let app = nasca::app::App::open(&repo).expect("open workspace");
    let before = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("meta row");
    assert_eq!(before.spec_title.as_deref(), Some("Persisted API"));
    assert_eq!(before.spec_version.as_deref(), Some("3.2.1"));
    assert!(before.servers_json.is_some());
    assert!(before.emitted_outputs_json.is_some());

    let reinit = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&reinit);
    let app = nasca::app::App::open(&repo).expect("reopen workspace");
    let after = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("meta row");
    assert_eq!(after.spec_title, before.spec_title);
    assert_eq!(after.spec_version, before.spec_version);
    assert_eq!(after.servers_json, before.servers_json);
    assert_eq!(after.emitted_outputs_json, before.emitted_outputs_json);

    // A later flagless assemble still reuses the metadata and recognizes the
    // Nasca-written outputs (no foreign_output error).
    let reused = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    let reused = parse_stdout_json(&reused);
    assert_eq!(reused["title"], "Persisted API");
    assert_eq!(reused["api_version"], "3.2.1");
    assert_eq!(
        reused["servers"],
        serde_json::json!(["https://persisted.example.com"])
    );
}
