//! Parser and end-to-end tests for the T4.4 `clap` CLI surface.
//!
//! Uses only std process invocation via `CARGO_BIN_EXE_nasca` plus the
//! existing `tempfile` dev-dependency; no extra test crates.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::helpers::*;
use super::probe_and_check::write_vimanam_stub;

/// Make a command (git, or nasca, which runs git) independent of the
/// developer's machine: no system/global git config, a `HOME` and
/// `XDG_CONFIG_HOME` that do not exist, no inherited `GIT_*` variables, and
/// the [`git_ceiling`] discovery limit. Applied per command; the test process environment is never mutated.
pub(super) fn hermetic_git_env<'a>(command: &'a mut Command, home: &Path) -> &'a mut Command {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
}

#[test]
pub(super) fn init_keeps_nasca_out_of_git_status() {
    let (dir, repo) = axum_repo();
    // An empty HOME for git and nasca alike (outside the repository).
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    let git_installed = hermetic_git_env(Command::new("git").arg("--version"), &home)
        .output()
        .is_ok_and(|output| output.status.success());
    if !git_installed {
        eprintln!("skipping: git is not available");
        return;
    }
    let git = |args: &[&str]| {
        hermetic_git_env(Command::new("git").arg("-C").arg(&repo).args(args), &home)
            .output()
            .expect("spawn git")
    };
    let nasca_init = || {
        hermetic_git_env(
            nasca_command().args(["init", repo_str(&repo), "--json"]),
            &home,
        )
        .output()
        .expect("spawn nasca")
    };
    assert!(git(&["init", "-q"]).status.success());
    fs::create_dir_all(repo.join(".nasca")).expect("mkdir .nasca");
    // Hermetic: nothing ignores `.nasca/` before init.
    assert!(!git(&["check-ignore", "-q", ".nasca/"]).status.success());

    let json = parse_stdout_json(&nasca_init());
    assert_eq!(json["git_exclude"]["state"], "added", "{json}");
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
    assert_eq!(
        exclude
            .lines()
            .filter(|line| line.trim() == ".nasca/")
            .count(),
        1
    );
    let status = git(&["status", "--porcelain", "--untracked-files=all"]);
    assert!(status.status.success());
    let status = String::from_utf8_lossy(&status.stdout);
    assert!(!status.contains(".nasca"), "{status}");

    let json = parse_stdout_json(&nasca_init());
    assert_eq!(json["git_exclude"]["state"], "already_ignored", "{json}");
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
    assert_eq!(
        exclude
            .lines()
            .filter(|line| line.trim() == ".nasca/")
            .count(),
        1
    );
}

/// Whether `git` is installed (hermetic). Git tests skip loudly only when it
/// is not.
pub(super) fn git_installed(home: &Path) -> bool {
    let ok = hermetic_git_env(Command::new("git").arg("--version"), home)
        .output()
        .is_ok_and(|output| output.status.success());
    if !ok {
        eprintln!("skipping: git is not available");
    }
    ok
}

#[cfg(unix)]
#[test]
pub(super) fn init_never_runs_git_planted_in_repository_through_relative_path_entries() {
    // `init` runs from inside the repository (which an agent can write) with
    // a PATH that has an empty and a `.` entry, as `export PATH="$UNSET:$PATH"`
    // produces. The planted `./git` must not run; the real git (found in an
    // absolute PATH directory) still does the work.
    let (dir, repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    let git_init = hermetic_git_env(
        Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"]),
        &home,
    )
    .output()
    .expect("spawn git");
    assert!(git_init.status.success());
    let marker = dir.path().join("planted-git-ran");
    write_vimanam_stub(
        &repo,
        "git",
        &format!("echo \"$@\" >> '{}'\nexit 0", marker.display()),
    );
    let mut search_path = std::ffi::OsString::from(":.:");
    search_path.push(std::env::var_os("PATH").unwrap_or_default());

    let output = hermetic_git_env(
        nasca_command()
            .args(["init", ".", "--json"])
            .current_dir(&repo)
            .env("PATH", &search_path),
        &home,
    )
    .output()
    .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert!(
        !marker.exists(),
        "planted git ran: {:?}",
        fs::read_to_string(&marker)
    );
    assert_eq!(json["git_exclude"]["state"], "added", "{json}");
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
    assert!(
        exclude.lines().any(|line| line.trim() == ".nasca/"),
        "{exclude}"
    );
}

#[test]
pub(super) fn init_ignores_inherited_git_dir_and_index_file() {
    // Run as if from another repository's git hook: GIT_DIR and
    // GIT_INDEX_FILE point at `other`. `init` must inspect and write only the
    // repository it was given.
    let (dir, repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    let other = dir.path().join("other");
    fs::create_dir_all(&other).expect("other");
    fs::write(other.join("tracked.txt"), "tracked\n").expect("write");
    for (target, args) in [
        (&repo, &["init", "-q"][..]),
        (&other, &["init", "-q"][..]),
        (&other, &["add", "tracked.txt"][..]),
    ] {
        let output = hermetic_git_env(Command::new("git").arg("-C").arg(target).args(args), &home)
            .output()
            .expect("spawn git");
        assert!(output.status.success(), "git {args:?}");
    }
    let other_git = other.join(".git");
    let other_exclude = other_git.join("info/exclude");
    let other_index = other_git.join("index");
    let exclude_before = fs::read(&other_exclude).ok();
    let index_before = fs::read(&other_index).expect("other index");

    let output = hermetic_git_env(
        nasca_command().args(["init", repo_str(&repo), "--json"]),
        &home,
    )
    .env("GIT_DIR", &other_git)
    .env("GIT_INDEX_FILE", &other_index)
    .output()
    .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert_eq!(json["git_exclude"]["state"], "added", "{json}");
    assert_eq!(
        json["git_exclude"]["path"].as_str().map(PathBuf::from),
        Some(
            fs::canonicalize(&repo)
                .expect("canonical repo")
                .join(".git/info/exclude")
        ),
        "{json}"
    );
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
    assert!(
        exclude.lines().any(|line| line.trim() == ".nasca/"),
        "{exclude}"
    );
    assert_eq!(
        fs::read(&other_exclude).ok(),
        exclude_before,
        "the other repository's info/exclude changed"
    );
    assert_eq!(
        fs::read(&other_index).expect("other index"),
        index_before,
        "the other repository's index changed"
    );
}

#[test]
pub(super) fn init_reports_git_not_found_when_no_git_is_on_an_absolute_path_entry() {
    // PATH holds only an empty absolute directory (plus relative entries,
    // which are never searched): `init` succeeds, records no commit, and
    // says git was not found instead of "not a git repository".
    let (dir, repo) = axum_repo();
    let empty_bin = dir.path().join("empty-bin");
    fs::create_dir_all(&empty_bin).expect("empty bin");
    let mut search_path = std::ffi::OsString::from(".:");
    search_path.push(&empty_bin);

    let output = nasca_command()
        .args(["init", repo_str(&repo), "--json"])
        .env("PATH", &search_path)
        .output()
        .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert_eq!(json["git_exclude"]["state"], "git_not_found", "{json}");
    assert_eq!(json["git_commit"], "", "{json}");

    let human = nasca_command()
        .args(["init", repo_str(&repo)])
        .env("PATH", &search_path)
        .output()
        .expect("spawn nasca");
    assert!(human.status.success());
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("git exclude: (git not found"), "{stdout}");
    assert!(!stdout.contains("not a git repository"), "{stdout}");
}

#[cfg(unix)]
#[test]
pub(super) fn init_skips_non_executable_git_earlier_on_path() {
    // A `git` this user cannot execute comes first on PATH (a stale copy
    // without the execute bit). As with execvp, the search must go on to
    // the real git instead of reporting git as missing.
    use std::os::unix::fs::PermissionsExt;
    let (dir, repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    for args in [
        &["init", "-q"][..],
        &["add", "-A"][..],
        &[
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=T",
            "commit",
            "-q",
            "-m",
            "initial",
        ][..],
    ] {
        let output = hermetic_git_env(Command::new("git").arg("-C").arg(&repo).args(args), &home)
            .output()
            .expect("spawn git");
        assert!(output.status.success(), "git {args:?}");
    }
    let stale_bin = dir.path().join("stale-bin");
    fs::create_dir_all(&stale_bin).expect("stale bin");
    let stale_git = stale_bin.join("git");
    fs::write(&stale_git, "#!/bin/sh\nexit 1\n").expect("write stale git");
    fs::set_permissions(&stale_git, fs::Permissions::from_mode(0o644)).expect("chmod");
    let mut search_path = stale_bin.into_os_string();
    search_path.push(":");
    search_path.push(std::env::var_os("PATH").unwrap_or_default());

    let output = hermetic_git_env(
        nasca_command()
            .args(["init", repo_str(&repo), "--json"])
            .env("PATH", &search_path),
        &home,
    )
    .output()
    .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert_eq!(json["git_exclude"]["state"], "added", "{json}");
    assert_eq!(
        json["git_commit"].as_str().map(str::len),
        Some(40),
        "{json}"
    );
}

#[test]
pub(super) fn init_respects_user_git_ceiling_directories() {
    // GIT_CEILING_DIRECTORIES is a user safety setting: Nasca clears
    // GIT_DIR-style variables but keeps it, so a root below the ceiling is
    // not treated as part of the repository above it and that repository's
    // info/exclude is left alone.
    let (dir, _repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    let outer = dir.path().join("outer");
    let inner = outer.join("projects").join("svc");
    fs::create_dir_all(&inner).expect("inner");
    let output = hermetic_git_env(
        Command::new("git")
            .arg("-C")
            .arg(&outer)
            .args(["init", "-q"]),
        &home,
    )
    .output()
    .expect("spawn git");
    assert!(output.status.success());
    let outer_exclude = outer.join(".git/info/exclude");
    let before = fs::read(&outer_exclude).ok();

    let ceiling = fs::canonicalize(outer.join("projects")).expect("canonical ceiling");
    let output = hermetic_git_env(
        nasca_command().args(["init", inner.to_str().expect("utf8"), "--json"]),
        &home,
    )
    .env("GIT_CEILING_DIRECTORIES", &ceiling)
    .output()
    .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert_eq!(json["git_exclude"]["state"], "not_git_repo", "{json}");
    assert_eq!(fs::read(&outer_exclude).ok(), before);

    // Control: without that ceiling the enclosing repository is found and
    // its exclude file (outside the root) is the one reported and written.
    let output = hermetic_git_env(
        nasca_command().args(["init", inner.to_str().expect("utf8"), "--json"]),
        &home,
    )
    .output()
    .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert_eq!(json["git_exclude"]["state"], "added", "{json}");
    assert_eq!(
        json["git_exclude"]["path"].as_str().map(PathBuf::from),
        Some(
            fs::canonicalize(outer.join(".git/info"))
                .expect("canonical info")
                .join("exclude")
        ),
        "{json}"
    );
}
