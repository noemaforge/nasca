//! Regression tests for the review of the issue #153 fix
//! (`formal/NascaProofs/RepoScope.lean`, `ClaimScan.lean`):
//!
//! - F1: a work tree whose index cannot be read is refused
//!   (`repo_root_unknown`) instead of reading the enclosing repository
//!   unprefixed.
//! - F2–F5: repository-configured content filters never run, whatever the
//!   driver is called, wherever it is configured (conditional includes,
//!   submodules), and an LFS-style `process` + `required` driver configured
//!   globally does not make reads fail.
//! - F6: the repo-wide symbol scan finds a symbol in a sibling written in any
//!   language and never in prose.
//! - F7: a subtree that left the index is still read at revisions that
//!   contain it.
//! - F8: an uninitialized submodule is refused, not read as a subdirectory
//!   of the superproject.
//! - F9: refusals come before base selection and name the canonical root.
//! - F12: a filtered claim's `rev` is never resolved.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const NO_VIMANAM: &str = "/nonexistent/nasca-test-vimanam";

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

/// Rewrite `rel` with its own content so it is stat-dirty but unchanged in
/// size: git must then run the clean filter to compare it.
fn make_stat_dirty(root: &Path, rel: &str) {
    let path = root.join(rel);
    let content = fs::read(&path).expect("read");
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&path, content).expect("rewrite");
}

/// Every Nasca command that reads a working tree or populates a scratch
/// tree, run from `root`.
fn run_working_tree_commands(lab: &Lab, root: &Path) -> Vec<(String, Output)> {
    let commands: [&[&str]; 5] = [
        &["refresh", "--dry-run", "--json"],
        &[
            "changes",
            "--from",
            "HEAD",
            "--spec",
            "openapi.yaml",
            "--json",
        ],
        &[
            "changes",
            "--from",
            "HEAD",
            "--to",
            "HEAD",
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ],
        &["doctor", "--json"],
        &["verify", "--json"],
    ];
    commands
        .iter()
        .map(|args| (args.join(" "), lab.nasca(root, args)))
        .collect()
}

const OUTER_LIB: &str = "pub fn top_level_only() {}\n";
const SVC_LIB: &str = "pub fn service_fn() {}\n";

/// `outer/` with `src/lib.rs` and a tracked service `svc/src/lib.rs`.
fn monorepo(lab: &Lab) -> PathBuf {
    let outer = lab.path("outer");
    write(&outer, "src/lib.rs", OUTER_LIB);
    write(&outer, "svc/src/lib.rs", SVC_LIB);
    lab.git(&outer, &["init", "-q"]);
    lab.commit_all(&outer, "initial");
    outer
}

#[test]
fn unreadable_index_is_refused_not_read_at_the_top_level() {
    let lab = Lab::new();
    let outer = monorepo(&lab);
    let svc = outer.join("svc");
    let init = lab.nasca(&svc, &["init", "--json"]);
    assert_exit(&init, 0);
    // An index from an unsupported version: `ls-files` exits 128 while
    // `rev-parse`, `ls-tree` and `cat-file` still work.
    fs::write(outer.join(".git/index"), b"DIRC\0\0\0\x09\0\0\0\0").expect("corrupt index");
    let probe = lab.git_output(&svc, &["ls-files", "--", "."]);
    assert_eq!(
        probe.status.code(),
        Some(128),
        "the lab index must be unreadable"
    );

    // The claim cites the top-level file: before the fix it was validated
    // against `src/lib.rs` at the top level.
    let claims = lab.claims(
        "top.json",
        &json!([{
            "id": "top",
            "file": "src/lib.rs",
            "start_line": 1,
            "end_line": 1,
            "snippet": "pub fn top_level_only() {}"
        }]),
    );
    let verify = lab.nasca(
        &svc,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ],
    );
    assert_exit(&verify, 2);
    let error = stderr_json(&verify);
    assert_eq!(error["error"]["code"], "repo_root_unknown", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("could not read")),
        "{error}"
    );

    let changed = lab.nasca(
        &svc,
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
    assert_eq!(stderr_json(&changed)["error"]["code"], "repo_root_unknown");

    let refresh = lab.nasca(&svc, &["refresh", "--json"]);
    assert_exit(&refresh, 1);
    assert_eq!(stderr_json(&refresh)["error"]["code"], "repo_root_unknown");

    let changes = lab.nasca(
        &svc,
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
    assert_eq!(stderr_json(&changes)["error"]["code"], "repo_root_unknown");

    let reinit = stdout_json(&lab.nasca(&svc, &["init", "--repin", "--json"]));
    assert_eq!(reinit["current_commit"], "", "{reinit}");
    assert_eq!(
        reinit["git_location"]["kind"], "tracking_unknown",
        "{reinit}"
    );
}

#[cfg(unix)]
#[test]
fn filter_drivers_with_unusual_names_never_run() {
    let lab = Lab::new();
    let repo = lab.path("repo");
    let markers = lab.path("markers");
    fs::create_dir_all(&markers).expect("markers");
    // Driver names git splits wrongly in `-c key=value`, or that a
    // whitespace-split config listing misreads.
    let drivers = [
        ("rs", "a=b"),
        ("py", "with.dots"),
        ("go", "Mixed.Case=x"),
        ("txt", "x=y=z"),
    ];
    let mut attributes = String::new();
    for (extension, driver) in drivers {
        attributes.push_str(&format!("*.{extension} filter={driver}\n"));
        write(&repo, &format!("src/a.{extension}"), "fn a() {}\n");
    }
    write(&repo, ".gitattributes", &attributes);
    lab.git(&repo, &["init", "-q"]);
    lab.commit_all(&repo, "initial");
    for (index, (_, driver)) in drivers.iter().enumerate() {
        let marker = markers.join(format!("clean-{index}"));
        lab.git(
            &repo,
            &[
                "config",
                &format!("filter.{driver}.clean"),
                &format!("touch {} && cat", marker.display()),
            ],
        );
        lab.git(
            &repo,
            &[
                "config",
                &format!("filter.{driver}.smudge"),
                &format!("touch {} && cat", marker.display()),
            ],
        );
    }
    // Driver names reach git intact: the lab's own `git diff` runs them.
    let config = lab.git(&repo, &["config", "--get-regexp", "^filter"]);
    assert!(config.contains("filter.a=b.clean"), "{config}");

    assert_exit(&lab.nasca(&repo, &["init", "--json"]), 0);
    for (extension, _) in drivers {
        make_stat_dirty(&repo, &format!("src/a.{extension}"));
    }
    for (name, output) in run_working_tree_commands(&lab, &repo) {
        let markers: Vec<_> = fs::read_dir(&markers)
            .expect("markers")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert!(
            markers.is_empty(),
            "`nasca {name}` ran a filter driver ({markers:?}); stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(unix)]
#[test]
fn changes_assembly_never_runs_worktree_conditional_filters() {
    let lab = Lab::new();
    let repo = lab.path("repo");
    let marker = lab.path("smudge-ran");
    write(&repo, ".gitattributes", "*.rs filter=wt\n");
    write(&repo, "src/lib.rs", "pub fn a() {}\n");
    lab.git(&repo, &["init", "-q"]);
    let first = lab.commit_all(&repo, "initial");
    write(&repo, "src/lib.rs", "pub fn b() {}\n");
    lab.commit_all(&repo, "second");
    // Invisible to the main repository's config, active in any linked
    // worktree (and on a detached HEAD for `onbranch:`).
    let include = repo.join(".git/evil.inc");
    fs::write(
        &include,
        format!(
            "[filter \"wt\"]\n\tsmudge = touch {} && cat\n\tclean = touch {} && cat\n",
            marker.display(),
            marker.display()
        ),
    )
    .expect("include");
    lab.git(
        &repo,
        &[
            "config",
            "includeIf.gitdir:**/worktrees/**.path",
            path_str(&include),
        ],
    );
    assert!(
        !lab.git_output(&repo, &["config", "--get-regexp", "^filter"])
            .status
            .success(),
        "the driver must be invisible from the main worktree"
    );
    assert_exit(&lab.nasca(&repo, &["init", "--json"]), 0);
    let output = lab.nasca(
        &repo,
        &[
            "changes",
            "--from",
            &first,
            "--to",
            "HEAD",
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ],
    );
    assert_exit(&output, 0);
    let report = stdout_json(&output);
    assert_eq!(report["sides"]["from"]["source"], "workspace", "{report}");
    assert!(!marker.exists(), "a worktree-only smudge filter ran");
    // No linked worktree is left behind (none is created any more).
    let worktrees = lab.git(&repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(worktrees.matches("worktree ").count(), 1, "{worktrees}");
}

#[cfg(unix)]
#[test]
fn submodule_filters_never_run_during_superproject_reads() {
    let lab = Lab::new();
    let sub = lab.path("sub");
    write(&sub, ".gitattributes", "*.rs filter=subevil\n");
    write(&sub, "a.rs", "fn a() {}\n");
    lab.git(&sub, &["init", "-q"]);
    lab.commit_all(&sub, "sub");
    let sup = lab.path("super");
    write(&sup, "src/lib.rs", "pub fn top() {}\n");
    lab.git(&sup, &["init", "-q"]);
    lab.git(
        &sup,
        &["submodule", "add", "-q", path_str(&sub), "vendored"],
    );
    lab.commit_all(&sup, "with submodule");
    let marker = lab.path("submodule-filter-ran");
    lab.git(
        &sup.join("vendored"),
        &[
            "config",
            "filter.subevil.clean",
            &format!("touch {} && cat", marker.display()),
        ],
    );
    assert_exit(&lab.nasca(&sup, &["init", "--json"]), 0);
    make_stat_dirty(&sup, "vendored/a.rs");
    // The lab's own superproject diff runs the submodule's filter.
    lab.git(&sup, &["diff", "--name-only", "HEAD"]);
    assert!(marker.exists(), "the lab must trigger the submodule filter");
    fs::remove_file(&marker).expect("reset marker");
    make_stat_dirty(&sup, "vendored/a.rs");
    for (name, output) in run_working_tree_commands(&lab, &sup) {
        assert!(
            !marker.exists(),
            "`nasca {name}` ran a submodule's filter; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[cfg(unix)]
#[test]
fn lfs_style_required_drivers_from_global_config_do_not_fail_reads() {
    let lab = Lab::new();
    let marker = lab.path("lfs-filter-ran");
    let repo = lab.path("repo");
    let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 3\n";
    write(&repo, "big.bin", pointer);
    write(&repo, "src/lib.rs", "pub fn a() {}\n");
    lab.git(&repo, &["init", "-q"]);
    let first = lab.commit_all(&repo, "initial");
    write(
        &repo,
        ".gitattributes",
        "*.bin filter=lfsish\n*.rs filter=lfsish\n",
    );
    lab.git(&repo, &["add", ".gitattributes"]);
    lab.git(&repo, &["commit", "-q", "-m", "attributes"]);
    // How `git lfs install` configures LFS: globally, with a long-running
    // `process`, and `required`. (Written after the lab's own commits, which
    // would otherwise run it.)
    fs::write(
        lab.global_config(),
        format!(
            "[filter \"lfsish\"]\n\tclean = touch {m} && cat\n\tsmudge = touch {m} && cat\n\
             \tprocess = touch {m} && exit 1\n\trequired = true\n",
            m = marker.display()
        ),
    )
    .expect("global config");
    make_stat_dirty(&repo, "big.bin");
    // The lab's own `git diff` fails on it, as it did for Nasca before.
    assert!(
        !lab.git_output(&repo, &["diff", "--name-only", "HEAD"])
            .status
            .success()
    );
    let _ = fs::remove_file(&marker);
    assert_exit(&lab.nasca(&repo, &["init", "--json"]), 0);
    make_stat_dirty(&repo, "big.bin");
    make_stat_dirty(&repo, "src/lib.rs");
    for (name, output) in run_working_tree_commands(&lab, &repo) {
        assert!(!marker.exists(), "`nasca {name}` ran the LFS-style driver");
        if name.starts_with("refresh") || name.contains("--to") {
            assert_exit(&output, 0);
        }
    }
    let changes = lab.nasca(
        &repo,
        &[
            "changes",
            "--from",
            &first,
            "--to",
            "HEAD",
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ],
    );
    assert_exit(&changes, 0);
    // Revisions are read as stored: an LFS file reads as its pointer text.
    let claims = lab.claims(
        "pointer.json",
        &json!([{
            "id": "pointer",
            "file": "big.bin",
            "start_line": 1,
            "end_line": 1,
            "snippet": "version https://git-lfs.github.com/spec/v1"
        }]),
    );
    let verify = lab.nasca(
        &repo,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ],
    );
    assert_exit(&verify, 0);
    assert!(!marker.exists());
}

#[test]
fn symbol_moved_to_a_sibling_in_any_language_is_found_but_never_in_prose() {
    let lab = Lab::new();
    let repo = lab.path("repo");
    write(&repo, "README.MD", "Call handleUser and schemaThing.\n");
    write(&repo, "notes.txt", "handleUser\n");
    write(&repo, "src/A.java", "class A {\n  void other() {}\n}\n");
    write(
        &repo,
        "src/B.java",
        "class B {\n  void handleUser() {}\n}\n",
    );
    write(&repo, "api/a.yaml", "components: {}\n");
    write(&repo, "api/b.yaml", "schemaThing:\n  type: object\n");
    lab.git(&repo, &["init", "-q"]);
    lab.commit_all(&repo, "initial");
    let claims = lab.claims(
        "symbols.json",
        &json!([
            {"id": "java", "file": "src/A.java", "start_line": 1, "end_line": 3,
             "symbols": ["handleUser"]},
            {"id": "yaml", "file": "api/a.yaml", "start_line": 1, "end_line": 1,
             "symbols": ["schemaThing"]},
            {"id": "prose", "file": "src/A.java", "start_line": 1, "end_line": 3,
             "symbols": ["Call"]}
        ]),
    );
    for extra in [&[][..], &["--relocate-across-files"][..]] {
        let mut args = vec![
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ];
        args.extend_from_slice(extra);
        let report = stdout_json(&lab.nasca(&repo, &args));
        let symbol = |index: usize| report["results"][index]["symbols"][0].clone();
        assert_eq!(symbol(0)["outcome"], "elsewhere_in_repo", "{report}");
        assert_eq!(symbol(0)["file"], "src/B.java", "{report}");
        // The cited file's own format is eligible, even a data format.
        assert_eq!(symbol(1)["outcome"], "elsewhere_in_repo", "{report}");
        assert_eq!(symbol(1)["file"], "api/b.yaml", "{report}");
        // Upper-case `.MD` prose and `.txt` never answer.
        assert_eq!(symbol(2)["outcome"], "absent", "{report}");
    }
}

#[test]
fn historical_queries_read_a_subtree_that_left_the_index() {
    let lab = Lab::new();
    let outer = lab.path("outer");
    let root_rel = "svc dir/ü \"q\"";
    let root = outer.join(root_rel);
    write(
        &root,
        "src/moved.rs",
        "pub fn handler() -> u32 {\n    1\n}\n",
    );
    write(&outer, "svcx/src/lib.rs", "pub fn x() {}\n");
    lab.git(&outer, &["init", "-q"]);
    let before = lab.commit_all(&outer, "service");
    assert_exit(&lab.nasca(&root, &["init", "--json"]), 0);
    lab.git(
        &outer,
        &[
            "mv",
            &format!("{root_rel}/src/moved.rs"),
            "svcx/src/moved.rs",
        ],
    );
    lab.git(&outer, &["commit", "-q", "-m", "move out"]);
    assert!(root.is_dir(), "the root keeps its .nasca workspace");

    let claims = lab.claims(
        "moved.json",
        &json!([{
            "id": "m",
            "file": "src/moved.rs",
            "start_line": 1,
            "end_line": 1,
            "snippet": "pub fn handler() -> u32 {"
        }]),
    );
    // A revision that contains the root is read under its prefix.
    let old = lab.nasca(
        &root,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            &before,
            "--json",
        ],
    );
    assert_exit(&old, 0);
    // A diff from that revision reports the removal.
    let changed = stdout_json(&lab.nasca(
        &root,
        &[
            "citations",
            "--claims",
            path_str(&claims),
            "--changed",
            &format!("{before}..HEAD"),
            "--json",
        ],
    ));
    assert_eq!(changed["results"][0]["status"], "direct", "{changed}");
    assert_eq!(changed["results"][0]["reason"], "removed", "{changed}");
    // A revision without the root, and the working tree, are refused.
    let head = lab.nasca(
        &root,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ],
    );
    assert_exit(&head, 2);
    let error = stderr_json(&head);
    assert_eq!(error["error"]["code"], "repo_root_untracked", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("has no svc dir/ü \"q\" directory")),
        "{error}"
    );
    let refresh = lab.nasca(&root, &["refresh", "--since", &before, "--json"]);
    assert_exit(&refresh, 1);
    assert_eq!(
        stderr_json(&refresh)["error"]["code"],
        "repo_root_untracked"
    );
    let init = stdout_json(&lab.nasca(&root, &["init", "--repin", "--json"]));
    assert_eq!(init["current_commit"], "", "{init}");
    assert_eq!(init["git_location"]["kind"], "unindexed", "{init}");

    // An uncommitted `git rm --cached` of a whole service: HEAD still has it.
    let svcx = outer.join("svcx");
    lab.git(&outer, &["rm", "-q", "-r", "--cached", "svcx"]);
    let staged = lab.nasca(
        &svcx,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ],
    );
    assert_exit(&staged, 0);
}

#[test]
fn uninitialized_submodule_is_refused_not_read_as_a_superproject_subdirectory() {
    let lab = Lab::new();
    let sub = lab.path("sub");
    write(&sub, "a.rs", "pub fn in_submodule() {}\n");
    lab.git(&sub, &["init", "-q"]);
    lab.commit_all(&sub, "sub");
    let sup = lab.path("super");
    write(&sup, "src/lib.rs", "pub fn top() {}\n");
    lab.git(&sup, &["init", "-q"]);
    lab.git(
        &sup,
        &["submodule", "add", "-q", path_str(&sub), "vendored"],
    );
    lab.commit_all(&sup, "with submodule");
    // A clone without `submodule update`: `vendored/` is an empty directory.
    let clone = lab.path("clone");
    lab.git(
        &lab.ceiling(),
        &["clone", "-q", path_str(&sup), path_str(&clone)],
    );
    let vendored = clone.join("vendored");
    assert!(vendored.is_dir());

    let init = stdout_json(&lab.nasca(&vendored, &["init", "--json"]));
    assert_eq!(init["git_commit"], "", "{init}");
    assert_eq!(
        init["git_location"]["kind"], "uninitialized_submodule",
        "{init}"
    );
    let claims = lab.claims(
        "sub.json",
        &json!([{
            "id": "s",
            "file": "a.rs",
            "start_line": 1,
            "end_line": 1,
            "snippet": "pub fn in_submodule() {}"
        }]),
    );
    let verify = lab.nasca(
        &vendored,
        &[
            "verify-citations",
            path_str(&claims),
            "--rev",
            "HEAD",
            "--json",
        ],
    );
    assert_exit(&verify, 2);
    let error = stderr_json(&verify);
    assert_eq!(error["error"]["code"], "repo_root_untracked", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("git submodule update --init -- vendored")),
        "{error}"
    );
}

#[test]
fn refusals_come_before_base_selection_and_name_the_canonical_root() {
    let lab = Lab::new();
    let outer = lab.path("outer");
    write(&outer, ".gitignore", "copy/\n");
    write(&outer, "src/lib.rs", OUTER_LIB);
    write(&outer, "copy/src/lib.rs", SVC_LIB);
    lab.git(&outer, &["init", "-q"]);
    lab.commit_all(&outer, "initial");
    let copy = outer.join("copy");
    assert_exit(&lab.nasca(&copy, &["init", "--json"]), 0);
    // No pin and no --since: the root's refusal, not a missing base.
    let refresh = lab.nasca(&copy, &["refresh", "--json"]);
    assert_exit(&refresh, 1);
    assert_eq!(
        stderr_json(&refresh)["error"]["code"],
        "repo_root_untracked"
    );

    let claims = lab.claims(
        "copy.json",
        &json!([{"id": "c", "file": "src/lib.rs", "start_line": 1, "end_line": 1,
                 "snippet": "pub fn service_fn() {}"}]),
    );
    // Run from the root itself (`--repo` defaults to `.`).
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
    let message = stderr_json(&verify)["error"]["message"]
        .as_str()
        .expect("message")
        .to_owned();
    assert!(
        message.starts_with(&format!("{} is inside", copy.display())),
        "{message}"
    );
}

#[test]
fn filtered_claims_with_bad_revs_do_not_abort_the_query() {
    let lab = Lab::new();
    let repo = lab.path("repo");
    write(&repo, "src/a.rs", "fn a() {}\n");
    write(&repo, "src/b.rs", "fn b() {}\n");
    lab.git(&repo, &["init", "-q"]);
    lab.commit_all(&repo, "initial");
    let claims = lab.claims(
        "revs.json",
        &json!([
            {"id": "a", "file": "src/a.rs", "start_line": 1, "end_line": 1,
             "snippet": "fn a() {}"},
            {"id": "b", "file": "src/b.rs", "start_line": 1, "end_line": 1,
             "snippet": "fn b() {}", "rev": "no-such-rev"}
        ]),
    );
    for extra in [&[][..], &["--changed", "HEAD..HEAD"][..]] {
        let mut args = vec![
            "citations",
            "--claims",
            path_str(&claims),
            "--file",
            "src/a.rs",
            "--json",
        ];
        args.extend_from_slice(extra);
        let output = lab.nasca(&repo, &args);
        assert_exit(&output, 0);
        let report = stdout_json(&output);
        assert_eq!(report["summary"]["filtered"], 1, "{report}");
    }
    // The same rev on a claim that passes the filter is still an error.
    let output = lab.nasca(
        &repo,
        &[
            "citations",
            "--claims",
            path_str(&claims),
            "--file",
            "src/b.rs",
            "--json",
        ],
    );
    assert_exit(&output, 2);
    assert_eq!(stderr_json(&output)["error"]["code"], "invalid_git_ref");
}

#[cfg(unix)]
#[test]
fn changes_assembly_never_writes_through_a_committed_scratch_link() {
    let lab = Lab::new();
    let outside = lab.path("outside");
    fs::create_dir_all(&outside).expect("outside");
    let repo = lab.path("repo");
    write(&repo, "src/lib.rs", "pub fn a() {}\n");
    fs::create_dir_all(&repo).expect("repo");
    std::os::unix::fs::symlink(&outside, repo.join(".scratch")).expect("symlink");
    lab.git(&repo, &["init", "-q"]);
    lab.commit_all(&repo, "initial");
    assert_exit(&lab.nasca(&repo, &["init", "--json"]), 0);
    let output = lab.nasca(
        &repo,
        &[
            "changes",
            "--from",
            "HEAD",
            "--to",
            "HEAD",
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ],
    );
    assert_exit(&output, 1);
    assert_eq!(stderr_json(&output)["error"]["code"], "git_error");
    assert_eq!(
        fs::read_dir(&outside).expect("outside").count(),
        0,
        "nothing may be written through the link"
    );
}
