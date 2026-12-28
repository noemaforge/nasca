use super::helpers::*;
use super::*;

#[test]
fn init_adds_nasca_to_git_info_exclude_idempotently() {
    let Some((_dir, repo)) = committed_git_repo() else {
        return;
    };
    let exclude = repo.join(".git/info/exclude");
    fs::create_dir_all(repo.join(".nasca")).expect("mkdir .nasca");
    // Hermetic git: nothing ignores `.nasca/` before init.
    assert!(try_git_in(&repo, &["check-ignore", "-q", ".nasca/"]).is_none());
    // Existing content without a trailing newline is preserved.
    fs::create_dir_all(exclude.parent().expect("info dir")).expect("info dir");
    fs::write(&exclude, "# local rules\n*.swp").expect("seed exclude");

    App::init(&repo).expect("init");
    let status = exclude_workspace_from_git(&repo);
    let canonical_exclude = fs::canonicalize(&exclude).expect("canonical exclude");
    match &status {
        GitExcludeStatus::Added { path } => assert_eq!(
            fs::canonicalize(path).expect("canonical added path"),
            canonical_exclude
        ),
        other => panic!("expected Added, got {other:?}"),
    }
    let text = fs::read_to_string(&exclude).expect("read exclude");
    assert!(text.starts_with("# local rules\n*.swp\n"), "{text:?}");
    assert_eq!(count_pattern_lines(&exclude), 1);
    let porcelain = git_in(&repo, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(!porcelain.contains(".nasca"), "{porcelain}");

    // Second init: already ignored, no duplicate line.
    assert_eq!(
        exclude_workspace_from_git(&repo),
        GitExcludeStatus::AlreadyIgnored
    );
    assert_eq!(count_pattern_lines(&exclude), 1);
    // Pattern present but not effective for check-ignore is still not
    // duplicated by the file-level check.
    assert!(!append_exclude_pattern(&exclude).expect("append"));
    assert_eq!(count_pattern_lines(&exclude), 1);
}

#[test]
fn init_git_exclude_resolves_linked_worktree_common_dir() {
    let Some((dir, repo)) = committed_git_repo() else {
        return;
    };
    let worktree = dir.path().join("linked-worktree");
    git_in(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            worktree.to_str().expect("utf8"),
        ],
    );
    assert!(
        worktree.join(".git").is_file(),
        "linked worktree .git is a file"
    );
    fs::create_dir_all(worktree.join(".nasca")).expect("mkdir .nasca");
    assert!(try_git_in(&worktree, &["check-ignore", "-q", ".nasca/"]).is_none());
    let expected = git_in(&worktree, &["rev-parse", "--git-path", "info/exclude"]);
    let expected = worktree.join(expected.trim());
    // The common git directory's exclude file, not one under the
    // worktree's private `.git/worktrees/<name>/`.
    let common_exclude = fs::canonicalize(repo.join(".git/info"))
        .expect("canonical info dir")
        .join("exclude");
    match exclude_workspace_from_git(&worktree) {
        GitExcludeStatus::Added { path } => {
            assert!(path.is_absolute(), "{path:?}");
            assert_eq!(path, common_exclude);
            assert_eq!(
                fs::canonicalize(&path).expect("canonical path"),
                fs::canonicalize(&expected).expect("canonical expected")
            );
            assert_eq!(count_pattern_lines(&path), 1);
        }
        other => panic!("expected Added, got {other:?}"),
    }
    assert!(try_git_in(&worktree, &["check-ignore", "-q", ".nasca/"]).is_some());
    let porcelain = git_in(
        &worktree,
        &["status", "--porcelain", "--untracked-files=all"],
    );
    assert!(!porcelain.contains(".nasca"), "{porcelain}");
}

#[test]
fn init_git_exclude_from_subdirectory_root_reports_enclosing_repo_file() {
    // A root that is a subdirectory of a work tree (a monorepo service):
    // the exclude file is the enclosing repository's, outside the root,
    // and the reported path is normalized (no `..`).
    let Some((_dir, repo)) = committed_git_repo() else {
        return;
    };
    let service = repo.join("services").join("api");
    fs::create_dir_all(service.join(".nasca")).expect("mkdir service .nasca");
    let raw = git_in(&service, &["rev-parse", "--git-path", "info/exclude"]);
    assert!(raw.trim().starts_with(".."), "{raw}");
    let enclosing = fs::canonicalize(repo.join(".git"))
        .expect("canonical git dir")
        .join("info")
        .join("exclude");
    match exclude_workspace_from_git(&service) {
        GitExcludeStatus::Added { path } => {
            assert_eq!(path, enclosing);
            assert!(
                !path
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir)),
                "{path:?}"
            );
            assert!(!path.starts_with(fs::canonicalize(&service).expect("canonical")));
        }
        other => panic!("expected Added, got {other:?}"),
    }
    assert_eq!(count_pattern_lines(&enclosing), 1);
    let porcelain = git_in(&repo, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(!porcelain.contains(".nasca"), "{porcelain}");
}

#[test]
fn exclude_file_location_canonicalizes_the_git_dir_only() {
    let dir = tempdir().expect("tempdir");
    let root = dir.path().join("repo").join("sub");
    fs::create_dir_all(&root).expect("mkdir");
    fs::create_dir_all(dir.path().join("repo/.git")).expect("mkdir .git");
    let canonical_git = fs::canonicalize(dir.path().join("repo/.git")).expect("canonical");
    // `info/` does not exist yet: the git dir is canonicalized and
    // `info/exclude` appended.
    assert_eq!(
        exclude_file_location(&root, Path::new("../.git/info/exclude")),
        Ok(canonical_git.join("info").join("exclude"))
    );
    // Absolute input is kept absolute.
    assert_eq!(
        exclude_file_location(&root, &canonical_git.join("info/exclude")),
        Ok(canonical_git.join("info").join("exclude"))
    );
    // A missing git dir is a reported failure.
    assert!(exclude_file_location(&root, Path::new("../.nogit/info/exclude")).is_err());
    // `info/` itself is not resolved, even when it is a symlink: the
    // writer refuses it instead.
    #[cfg(unix)]
    {
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).expect("mkdir elsewhere");
        std::os::unix::fs::symlink(&elsewhere, dir.path().join("repo/.git/info"))
            .expect("symlink info");
        assert_eq!(
            exclude_file_location(&root, Path::new("../.git/info/exclude")),
            Ok(canonical_git.join("info").join("exclude"))
        );
    }
}

#[cfg(unix)]
#[test]
fn init_git_exclude_refuses_a_symlinked_exclude_file() {
    let Some((_dir, repo, outside)) = repo_with_outside_dir() else {
        return;
    };
    let info = repo.join(".git/info");
    fs::create_dir_all(&info).expect("info dir");
    let exclude = info.join("exclude");
    let _ = fs::remove_file(&exclude);
    // A user config file the link points at (cf. `~/.ssh/config`).
    let victim = outside.join("ssh_config");
    let original = "Host example\n  User me\n";
    fs::write(&victim, original).expect("write victim");
    std::os::unix::fs::symlink(&victim, &exclude).expect("symlink exclude");

    App::init(&repo).expect("init still succeeds");
    match exclude_workspace_from_git(&repo) {
        GitExcludeStatus::Failed { reason } => {
            assert!(reason.contains("symbolic link"), "{reason}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert_eq!(fs::read_to_string(&victim).expect("victim"), original);
    assert!(
        fs::symlink_metadata(&exclude)
            .expect("link")
            .file_type()
            .is_symlink()
    );

    // A dangling link is refused too, and its target is not created.
    fs::remove_file(&exclude).expect("rm link");
    let missing = outside.join("created-through-link");
    std::os::unix::fs::symlink(&missing, &exclude).expect("dangling symlink");
    assert!(matches!(
        exclude_workspace_from_git(&repo),
        GitExcludeStatus::Failed { .. }
    ));
    assert!(fs::symlink_metadata(&missing).is_err(), "{missing:?}");
}

#[cfg(unix)]
#[test]
fn init_git_exclude_refuses_a_symlinked_info_dir() {
    let Some((_dir, repo, outside)) = repo_with_outside_dir() else {
        return;
    };
    let info = repo.join(".git/info");
    let _ = fs::remove_dir_all(&info);
    // `info/` links to a directory outside the git dir that holds an
    // `exclude` file ...
    let victim = outside.join("exclude");
    let original = "# not git's\n";
    fs::write(&victim, original).expect("write victim");
    std::os::unix::fs::symlink(&outside, &info).expect("symlink info");
    match exclude_workspace_from_git(&repo) {
        GitExcludeStatus::Failed { reason } => {
            assert!(reason.contains("symbolic link"), "{reason}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert_eq!(fs::read_to_string(&victim).expect("victim"), original);

    // ... or none: nothing is created there either.
    fs::remove_file(&victim).expect("rm victim");
    assert!(matches!(
        exclude_workspace_from_git(&repo),
        GitExcludeStatus::Failed { .. }
    ));
    assert_eq!(fs::read_dir(&outside).expect("outside").count(), 0);

    // A dangling `info` link: `create_dir` does not follow it.
    fs::remove_file(&info).expect("rm info link");
    let missing = outside.join("made-through-link");
    std::os::unix::fs::symlink(&missing, &info).expect("dangling info link");
    assert!(matches!(
        exclude_workspace_from_git(&repo),
        GitExcludeStatus::Failed { .. }
    ));
    assert!(fs::symlink_metadata(&missing).is_err(), "{missing:?}");
}

#[cfg(unix)]
#[test]
fn append_exclude_pattern_refuses_links_and_non_regular_files_directly() {
    // The writer itself (not only `exclude_workspace_from_git`) refuses,
    // and the Unix open path (`O_NOFOLLOW`) agrees with the checks.
    let dir = tempdir().expect("tempdir");
    let info = dir.path().join("info");
    fs::create_dir(&info).expect("info");
    let target = dir.path().join("target");
    fs::write(&target, "keep\n").expect("target");
    let exclude = info.join("exclude");
    std::os::unix::fs::symlink(&target, &exclude).expect("symlink");
    assert!(append_exclude_pattern(&exclude).is_err());
    assert!(open_exclude_file(&info, exclude.file_name().expect("name")).is_err());
    assert_eq!(fs::read_to_string(&target).expect("target"), "keep\n");

    // A FIFO is not a regular file: refused without blocking.
    fs::remove_file(&exclude).expect("rm link");
    let c_path = std::ffi::CString::new(exclude.as_os_str().as_encoded_bytes()).expect("c path");
    // SAFETY: `c_path` is a valid NUL-terminated string for the call.
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o644) }, 0);
    assert!(append_exclude_pattern(&exclude).is_err());

    // A plain missing file under a real `info/` is created and written.
    fs::remove_file(&exclude).expect("rm fifo");
    assert!(append_exclude_pattern(&exclude).expect("append"));
    assert_eq!(count_pattern_lines(&exclude), 1);
    assert!(!append_exclude_pattern(&exclude).expect("append again"));
}

#[test]
fn init_git_exclude_reports_non_git_and_unwritable_without_failing() {
    let Some((_dir, repo)) = committed_git_repo() else {
        return;
    };
    let (_plain_dir, plain) = axum_repo();
    // GIT_CEILING_DIRECTORIES (hermetic_git_env) stops discovery at the
    // system temp dir, so this holds even when $TMPDIR is inside a work
    // tree.
    assert!(try_git_in(&plain, &["rev-parse", "--is-inside-work-tree"]).is_none());
    assert_eq!(
        exclude_workspace_from_git(&plain),
        GitExcludeStatus::NotGitRepo
    );

    fs::create_dir_all(repo.join(".nasca")).expect("mkdir .nasca");
    assert!(try_git_in(&repo, &["check-ignore", "-q", ".nasca/"]).is_none());
    // Make the exclude file unreadable as a file: init still succeeds and
    // the outcome is a reported failure, not an error.
    let exclude = repo.join(".git/info/exclude");
    let _ = fs::remove_file(&exclude);
    fs::create_dir_all(&exclude).expect("exclude as directory");
    App::init(&repo).expect("init still succeeds");
    assert!(matches!(
        exclude_workspace_from_git(&repo),
        GitExcludeStatus::Failed { .. }
    ));
}
