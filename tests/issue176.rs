//! Citation checks that say when they did not look:
//!
//! - issue #176: a claim that does not exist at the base of `--changed` is
//!   `not_found`, never `unchanged`;
//! - issue #177: a repository search reports the files it skipped;
//! - issue #178: the reversed range, for claims about the newer commit.
//!
//! The rules are in `formal/NascaProofs/ClaimScan.lean`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

struct Lab {
    dir: tempfile::TempDir,
}

impl Lab {
    fn new() -> Self {
        Self {
            dir: tempdir().expect("tempdir"),
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.ceiling().join(rel)
    }

    fn ceiling(&self) -> PathBuf {
        fs::canonicalize(self.dir.path()).expect("canonical tempdir")
    }

    /// Global git config used by both the lab's git and Nasca's git.
    fn global_config(&self) -> PathBuf {
        self.ceiling().join("global.gitconfig")
    }

    fn hermetic(&self, command: &mut Command) {
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                command.env_remove(key);
            }
        }
        let home = self.ceiling().join("home-does-not-exist");
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.global_config())
            .env("GIT_CEILING_DIRECTORIES", self.ceiling())
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"));
    }

    fn git(&self, repo: &Path, args: &[&str]) -> String {
        let output = self.git_output(repo, args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn git_output(&self, repo: &Path, args: &[&str]) -> Output {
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
                "-c",
                "init.defaultBranch=main",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .stdin(std::process::Stdio::null());
        self.hermetic(&mut command);
        command.output().expect("spawn git")
    }

    fn commit_all(&self, repo: &Path, message: &str) -> String {
        self.git(repo, &["add", "-A"]);
        self.git(repo, &["commit", "-q", "-m", message]);
        self.git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
    }

    fn nasca(&self, cwd: &Path, args: &[&str]) -> Output {
        let mut command = Command::new(BIN);
        self.hermetic(&mut command);
        command
            .current_dir(cwd)
            .args(args)
            .output()
            .expect("spawn nasca")
    }

    fn claims(&self, name: &str, claims: &Value) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, serde_json::to_vec_pretty(claims).expect("claims")).expect("write");
        path
    }
}

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, content).expect("write");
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

fn json_of(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "{err}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn repo(lab: &Lab) -> PathBuf {
    let repo = lab.path("repo");
    fs::create_dir_all(&repo).expect("mkdir");
    lab.git(&repo, &["init", "-q"]);
    repo
}

fn cite(id: &str, file: &str, start: u32, end: u32) -> Value {
    json!({"id": id, "file": file, "start_line": start, "end_line": end, "snippet": "x"})
}

fn changed(lab: &Lab, repo: &Path, claims: &Value, range: &str, extra: &[&str]) -> Value {
    let claims = lab.claims("claims.json", claims);
    let mut args = vec![
        "citations",
        "--claims",
        claims.to_str().expect("utf8"),
        "--changed",
        range,
        "--json",
    ];
    args.extend(extra);
    let output = lab.nasca(repo, &args);
    assert_exit(&output, 0);
    let report = json_of(&output);
    let count = |key: &str| report["summary"][key].as_u64().expect("count");
    assert_eq!(
        count("checked"),
        count("matched")
            + count("not_comparable")
            + count("not_found")
            + count("unchanged")
            + count("filtered"),
        "{report}"
    );
    report
}

fn result<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["results"]
        .as_array()
        .expect("results")
        .iter()
        .find(|result| result["id"] == id)
        .unwrap_or_else(|| panic!("no result {id}: {report}"))
}

// Issue #176

#[test]
fn a_claim_that_is_not_at_the_base_is_never_unchanged() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "src/app.py", "one\ntwo\nthree\n");
    write(&repo, "src/same.py", "one\ntwo");
    write(&repo, "src/empty.py", "");
    write(&repo, "src/gone.py", "deleted\n");
    let base = lab.commit_all(&repo, "a");
    write(&repo, "src/app.py", "one\nTWO\nthree\nfour\n");
    write(&repo, "src/new.py", "one\n");
    fs::remove_file(repo.join("src/gone.py")).expect("remove");
    let head = lab.commit_all(&repo, "b");

    let mut other_rev = cite("other-rev", "src/nowhere.py", 1, 1);
    other_rev["rev"] = json!(head);
    let claims = json!([
        cite("full-path", "src/app.py", 2, 2),
        cite("short-path", "app.py", 2, 2),
        cite("past-end", "src/app.py", 900, 901),
        cite("ends-past-end", "src/app.py", 2, 4),
        cite("only-at-b", "src/new.py", 1, 1),
        cite("directory", "src", 1, 1),
        cite("empty", "src/empty.py", 1, 1),
        cite("gone", "src/gone.py", 1, 1),
        cite("gone-past-end", "src/gone.py", 2, 2),
        cite("last-line", "src/same.py", 2, 2),
        cite("after-last-line", "src/same.py", 3, 3),
        other_rev,
    ]);
    let report = changed(&lab, &repo, &claims, &format!("{base}..{head}"), &[]);

    for (id, reason) in [
        ("short-path", "fileMissing"),
        ("past-end", "rangeInvalid"),
        ("ends-past-end", "rangeInvalid"),
        ("only-at-b", "fileMissing"),
        ("directory", "fileMissing"),
        ("empty", "rangeInvalid"),
        ("gone-past-end", "rangeInvalid"),
        ("after-last-line", "rangeInvalid"),
    ] {
        let result = result(&report, id);
        assert_eq!(result["status"], "not_found", "{result}");
        assert_eq!(result["reason"], reason, "{result}");
        assert_eq!(result["direct"], false, "{result}");
        assert_eq!(result["comparable"], true, "{result}");
        assert!(result["detail"].is_string(), "{result}");
    }
    assert!(
        result(&report, "directory")["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("directory"))
    );
    assert_eq!(result(&report, "full-path")["reason"], "changed");
    assert_eq!(result(&report, "gone")["reason"], "removed");
    assert_eq!(result(&report, "other-rev")["status"], "not_comparable");
    let summary = &report["summary"];
    assert_eq!(summary["checked"], 12, "{summary}");
    assert_eq!(summary["matched"], 2, "{summary}");
    assert_eq!(summary["not_found"], 8, "{summary}");
    assert_eq!(summary["not_comparable"], 1, "{summary}");
    assert_eq!(summary["unchanged"], 1, "{summary}");
}

#[test]
fn unusual_files_and_paths_are_located_like_verify_citations_does() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "svc/crlf.txt", "one\r\ntwo\r\n");
    write(&repo, "svc/sp ace \"q\".txt", "one\n");
    write(&repo, "svc/na\u{ef}ve.txt", "one\n");
    write(&repo, "svc/*.txt", "one\ntwo\nthree\n");
    write(&repo, "outside.txt", "one\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink("crlf.txt", repo.join("svc/link.txt")).expect("symlink");
    let base = lab.commit_all(&repo, "a");
    lab.git(
        &repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{base},svc/module"),
        ],
    );
    lab.git(&repo, &["commit", "-q", "-m", "module"]);
    let base = lab.git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    let claims = json!([
        cite("crlf", "crlf.txt", 2, 2),
        cite("crlf-end", "crlf.txt", 3, 3),
        cite("quoted", "sp ace \"q\".txt", 1, 1),
        cite("unicode", "na\u{ef}ve.txt", 1, 1),
        cite("glob", "*.txt", 3, 3),
        cite("link", "link.txt", 1, 1),
        cite("module", "module", 1, 1),
        cite("outside", "outside.txt", 1, 1),
        cite("repo-path", "svc/crlf.txt", 1, 1),
    ]);
    // The root is a tracked subdirectory: paths are relative to it.
    let root = repo.join("svc");
    let report = changed(&lab, &root, &claims, &format!("{base}..{base}"), &[]);
    let verified = verify(&lab, &root, &claims, &[]);
    let mut missing = 0;
    for verified in verified["results"].as_array().expect("results") {
        let reason = &verified["reason"];
        if reason == "fileMissing" || reason == "rangeInvalid" {
            missing += 1;
            let id = verified["id"].as_str().expect("id");
            let found = result(&report, id);
            assert_eq!(found["reason"], *reason, "{found}");
        }
    }
    assert_eq!(missing, 5);
    assert_eq!(report["summary"]["not_found"], missing, "{report}");
    assert_eq!(report["summary"]["unchanged"], 4, "{report}");
}

#[test]
fn a_filtered_claim_is_not_looked_up() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "a.py", "one\n");
    let base = lab.commit_all(&repo, "a");
    write(&repo, "b.py", "one\n");
    let head = lab.commit_all(&repo, "b");
    let claims = json!([
        cite("kept", "a.py", 1, 1),
        cite("missing", "nowhere.py", 1, 1)
    ]);
    let report = changed(
        &lab,
        &repo,
        &claims,
        &format!("{base}..{head}"),
        &["--file", "a.py"],
    );
    assert_eq!(report["summary"]["filtered"], 1, "{report}");
    assert_eq!(report["summary"]["not_found"], 0, "{report}");
    assert_eq!(report["summary"]["unchanged"], 1, "{report}");
}

#[test]
fn human_output_shows_claims_that_were_not_found() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "a.py", "one\n");
    let base = lab.commit_all(&repo, "a");
    let claims = lab.claims(
        "claims.json",
        &json!([cite("kept", "a.py", 1, 1), cite("typo", "b.py", 1, 1)]),
    );
    let output = lab.nasca(
        &repo,
        &[
            "citations",
            "--claims",
            claims.to_str().expect("utf8"),
            "--changed",
            &format!("{base}..{base}"),
        ],
    );
    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("1 not found, 1 unchanged"), "{text}");
    assert!(
        text.contains("typo b.py:1-1: not_found (fileMissing)"),
        "{text}"
    );
}

/// A root that exists only at the newer side of the diff: every claim is
/// missing at the base, and none is unchanged.
#[test]
fn a_root_that_is_new_since_the_base_has_no_unchanged_claims() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "README.md", "x\n");
    let base = lab.commit_all(&repo, "a");
    write(&repo, "svc/a.py", "one\n");
    let head = lab.commit_all(&repo, "b");
    let claims = json!([cite("new-root", "a.py", 1, 1)]);
    let report = changed(
        &lab,
        &repo.join("svc"),
        &claims,
        &format!("{base}..{head}"),
        &[],
    );
    assert_eq!(result(&report, "new-root")["reason"], "fileMissing");
    let report = changed(
        &lab,
        &repo.join("svc"),
        &claims,
        &format!("{head}..{base}"),
        &[],
    );
    assert_eq!(result(&report, "new-root")["reason"], "removed");
}

// Issue #178

#[test]
fn a_reversed_range_answers_for_claims_about_the_newer_commit() {
    let lab = Lab::new();
    let repo = repo(&lab);
    let lines = "alpha line\nbeta line\ngamma line\ndelta line\nepsilon line\n";
    write(&repo, "src/app.py", "one\ntwo\nthree\nfour\n");
    write(&repo, "src/old.py", lines);
    let old = lab.commit_all(&repo, "old");
    write(&repo, "src/app.py", "one\nadded\nTWO\nthree\nfour\n");
    write(&repo, "src/fresh.py", "one\n");
    lab.git(&repo, &["mv", "src/old.py", "src/moved.py"]);
    let new = lab.commit_all(&repo, "new");
    write(&repo, "src/app.py", "one\nadded\nTWO\nthree\nfour\nfive\n");
    let newer = lab.commit_all(&repo, "newer");

    let mut pinned = cite("pinned", "src/app.py", 2, 2);
    pinned["rev"] = json!(new);
    let claims = json!([
        cite("edited", "src/app.py", 3, 3),
        cite("kept", "src/app.py", 4, 4),
        cite("new-file", "src/fresh.py", 1, 1),
        cite("moved", "src/moved.py", 3, 3),
        cite("old-path", "src/old.py", 3, 3),
        pinned,
    ]);
    let report = changed(&lab, &repo, &claims, &format!("{new}..{old}"), &[]);
    assert_eq!(report["query"]["base_commit"], json!(new));
    assert_eq!(result(&report, "edited")["reason"], "changed");
    assert_eq!(result(&report, "pinned")["direct"], true);
    assert_eq!(result(&report, "new-file")["reason"], "removed");
    let moved = result(&report, "moved");
    assert_eq!(moved["reason"], "renamed", "{moved}");
    assert_eq!(moved["renamed_to"], "src/old.py", "{moved}");
    assert_eq!(result(&report, "old-path")["reason"], "fileMissing");
    assert_eq!(report["summary"]["unchanged"], 1, "{report}");

    // A pure insertion reads `removed`.
    let report = changed(
        &lab,
        &repo,
        &json!([cite("added", "src/app.py", 6, 6)]),
        &format!("{newer}..{new}"),
        &[],
    );
    assert_eq!(result(&report, "added")["reason"], "removed", "{report}");
}

#[test]
fn a_reversed_range_reports_removals_only_between_cited_lines() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "a.py", "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\n");
    write(&repo, "a.bin", "\0one\n");
    let old = lab.commit_all(&repo, "old");
    write(&repo, "a.py", "l1\nl2\nl3\nl4\nl6\nl7\nl8\n");
    write(&repo, "a.bin", "\0two\n");
    let new = lab.commit_all(&repo, "new");
    let claims = json!([
        cite("before", "a.py", 4, 4),
        cite("after", "a.py", 5, 5),
        cite("around", "a.py", 4, 5),
        cite("binary", "a.bin", 1, 1),
    ]);
    let range = format!("{new}..{old}");
    let report = changed(&lab, &repo, &claims, &range, &[]);
    assert_eq!(report["summary"]["unchanged"], 2, "{report}");
    assert_eq!(result(&report, "around")["reason"], "changed");
    assert_eq!(result(&report, "binary")["reason"], "binary");
    let report = changed(&lab, &repo, &claims, &range, &["--context", "1"]);
    assert_eq!(result(&report, "before")["reason"], "nearby");
    assert_eq!(result(&report, "after")["reason"], "nearby");
}

// Issue #177

const MIB: usize = 1024 * 1024;

fn sized(text: &str, bytes: usize) -> String {
    let mut text = text.to_owned();
    text.push_str(&" ".repeat(bytes - text.len()));
    text
}

fn symbols(id: &str, file: &str, names: &[&str]) -> Value {
    json!({"id": id, "file": file, "start_line": 1, "end_line": 1, "symbols": names})
}

fn verify(lab: &Lab, repo: &Path, claims: &Value, extra: &[&str]) -> Value {
    let claims = lab.claims("claims.json", claims);
    let mut args = vec![
        "verify-citations",
        claims.to_str().expect("utf8"),
        "--rev",
        "HEAD",
        "--json",
    ];
    args.extend(extra);
    let output = lab.nasca(repo, &args);
    assert_exit(&output, 1);
    json_of(&output)
}

fn counts(too_large: u64, binary: u64) -> Value {
    json!({"too_large": too_large, "binary": binary})
}

#[test]
fn a_symbol_search_says_which_files_it_skipped() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "src/main.rs", "fn main() {}\n");
    write(&repo, "src/at_limit.rs", &sized("fn at_limit() {}\n", MIB));
    write(
        &repo,
        "src/large.rs",
        &sized("fn large_only() {}\n", MIB + 1),
    );
    write(&repo, "src/nul.rs", "fn nul_only() {}\n\0");
    // Neither is a file the search would read.
    write(&repo, "data.json", &sized("{}", MIB + 1));
    write(&repo, "LICENSE", "\0");
    lab.commit_all(&repo, "a");
    let claims = json!([symbols(
        "s",
        "src/main.rs",
        &["main", "at_limit", "large_only", "nul_only", "nowhere"]
    )]);

    let report = verify(&lab, &repo, &claims, &[]);
    let found = &report["results"][0]["symbols"];
    assert_eq!(found[0]["outcome"], "in_span");
    assert_eq!(found[1]["file"], "src/at_limit.rs");
    assert!(found[1].get("search_skipped").is_none(), "{report}");
    for index in 2..5 {
        assert_eq!(found[index]["outcome"], "absent", "{report}");
        assert_eq!(found[index]["search_skipped"], counts(1, 1), "{report}");
    }
    let detail = report["results"][0]["detail"].as_str().expect("detail");
    assert!(!detail.contains("incomplete"), "{detail}");
    let search = &report["searches"][0];
    assert_eq!(search["max_file_bytes"], MIB);
    assert_eq!(search["skipped"], counts(1, 1), "{report}");
    assert_eq!(
        search["skipped_files"],
        json!([
            {"file": "src/large.rs", "reason": "too_large", "bytes": MIB + 1},
            {"file": "src/nul.rs", "reason": "binary", "bytes": 18}
        ]),
        "{report}"
    );
    assert_eq!(search["skipped_files_truncated"], false);

    for limit in ["0", "1048577"] {
        let report = verify(&lab, &repo, &claims, &["--max-file-bytes", limit]);
        let found = &report["results"][0]["symbols"];
        assert_eq!(found[2]["file"], "src/large.rs", "{report}");
        assert_eq!(found[3]["outcome"], "absent", "{report}");
        assert_eq!(found[4]["search_skipped"], counts(0, 1), "{report}");
    }
}

#[test]
fn a_complete_search_says_absent_without_a_caveat() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "src/main.rs", "fn main() {}\n");
    write(&repo, "src/other.rs", "fn other() {}\n");
    lab.commit_all(&repo, "a");
    let report = verify(
        &lab,
        &repo,
        &json!([symbols("s", "src/main.rs", &["nowhere"])]),
        &[],
    );
    let symbol = &report["results"][0]["symbols"][0];
    assert_eq!(symbol["outcome"], "absent");
    assert!(symbol.get("search_skipped").is_none(), "{report}");
    assert_eq!(report["searches"][0]["skipped"], counts(0, 0));

    // No search ran, so none is reported.
    let report = verify(&lab, &repo, &json!([cite("x", "src/main.rs", 1, 1)]), &[]);
    assert!(report.get("searches").is_none(), "{report}");
}

/// A cited file was read in full, so its size does not make the search
/// incomplete. Another claim that cites a large file does not change the
/// answer for a claim that does not.
#[test]
fn cited_files_change_no_other_answer() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "src/a.rs", "fn a() {}\n");
    write(
        &repo,
        "src/big.rs",
        &sized("fn big() {}\nfn moved() {}\n", MIB + 1),
    );
    write(&repo, "src/nul.rs", "fn nul() {}\nfn hidden() {}\n\0");
    lab.commit_all(&repo, "a");

    let report = verify(
        &lab,
        &repo,
        &json!([symbols("own", "src/big.rs", &["nowhere"])]),
        &["--max-file-bytes", "100"],
    );
    assert_eq!(
        report["results"][0]["symbols"][0]["search_skipped"],
        counts(0, 1),
        "{report}"
    );

    let alone = json!([symbols("a", "src/a.rs", &["moved", "hidden"])]);
    let together = json!([
        symbols("big", "src/big.rs", &["big"]),
        symbols("nul", "src/nul.rs", &["nul"]),
        symbols("a", "src/a.rs", &["moved", "hidden"])
    ]);
    let alone = verify(&lab, &repo, &alone, &[]);
    let together = verify(&lab, &repo, &together, &[]);
    assert_eq!(
        alone["results"][0]["symbols"],
        together["results"][2]["symbols"]
    );
    assert_eq!(alone["searches"], together["searches"]);
    assert_eq!(
        alone["results"][0]["symbols"][0]["search_skipped"],
        counts(1, 1)
    );
}

#[test]
fn a_snippet_search_says_when_it_was_incomplete() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "src/old.rs", "fn wanted() { body() }\n");
    lab.commit_all(&repo, "a");
    fs::remove_file(repo.join("src/old.rs")).expect("remove");
    write(
        &repo,
        "src/big.rs",
        &sized("fn wanted() { body() }\n", MIB + 1),
    );
    lab.commit_all(&repo, "b");
    let claims = json!([{
        "id": "c", "file": "src/old.rs", "start_line": 1, "end_line": 1,
        "snippet": "fn wanted() { body() }"
    }]);

    // Without the option there is no search to report on.
    let report = verify(&lab, &repo, &claims, &[]);
    assert!(report.get("searches").is_none(), "{report}");
    assert!(report["results"][0].get("search_skipped").is_none());

    let report = verify(&lab, &repo, &claims, &["--relocate-across-files"]);
    assert!(report["results"][0].get("relocation").is_none(), "{report}");
    assert_eq!(report["results"][0]["search_skipped"], counts(1, 0));
    assert_eq!(
        report["searches"][0]["skipped_files"][0]["file"],
        "src/big.rs"
    );

    // A match elsewhere does not hide that a file was skipped.
    write(&repo, "src/copy.rs", "fn wanted() { body() }\n");
    lab.commit_all(&repo, "c");
    let report = verify(&lab, &repo, &claims, &["--relocate-across-files"]);
    assert_eq!(report["results"][0]["relocation"]["total"], 1, "{report}");
    assert_eq!(report["results"][0]["search_skipped"], counts(1, 0));

    let report = verify(
        &lab,
        &repo,
        &claims,
        &["--relocate-across-files", "--max-file-bytes", "0"],
    );
    assert_eq!(report["results"][0]["relocation"]["total"], 2, "{report}");
    assert!(report["results"][0].get("search_skipped").is_none());
}

/// A snippet longer than the span cap is not searched for, and the result
/// must not read as "the code is gone".
#[test]
fn a_snippet_over_the_span_cap_says_that_it_was_not_searched_for() {
    let lab = Lab::new();
    let repo = repo(&lab);
    let line = |n: u32| format!("line {n}\n");
    let body: String = (1..=40).map(line).collect();
    write(&repo, "b.rs", &format!("first\n{body}"));
    write(&repo, "short.rs", "x\n");
    lab.commit_all(&repo, "a");
    let claim = |id: &str, file: &str, last: u32| {
        json!({"id": id, "file": file, "start_line": 1, "end_line": last,
               "snippet": (1..=last).map(line).collect::<String>()})
    };
    let claims = json!([
        claim("gone", "a.rs", 17),
        claim("short", "short.rs", 17),
        claim("fits", "a.rs", 16)
    ]);
    let across = ["--relocate-across-files"];
    let report = verify(&lab, &repo, &claims, &across);
    for id in ["gone", "short"] {
        let result = result(&report, id);
        assert_eq!(result["snippet_over_max_span"], true, "{result}");
        assert!(result.get("relocation").is_none(), "{result}");
    }
    let fits = result(&report, "fits");
    assert!(fits.get("snippet_over_max_span").is_none(), "{fits}");
    assert_eq!(fits["relocation"]["total"], 1, "{fits}");

    // Only the cited file is searched without the option.
    let report = verify(&lab, &repo, &claims, &[]);
    assert!(
        result(&report, "gone")
            .get("snippet_over_max_span")
            .is_none()
    );
    assert_eq!(result(&report, "short")["snippet_over_max_span"], true);

    let report = verify(
        &lab,
        &repo,
        &claims,
        &["--relocate-across-files", "--max-span", "0"],
    );
    for id in ["gone", "short", "fits"] {
        assert_eq!(result(&report, id)["relocation"]["total"], 1, "{report}");
        assert!(result(&report, id).get("snippet_over_max_span").is_none());
    }

    let path = lab.claims("claims.json", &claims);
    let output = lab.nasca(
        &repo,
        &[
            "verify-citations",
            path.to_str().expect("utf8"),
            "--rev",
            "HEAD",
        ],
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("snippet not searched for: it is longer than --max-span"),
        "{text}"
    );
}

/// Symbols and snippets share one pass per commit, and each commit has its
/// own entry.
#[test]
fn symbols_and_snippets_share_one_search_per_commit() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "src/a.rs", "fn a() {}\n");
    write(&repo, "notes.md", "\0");
    let first = lab.commit_all(&repo, "a");
    write(&repo, "src/nul.rs", "\0");
    let second = lab.commit_all(&repo, "b");
    let at = |mut claim: Value, rev: &str| {
        claim["rev"] = json!(rev);
        claim
    };
    let claims = json!([
        at(symbols("symbol-1", "src/a.rs", &["nowhere"]), &first),
        at(symbols("symbol-2", "src/a.rs", &["nowhere"]), &second),
        at(cite("snippet-1", "src/a.rs", 1, 1), &first),
        at(cite("snippet-2", "src/a.rs", 1, 1), &second),
    ]);
    let report = verify(&lab, &repo, &claims, &["--relocate-across-files"]);
    let symbol = |id: &str| {
        result(&report, id)["symbols"][0]
            .get("search_skipped")
            .cloned()
    };
    // Markdown is searched for the snippet but not for the symbol.
    assert_eq!(symbol("symbol-1"), None, "{report}");
    assert_eq!(symbol("symbol-2"), Some(counts(0, 1)), "{report}");
    assert_eq!(result(&report, "snippet-1")["search_skipped"], counts(0, 1));
    assert_eq!(result(&report, "snippet-2")["search_skipped"], counts(0, 2));
    let searches = report["searches"].as_array().expect("searches");
    assert_eq!(searches.len(), 2, "{report}");
    for (commit, skipped) in [(&first, 1), (&second, 2)] {
        let search = searches
            .iter()
            .find(|search| search["commit"] == **commit)
            .expect("search");
        assert_eq!(search["skipped"], counts(0, skipped), "{report}");
    }
}

/// A rename target above the limit is tried first and again in the full
/// search. It is one skipped file, not two.
#[test]
fn a_skipped_rename_target_is_counted_once() {
    let lab = Lab::new();
    let repo = repo(&lab);
    let body: String = (0..60)
        .map(|line| format!("fn line_{line}() {{}}\n"))
        .collect();
    write(&repo, "src/old.rs", &body);
    let from = lab.commit_all(&repo, "a");
    lab.git(&repo, &["mv", "src/old.rs", "src/new.rs"]);
    lab.commit_all(&repo, "b");
    let claims = json!([
        {"id": "one", "file": "src/old.rs", "start_line": 4, "end_line": 4,
         "snippet": "fn line_3() {}"},
        {"id": "two", "file": "src/old.rs", "start_line": 5, "end_line": 5,
         "snippet": "fn line_4() {}"}
    ]);
    let flags = ["--relocate-across-files", "--from", &from];
    let limited: Vec<&str> = flags
        .iter()
        .copied()
        .chain(["--max-file-bytes", "50"])
        .collect();
    let report = verify(&lab, &repo, &claims, &limited);
    for index in 0..2 {
        assert_eq!(
            report["results"][index]["search_skipped"],
            counts(1, 0),
            "{report}"
        );
    }
    assert_eq!(report["searches"][0]["skipped"], counts(1, 0), "{report}");

    // Found by rename: the other files are not searched.
    let report = verify(&lab, &repo, &claims, &flags);
    assert_eq!(
        report["results"][0]["relocation"]["suggested"]["found_by"],
        "rename"
    );
    assert!(report.get("searches").is_none(), "{report}");
}

#[test]
fn the_list_of_skipped_files_is_capped_and_the_counts_are_not() {
    let lab = Lab::new();
    let repo = repo(&lab);
    write(&repo, "a.rs", "fn a() {}\n");
    for index in 0..53 {
        write(&repo, &format!("nul/f{index:02}.rs"), "\0");
    }
    lab.commit_all(&repo, "a");
    let claims = json!([symbols("s", "a.rs", &["nowhere"])]);
    let report = verify(&lab, &repo, &claims, &[]);
    let search = &report["searches"][0];
    assert_eq!(search["skipped"], counts(0, 53));
    assert_eq!(search["skipped_files"].as_array().expect("files").len(), 50);
    assert_eq!(search["skipped_files_truncated"], true);

    let claims = lab.claims("claims.json", &claims);
    let output = lab.nasca(
        &repo,
        &[
            "verify-citations",
            claims.to_str().expect("utf8"),
            "--rev",
            "HEAD",
        ],
    );
    assert_exit(&output, 1);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains(
            "symbol nowhere: absent (search incomplete: skipped 0 too large and 53 binary)"
        ),
        "{text}"
    );
    assert!(
        text.contains("skipped 53 file(s) (limit 1048576 bytes)"),
        "{text}"
    );
    assert!(text.contains("  nul/f00.rs: binary (1 bytes)"), "{text}");
    assert!(text.contains("... and 3 more"), "{text}");
}

#[test]
fn help_names_the_limits_and_the_reversed_range() {
    let lab = Lab::new();
    let help = |command: &str| {
        let output = lab.nasca(&lab.ceiling(), &[command, "--help"]);
        assert_exit(&output, 0);
        String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let verify = help("verify-citations");
    assert!(verify.contains("--max-file-bytes"), "{verify}");
    assert!(verify.contains("1048576"), "{verify}");
    assert!(verify.contains("NUL byte"), "{verify}");
    let citations = help("citations");
    assert!(citations.contains("--changed NEW..OLD"), "{citations}");
    assert!(citations.contains("not_found"), "{citations}");
}
