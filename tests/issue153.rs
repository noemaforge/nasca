//! Regression tests for issue #153: every git-reading command resolves the
//! workspace root against its repository once, the same way
//! (`formal/NascaProofs/RepoScope.lean`):
//!
//! - a root with its own repository reads it as before;
//! - a root that is a tracked subdirectory of a larger repository reads that
//!   repository's commits under its prefix, scans and diffs only its own
//!   subtree, and reports root-relative paths;
//! - a root inside a repository that does not track it (an ignored or
//!   untracked copy) never pins or reads that repository.
//!
//! Also covers the claims-summary accounting fix (`filtered`), the
//! source-only repository-wide symbol scan, and content-filter
//! neutralization for working-tree git reads.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

fn hermetic_git(command: &mut Command, ceiling: &Path) {
    let home = ceiling.join("git-home-does-not-exist");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", ceiling)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"));
}

struct Lab {
    dir: tempfile::TempDir,
    /// The monorepo: `svc/` is a tracked service, `copy/` an ignored copy.
    outer: PathBuf,
    /// A repository of its own, next to `outer`.
    own: PathBuf,
}

impl Lab {
    fn ceiling(&self) -> PathBuf {
        fs::canonicalize(self.dir.path()).expect("canonical tempdir")
    }

    fn git(&self, repo: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(repo)
            .args([
                "-c",
                "user.email=test@example.com",
                "-c",
                "user.name=Test",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .stdin(std::process::Stdio::null());
        hermetic_git(&mut command, &self.ceiling());
        let output = command.output().expect("spawn git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn commit_all(&self, repo: &Path, message: &str) -> String {
        self.git(repo, &["add", "-A"]);
        self.git(repo, &["commit", "-q", "-m", message]);
        self.git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
    }

    fn nasca(&self, cwd: &Path, args: &[&str]) -> Output {
        let mut command = Command::new(BIN);
        hermetic_git(&mut command, &self.ceiling());
        command
            .current_dir(cwd)
            .args(args)
            .output()
            .expect("spawn nasca")
    }

    fn claims(&self, name: &str, claims: &Value) -> PathBuf {
        let path = self.dir.path().join(name);
        fs::write(&path, serde_json::to_vec_pretty(claims).expect("claims")).expect("write");
        path
    }
}

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, content).expect("write");
}

const LIB_V1: &str = "pub fn handler() -> u32 {\n    helper()\n}\n";
const OTHER: &str = "pub fn helper() -> u32 {\n    7\n}\n";
const OUTER_LIB: &str = "pub fn outside_only() {}\n";

/// `outer/` (monorepo) with tracked `svc/` and ignored `copy/`, plus `own/`.
fn lab() -> Lab {
    let dir = tempdir().expect("tempdir");
    let outer = dir.path().join("outer");
    let own = dir.path().join("own");
    write(
        &outer,
        "README.md",
        "Call `podium` and `outside_only` here.\n",
    );
    write(&outer, "src/lib.rs", OUTER_LIB);
    write(&outer, "svc/src/lib.rs", LIB_V1);
    write(&outer, "svc/src/other.rs", OTHER);
    write(&outer, ".gitignore", "copy/\n");
    write(&outer, "copy/src/lib.rs", LIB_V1);
    write(&own, "src/lib.rs", LIB_V1);
    let lab = Lab { dir, outer, own };
    lab.git(&lab.outer, &["init", "-q"]);
    lab.commit_all(&lab.outer, "outer initial");
    lab.git(&lab.own, &["init", "-q"]);
    lab.commit_all(&lab.own, "own initial");
    lab
}

fn assert_exit(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn stderr_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "stderr is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

#[test]
fn init_pins_own_repo_tracked_subdir_and_never_an_untracked_copy() {
    let lab = lab();
    let own_head = lab.git(&lab.own, &["rev-parse", "HEAD"]).trim().to_owned();
    let outer_head = lab
        .git(&lab.outer, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    let own = stdout_json(&lab.nasca(&lab.own, &["init", "--json"]));
    assert_eq!(own["git_commit"], own_head, "{own}");
    assert_eq!(own["git_location"]["kind"], "top_level", "{own}");

    let svc = lab.outer.join("svc");
    let service = stdout_json(&lab.nasca(&svc, &["init", "--json"]));
    assert_eq!(service["git_commit"], outer_head, "{service}");
    assert_eq!(service["git_location"]["kind"], "subdirectory", "{service}");
    assert_eq!(service["git_location"]["prefix"], "svc/", "{service}");

    // The ignored copy: git run from it reports the outer HEAD, but the
    // outer repository tracks nothing there, so nothing is pinned.
    let copy = lab.outer.join("copy");
    let output = lab.nasca(&copy, &["init", "--json"]);
    assert_exit(&output, 0);
    let untracked = stdout_json(&output);
    assert_eq!(untracked["git_commit"], "", "{untracked}");
    assert_eq!(untracked["current_commit"], "", "{untracked}");
    assert_eq!(untracked["git_location"]["kind"], "ignored", "{untracked}");
    assert_eq!(untracked["git_location"]["prefix"], "copy/", "{untracked}");

    // Human mode warns on stderr.
    let human = lab.nasca(&copy, &["init"]);
    assert_exit(&human, 0);
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(stderr.contains("tracks nothing under copy"), "{stderr}");

    // A copy that is neither ignored nor added is unindexed: nothing is
    // pinned either.
    let loose = lab.outer.join("loose");
    write(&loose, "src/lib.rs", LIB_V1);
    let loose_init = stdout_json(&lab.nasca(&loose, &["init", "--json"]));
    assert_eq!(loose_init["git_commit"], "", "{loose_init}");
    assert_eq!(loose_init["git_location"]["kind"], "unindexed");
}

#[test]
fn verify_citations_reads_subdirectory_claims_under_the_prefix() {
    let lab = lab();
    let svc = lab.outer.join("svc");
    let claims = lab.claims(
        "subdir-claims.json",
        &json!([
            {
                "id": "snippet",
                "file": "src/lib.rs",
                "start_line": 1,
                "end_line": 1,
                "snippet": "pub fn handler() -> u32 {"
            },
            {
                "id": "symbols",
                "file": "src/lib.rs",
                "start_line": 1,
                "end_line": 1,
                "symbols": ["handler", "helper", "outside_only", "podium"]
            }
        ]),
    );
    let output = lab.nasca(
        &svc,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ],
    );
    assert_exit(&output, 1);
    let report = stdout_json(&output);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results[0]["valid"], true, "{report}");
    assert_eq!(results[0]["file"], "src/lib.rs");
    let symbols = results[1]["symbols"].as_array().expect("symbols");
    assert_eq!(symbols[0]["outcome"], "in_span", "{report}");
    assert_eq!(symbols[1]["outcome"], "elsewhere_in_file", "{report}");
    // `outside_only` is defined in the monorepo's top-level `src/lib.rs`,
    // outside the service: a subdirectory scan never reports it.
    assert_eq!(symbols[2]["outcome"], "absent", "{report}");
    // `podium` appears only in prose (README.md), which never counts.
    assert_eq!(symbols[3]["outcome"], "absent", "{report}");
}

#[test]
fn verify_citations_symbol_elsewhere_in_subdirectory_is_root_relative() {
    let lab = lab();
    let svc = lab.outer.join("svc");
    let claims = lab.claims(
        "elsewhere.json",
        &json!([{
            "id": "elsewhere",
            "file": "src/lib.rs",
            "start_line": 1,
            "end_line": 1,
            "symbols": ["seven"]
        }]),
    );
    write(
        &svc,
        "src/other.rs",
        "pub fn helper() -> u32 {\n    seven()\n}\n",
    );
    write(&lab.outer, "src/seven.rs", "pub fn seven() {}\n");
    lab.commit_all(&lab.outer, "seven");
    let output = lab.nasca(
        &svc,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ],
    );
    assert_exit(&output, 1);
    let symbol = &stdout_json(&output)["results"][0]["symbols"][0];
    assert_eq!(symbol["outcome"], "elsewhere_in_repo", "{symbol}");
    assert_eq!(symbol["file"], "src/other.rs", "{symbol}");
    assert_eq!(symbol["line"], 2, "{symbol}");
}

#[test]
fn verify_citations_relocates_across_files_inside_the_subdirectory() {
    let lab = lab();
    let svc = lab.outer.join("svc");
    let base = lab
        .git(&lab.outer, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    lab.git(&lab.outer, &["mv", "svc/src/lib.rs", "svc/src/api.rs"]);
    // A copy of the snippet outside the service must never be a candidate.
    write(&lab.outer, "src/copied.rs", LIB_V1);
    let head = lab.commit_all(&lab.outer, "rename inside service");
    let claims = lab.claims(
        "relocate.json",
        &json!([{
            "id": "moved",
            "file": "src/lib.rs",
            "start_line": 1,
            "end_line": 1,
            "snippet": "pub fn handler() -> u32 {"
        }]),
    );
    let output = lab.nasca(
        &svc,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            &head,
            "--relocate-across-files",
            "--from",
            &base,
            "--json",
        ],
    );
    assert_exit(&output, 1);
    let result = &stdout_json(&output)["results"][0];
    assert_eq!(result["reason"], "fileMissing", "{result}");
    assert_eq!(
        result["relocation"]["candidates"],
        json!([{"file": "src/api.rs", "start_line": 1, "end_line": 1, "found_by": "rename"}]),
        "{result}"
    );
    assert_eq!(result["relocation"]["total"], 1, "{result}");
}

#[test]
fn commit_reading_commands_refuse_an_untracked_copy() {
    let lab = lab();
    let copy = lab.outer.join("copy");
    let claims = lab.claims(
        "copy-claims.json",
        &json!([{
            "id": "c",
            "file": "src/lib.rs",
            "start_line": 1,
            "end_line": 1,
            "snippet": "pub fn handler() -> u32 {"
        }]),
    );
    let verify = lab.nasca(
        &copy,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ],
    );
    assert_exit(&verify, 2);
    assert_eq!(stderr_json(&verify)["error"]["code"], "repo_root_untracked");

    let changed = lab.nasca(
        &copy,
        &[
            "citations",
            "--claims",
            path_str(&claims),
            "--changed",
            "HEAD..HEAD",
            "--json",
        ],
    );
    assert_exit(&changed, 2);
    assert_eq!(
        stderr_json(&changed)["error"]["code"],
        "repo_root_untracked"
    );

    // A file query without revisions needs no git and still works.
    let file_query = lab.nasca(
        &copy,
        &[
            "citations",
            "--claims",
            path_str(&claims),
            "--file",
            "src/lib.rs",
            "--json",
        ],
    );
    assert_exit(&file_query, 0);

    let changes = lab.nasca(
        &copy,
        &[
            "changes",
            "--from",
            "HEAD",
            "--spec",
            "openapi.yaml",
            "--json",
        ],
    );
    assert_exit(&changes, 1);
    assert_eq!(
        stderr_json(&changes)["error"]["code"],
        "repo_root_untracked"
    );

    let init = lab.nasca(&copy, &["init", "--json"]);
    assert_exit(&init, 0);
    let doctor = stdout_json(&lab.nasca(&copy, &["doctor", "--json"]));
    let repository = doctor["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["id"] == "git.repository")
        .expect("git.repository check");
    assert_eq!(repository["status"], "warn", "{doctor}");
    assert!(
        repository["message"]
            .as_str()
            .is_some_and(|message| message.contains("tracks nothing under copy")),
        "{doctor}"
    );
    let refresh = lab.nasca(&copy, &["refresh", "--since", "HEAD", "--json"]);
    assert_exit(&refresh, 1);
    assert_eq!(
        stderr_json(&refresh)["error"]["code"],
        "repo_root_untracked"
    );
}

#[test]
fn citations_changed_from_a_subdirectory_finds_direct_hits() {
    let lab = lab();
    let svc = lab.outer.join("svc");
    let base = lab
        .git(&lab.outer, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    write(
        &svc,
        "src/lib.rs",
        "pub fn handler() -> u32 {\n    helper() + 1\n}\n",
    );
    // Same relative path outside the service: must not be reported.
    write(
        &lab.outer,
        "src/lib.rs",
        "pub fn outside_only() { changed() }\n",
    );
    let head = lab.commit_all(&lab.outer, "edit");
    let claims = lab.claims(
        "changed.json",
        &json!([
            {
                "id": "hit",
                "file": "src/lib.rs",
                "start_line": 2,
                "end_line": 2,
                "snippet": "    helper()"
            },
            {
                "id": "quiet",
                "file": "src/other.rs",
                "start_line": 1,
                "end_line": 1,
                "snippet": "pub fn helper() -> u32 {"
            }
        ]),
    );
    let range = format!("{base}..{head}");
    let output = lab.nasca(
        &svc,
        &[
            "citations",
            "--claims",
            path_str(&claims),
            "--changed",
            &range,
            "--json",
        ],
    );
    assert_exit(&output, 0);
    let report = stdout_json(&output);
    assert_eq!(report["summary"]["direct"], 1, "{report}");
    assert_eq!(report["summary"]["unchanged"], 1, "{report}");
    assert_eq!(report["summary"]["filtered"], 0, "{report}");
    let result = &report["results"][0];
    assert_eq!(result["id"], "hit");
    assert_eq!(result["reason"], "changed");
    assert_eq!(
        result["changed_ranges"][0]["file"], "src/lib.rs",
        "{report}"
    );
}

#[test]
fn citations_summary_counts_filtered_claims_separately() {
    let lab = lab();
    // The considered claim's file must exist at the base: a claim about a
    // file that is new at the head is `not_found` (issue #176).
    write(&lab.own, "src/other.rs", "pub fn other() {}\n");
    let base = lab.commit_all(&lab.own, "other");
    write(
        &lab.own,
        "src/lib.rs",
        "pub fn handler() -> u32 {\n    helper() + 1\n}\n",
    );
    let head = lab.commit_all(&lab.own, "edit");
    let claims = lab.claims(
        "summary.json",
        &json!([
            {"id": "changed-but-filtered", "file": "src/lib.rs", "start_line": 2, "end_line": 2, "snippet": "    helper()"},
            {"id": "considered", "file": "src/other.rs", "start_line": 1, "end_line": 1, "snippet": "pub fn other() {}"},
            {"id": "filtered", "file": "src/lib.rs", "start_line": 1, "end_line": 1, "snippet": "pub fn handler() -> u32 {"}
        ]),
    );
    let range = format!("{base}..{head}");
    let changed = stdout_json(&lab.nasca(
        &lab.own,
        &[
            "citations",
            "--claims",
            path_str(&claims),
            "--changed",
            &range,
            "--file",
            "src/other.rs",
            "--json",
        ],
    ));
    let summary = &changed["summary"];
    assert_eq!(summary["checked"], 3, "{changed}");
    assert_eq!(summary["filtered"], 2, "{changed}");
    assert_eq!(summary["unchanged"], 1, "{changed}");
    assert_eq!(summary["matched"], 0, "{changed}");
    assert_eq!(summary["not_comparable"], 0, "{changed}");

    let file = stdout_json(&lab.nasca(
        &lab.own,
        &[
            "citations",
            "--claims",
            path_str(&claims),
            "--file",
            "src/lib.rs",
            "--lines",
            "2-2",
            "--json",
        ],
    ));
    let summary = &file["summary"];
    assert_eq!(summary["checked"], 3, "{file}");
    assert_eq!(summary["matched"], 1, "{file}");
    assert_eq!(summary["filtered"], 2, "{file}");
    assert_eq!(summary["unchanged"], 0, "{file}");
}

#[test]
fn readme_prose_never_answers_a_repo_wide_symbol_scan() {
    let lab = lab();
    write(&lab.own, "README.md", "The podium handles everything.\n");
    write(&lab.own, "docs/notes.txt", "podium\n");
    write(&lab.own, "Makefile", "podium:\n\techo podium\n");
    lab.commit_all(&lab.own, "docs");
    let claims = lab.claims(
        "prose.json",
        &json!([{
            "id": "prose",
            "file": "src/lib.rs",
            "start_line": 1,
            "end_line": 1,
            "symbols": ["podium"]
        }]),
    );
    let output = lab.nasca(
        &lab.own,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ],
    );
    assert_exit(&output, 1);
    let symbol = &stdout_json(&output)["results"][0]["symbols"][0];
    assert_eq!(symbol["outcome"], "absent", "{symbol}");

    // A real definition in a source file is still found, with and without
    // the combined relocation scan.
    write(&lab.own, "src/podium.py", "def podium():\n    return 1\n");
    lab.commit_all(&lab.own, "define");
    for extra in [&[][..], &["--relocate-across-files"][..]] {
        let mut args = vec![
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ];
        args.extend_from_slice(extra);
        let output = lab.nasca(&lab.own, &args);
        let symbol = &stdout_json(&output)["results"][0]["symbols"][0];
        assert_eq!(symbol["outcome"], "elsewhere_in_repo", "{symbol}");
        assert_eq!(symbol["file"], "src/podium.py", "{symbol}");
    }
}

#[test]
fn changes_reads_committed_spec_under_the_subdirectory() {
    let lab = lab();
    let svc = lab.outer.join("svc");
    let spec = "openapi: 3.1.0\ninfo:\n  title: t\n  version: '1'\npaths: {}\n";
    write(&svc, "openapi.yaml", spec);
    let base = lab.commit_all(&lab.outer, "spec");
    let spec2 = "openapi: 3.1.0\ninfo:\n  title: t\n  version: '1'\npaths:\n  /x:\n    get:\n      responses:\n        '200':\n          description: ok\n";
    write(&svc, "openapi.yaml", spec2);
    let head = lab.commit_all(&lab.outer, "spec 2");
    let output = lab.nasca(
        &svc,
        &[
            "changes",
            "--from",
            &base,
            "--to",
            &head,
            "--spec",
            "openapi.yaml",
            "--json",
        ],
    );
    assert_exit(&output, 0);
    let report = stdout_json(&output);
    assert_eq!(report["sides"]["from"]["paths"], 0, "{report}");
    assert_eq!(report["sides"]["to"]["paths"], 1, "{report}");
    assert_eq!(report["summary"]["operations_added"], 1, "{report}");
}

#[cfg(unix)]
#[test]
fn working_tree_reads_never_run_repository_clean_filters() {
    let lab = lab();
    let marker = lab.dir.path().join("filter-ran");
    write(&lab.own, ".gitattributes", "*.rs filter=evil\n");
    lab.commit_all(&lab.own, "attributes");
    lab.git(
        &lab.own,
        &[
            "config",
            "filter.evil.clean",
            &format!("touch {} && cat", marker.display()),
        ],
    );
    let init = lab.nasca(&lab.own, &["init", "--json"]);
    assert_exit(&init, 0);
    // A stat-dirty, content-changed file makes `git diff`/`git status` run
    // the clean filter unless it is neutralized.
    write(&lab.own, "src/lib.rs", "pub fn changed() {}\n");
    let refresh = lab.nasca(&lab.own, &["refresh", "--dry-run", "--json"]);
    assert_exit(&refresh, 0);
    let spec = lab.nasca(
        &lab.own,
        &[
            "changes",
            "--from",
            "HEAD",
            "--spec",
            "openapi.yaml",
            "--json",
        ],
    );
    let _ = spec;
    let doctor = lab.nasca(&lab.own, &["doctor", "--json"]);
    let _ = doctor;
    assert!(
        !marker.exists(),
        "a repository-configured clean filter ran during a Nasca git read"
    );
}
