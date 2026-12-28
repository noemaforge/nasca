use super::*;

#[test]
fn path_translation_round_trips_under_prefix() {
    let repo = GitRepo {
        top_level: PathBuf::from("/repo"),
        prefix: vec!["services".to_owned(), "api".to_owned()],
        location: Location::TrackedSubdir(vec!["services".to_owned(), "api".to_owned()]),
    };
    assert_eq!(repo.prefix(), "services/api/");
    assert_eq!(repo.to_git_path("src/lib.rs"), "services/api/src/lib.rs");
    assert_eq!(
        repo.to_root_path("services/api/src/lib.rs").as_deref(),
        Some("src/lib.rs")
    );
    assert_eq!(repo.to_root_path("services/web/src/lib.rs"), None);
    assert_eq!(repo.to_root_path("services/apix/lib.rs"), None);
    assert_eq!(repo.pathspec(), vec!["--", "services/api/"]);
    assert_eq!(
        repo.scope_paths([
            "README.md",
            "services/api",
            "services/api/src/lib.rs",
            "services/apix/lib.rs",
            "",
        ]),
        vec!["src/lib.rs"]
    );
    let top = GitRepo::at_top_level(Path::new("/repo"));
    assert_eq!(top.to_git_path("a.rs"), "a.rs");
    assert_eq!(top.to_root_path("a.rs").as_deref(), Some("a.rs"));
    assert!(top.pathspec().is_empty());
}

#[test]
fn untracked_message_names_root_and_repository() {
    let message = RootRefused {
        root: PathBuf::from("/outer/copy"),
        top_level: Some(PathBuf::from("/outer")),
        prefix: "copy/".to_owned(),
        reason: Refusal::Ignored,
        revision: None,
    }
    .to_string();
    assert!(message.contains("/outer/copy"), "{message}");
    assert!(message.contains("repository at /outer"), "{message}");
    assert!(message.contains("tracks nothing under copy"), "{message}");
}

#[test]
fn filter_driver_names_are_read_whole() {
    let stdout = b"filter.a=b.clean\ntouch x; cat\0filter.with.dots.smudge\ncat\0\
filter.sp ace \"q\".process\nx\0filter.Evil.required\ntrue\0filter.multi.clean\nline1\nline2\0";
    let drivers: Vec<String> = parse_filter_drivers(stdout)
        .into_iter()
        .map(|name| String::from_utf8(name).expect("utf-8"))
        .collect();
    assert_eq!(
        drivers,
        vec!["Evil", "a=b", "multi", "sp ace \"q\"", "with.dots"]
    );
    assert_eq!(
        filter_key(b"a=b", "clean"),
        std::ffi::OsString::from("filter.a=b.clean")
    );
}

#[test]
fn refusal_codes_and_messages() {
    let refusal = |reason| RootRefused {
        root: PathBuf::from("/outer/svc"),
        top_level: Some(PathBuf::from("/outer")),
        prefix: "svc/".to_owned(),
        reason,
        revision: Some("abc".to_owned()),
    };
    assert_eq!(
        refusal(Refusal::TrackingUnknown).code(),
        "repo_root_unknown"
    );
    for reason in [
        Refusal::Ignored,
        Refusal::NotInIndex,
        Refusal::AbsentFromRevision,
        Refusal::UninitializedSubmodule,
    ] {
        assert_eq!(refusal(reason).code(), "repo_root_untracked");
    }
    assert!(
        refusal(Refusal::UninitializedSubmodule)
            .to_string()
            .contains("git submodule update --init -- svc")
    );
    assert!(
        refusal(Refusal::AbsentFromRevision)
            .to_string()
            .contains("revision abc has no svc directory")
    );
}

#[cfg(unix)]
#[test]
fn export_tree_writes_only_the_prefix_subtree_without_a_checkout() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let top = fs::canonicalize(dir.path()).expect("canonical");
    let git = |args: &[&str]| {
        let output = git_command(&top)
            .args(["-c", "user.name=t", "-c", "user.email=t@e"])
            .args(args)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    git(&["init", "-q"]);
    fs::create_dir_all(top.join("svc/bin")).expect("mkdir");
    fs::create_dir_all(top.join("other")).expect("mkdir");
    fs::write(top.join("svc/bin/run.sh"), "#!/bin/sh\n").expect("write");
    fs::set_permissions(
        top.join("svc/bin/run.sh"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod");
    std::os::unix::fs::symlink("bin/run.sh", top.join("svc/link")).expect("symlink");
    fs::write(top.join("svc/a b.rs"), "fn a() {}\n").expect("write");
    fs::write(top.join("other/x.rs"), "fn x() {}\n").expect("write");
    // A filter that would have to run on any checkout of `*.rs`.
    fs::write(top.join(".gitattributes"), "*.rs filter=never\n").expect("write");
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "i"]);
    let commit = git(&["rev-parse", "HEAD"]);
    git(&["config", "filter.never.smudge", "false"]);
    git(&["config", "filter.never.clean", "false"]);
    git(&["config", "filter.never.required", "true"]);
    let repo = GitRepo {
        top_level: top.clone(),
        prefix: vec!["svc".to_owned()],
        location: Location::TrackedSubdir(vec!["svc".to_owned()]),
    };
    let out = top.join("export");
    fs::create_dir_all(&out).expect("mkdir");
    repo.export_tree(&commit, &out).expect("export");
    let mut files: Vec<String> = Vec::new();
    for entry in walk(&out) {
        files.push(
            entry
                .strip_prefix(&out)
                .expect("inside")
                .to_string_lossy()
                .into_owned(),
        );
    }
    files.sort();
    assert_eq!(files, vec!["a b.rs", "bin/run.sh", "link"]);
    assert_eq!(
        fs::read_to_string(out.join("a b.rs")).expect("read"),
        "fn a() {}\n"
    );
    let mode = fs::metadata(out.join("bin/run.sh"))
        .expect("meta")
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111, "executable bit kept");
    assert_eq!(
        fs::read_link(out.join("link")).expect("link"),
        PathBuf::from("bin/run.sh")
    );
}

#[cfg(unix)]
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).expect("read_dir") {
        let path = entry.expect("entry").path();
        if fs::symlink_metadata(&path).expect("meta").is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}
