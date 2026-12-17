//! Resolve bare program names (`vimanam`, `git`) to absolute paths.
//!
//! `Command::new("name")` searches `PATH` the way `execvp` does, where an
//! empty or `.` entry means the current directory. Nasca's working directory
//! is usually the repository it documents, which an agent can write, so a
//! planted `./git` or `./vimanam` would run. These helpers search only the
//! absolute directories of `PATH`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Turn a bare program name into an absolute path found on `search_path`.
///
/// Values that are not a bare name (anything with a path separator, a drive
/// prefix or `:`) are returned unchanged: they were set by the human who
/// started Nasca (for example `nasca mcp --vimanam-bin`). A bare name is looked up only in the absolute
/// directories of `search_path`, so an empty or relative `PATH` entry (which
/// `execvp` would treat as the current directory, i.e. the repository) is
/// never used. A name that is not found becomes a path under the filesystem
/// root that does not exist, so spawning it fails the same way as when the
/// program is not installed, instead of falling back to `execvp`'s own
/// search.
pub(crate) fn resolve_program_on_path(program: &Path, search_path: Option<&OsStr>) -> PathBuf {
    let Some(name) = bare_program_name(program) else {
        return program.to_path_buf();
    };
    find_on_path(name, search_path)
        .unwrap_or_else(|| Path::new(std::path::MAIN_SEPARATOR_STR).join(name))
}

/// `Some(name)` when `program` is a single plain file name: one normal
/// component, no `/`, `\` or `:` (so no Windows drive prefix or stream).
fn bare_program_name(program: &Path) -> Option<&str> {
    let name = program.to_str()?;
    let mut components = program.components();
    let single_normal = matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    );
    (single_normal && !name.is_empty() && !name.contains(['/', '\\', ':'])).then_some(name)
}

/// Find an executable file named `name` in the absolute directories of
/// `search_path`, in `PATH` order.
///
/// A candidate this process cannot run (no execute permission for this user,
/// a directory, a dangling link) is skipped and the search continues with the
/// next entry, as `execvp` does.
pub(crate) fn find_on_path(name: &str, search_path: Option<&OsStr>) -> Option<PathBuf> {
    find_candidates_on_path(&candidate_file_names(name), search_path)
}

/// The first `dir/candidate` (absolute `PATH` directories in order, then
/// `candidates` in order within each) that this process can run.
fn find_candidates_on_path(candidates: &[String], search_path: Option<&OsStr>) -> Option<PathBuf> {
    let search_path = search_path?;
    std::env::split_paths(search_path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| candidates.iter().map(move |candidate| dir.join(candidate)))
        .find(|path| is_executable_file(path))
}

/// File names to try in each `PATH` directory: on Unix just `name`.
#[cfg(not(windows))]
fn candidate_file_names(name: &str) -> Vec<String> {
    vec![name.to_owned()]
}

/// File names to try in each `PATH` directory, the way `CreateProcess` and
/// `cmd.exe` resolve a command: see [`windows_candidates`].
#[cfg(windows)]
fn candidate_file_names(name: &str) -> Vec<String> {
    windows_candidates(name, std::env::var_os("PATHEXT").as_deref())
}

/// The extensions `std::process::Command` can spawn on Windows, in the
/// default `PATHEXT` order: PE images (`.COM`, `.EXE`) are started directly
/// and batch files (`.BAT`, `.CMD`) through `cmd.exe`. Every other `PATHEXT`
/// kind (`.VBS`, `.JS`, `.WSF`, `.MSC`, `.PY`, ...) is opened by a shell
/// association, which `CreateProcessW` does not do: it fails with
/// `ERROR_BAD_EXE_FORMAT`.
#[cfg(any(windows, test))]
const SPAWNABLE_EXTENSIONS: [&str; 4] = [".COM", ".EXE", ".BAT", ".CMD"];

/// Whether `ext` (with or without the leading `.`) is one of
/// [`SPAWNABLE_EXTENSIONS`], ignoring ASCII case.
#[cfg(any(windows, test))]
fn is_spawnable_extension(ext: &str) -> bool {
    let ext = ext.strip_prefix('.').unwrap_or(ext);
    SPAWNABLE_EXTENSIONS
        .iter()
        .any(|known| known[1..].eq_ignore_ascii_case(ext))
}

/// The extensions to try for an extensionless name: the entries of
/// `pathext` that [`SPAWNABLE_EXTENSIONS`] allows, in `PATHEXT` order and
/// spelling, without duplicates. When `PATHEXT` is unset, not Unicode, or
/// lists none of them, [`SPAWNABLE_EXTENSIONS`] is used in its default order.
#[cfg(any(windows, test))]
fn pathext_list(pathext: Option<&OsStr>) -> Vec<String> {
    let mut exts: Vec<String> = Vec::new();
    for ext in pathext
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
    {
        if ext.len() > 1
            && ext.starts_with('.')
            && is_spawnable_extension(ext)
            && !exts.iter().any(|seen| seen.eq_ignore_ascii_case(ext))
        {
            exts.push(ext.to_owned());
        }
    }
    if exts.is_empty() {
        SPAWNABLE_EXTENSIONS
            .iter()
            .map(|&ext| ext.to_owned())
            .collect()
    } else {
        exts
    }
}

/// Windows candidates for `name`.
///
/// - An extensionless name (`git`) is tried with each extension from
///   [`pathext_list`] in order (`git.COM`, `git.EXE`, ...). The bare
///   extensionless file is never a candidate: Windows cannot execute it
///   (npm-style shell shims are extensionless). Nor is `git.js` or `git.vbs`,
///   even when `PATHEXT` lists them, because `Command` cannot spawn them; a
///   `PATH` directory holding only such files is passed over for later ones.
/// - A name that already ends in a spawnable extension (`git.exe`) is tried
///   as is.
/// - Any other extension (`tool.js`) yields no candidate.
#[cfg(any(windows, test))]
fn windows_candidates(name: &str, pathext: Option<&OsStr>) -> Vec<String> {
    match Path::new(name).extension().and_then(OsStr::to_str) {
        None => pathext_list(pathext)
            .iter()
            .map(|ext| format!("{name}{ext}"))
            .collect(),
        Some(ext) if is_spawnable_extension(ext) => vec![name.to_owned()],
        Some(_) => Vec::new(),
    }
}

/// Whether this process may execute `path`: a regular file (after following
/// symlinks) for which `access(path, X_OK)` succeeds. This is the check
/// `execvp` effectively makes, so a file with only another user's or group's
/// execute bit (mode `0010` owned by someone else's group, say) is skipped.
#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if !std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return false;
    }
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is a valid NUL-terminated string that outlives the
    // call; `access` only reads it.
    unsafe { libc::access(c_path.as_ptr(), libc::X_OK) == 0 }
}

/// On Windows every candidate carries an extension `Command` can spawn
/// (see [`windows_candidates`]), so a regular file is runnable.
#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;

    use tempfile::tempdir;

    #[cfg(unix)]
    fn write_executable(dir: &Path, name: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        fs::write(&path, "#!/bin/sh\nexit 0\n").expect("write executable");
        let mut permissions = fs::metadata(&path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).expect("chmod");
        path
    }

    #[cfg(unix)]
    #[test]
    fn bare_program_names_resolve_only_through_absolute_path_entries() {
        let bin_dir = tempdir().expect("bin dir");
        let on_path = write_executable(bin_dir.path(), "vimanam");
        fs::write(bin_dir.path().join("not-executable"), "data").expect("write");

        // Bare name found in an absolute PATH dir: absolute path.
        let search_path = std::env::join_paths([bin_dir.path()]).expect("join PATH");
        assert_eq!(
            resolve_program_on_path(Path::new("vimanam"), Some(&search_path)),
            on_path
        );

        // Empty and relative PATH entries are skipped even when the
        // relative directory holds a matching executable.
        let cwd_dir = tempdir().expect("cwd dir");
        let relative = write_executable(cwd_dir.path(), "vimanam");
        // A relative PATH entry that really points at `cwd_dir` from the
        // test's current directory (`../..` up to `/`, then back down).
        let depth = std::env::current_dir()
            .expect("cwd")
            .components()
            .count()
            .saturating_sub(1);
        let relative_entry = format!(
            "{}{}",
            "../".repeat(depth),
            cwd_dir
                .path()
                .strip_prefix("/")
                .expect("absolute temp dir")
                .display()
        );
        assert!(Path::new(&relative_entry).join("vimanam").is_file());
        let search_path = std::ffi::OsString::from(format!("::.:{relative_entry}"));
        let resolved = resolve_program_on_path(Path::new("vimanam"), Some(&search_path));
        assert!(resolved.is_absolute(), "{resolved:?}");
        assert_ne!(resolved, relative);
        assert!(
            !resolved.exists(),
            "unresolved names must not exist: {resolved:?}"
        );

        // Not found, non-executable, or no PATH at all: a non-existent
        // absolute path, so the check degrades to "not found".
        for (name, search) in [
            ("missing", Some(bin_dir.path().as_os_str())),
            ("not-executable", Some(bin_dir.path().as_os_str())),
            ("vimanam", None),
        ] {
            let resolved = resolve_program_on_path(Path::new(name), search);
            assert!(resolved.is_absolute(), "{name}: {resolved:?}");
            assert!(!resolved.exists(), "{name}: {resolved:?}");
        }

        // Non-bare values (set by the server's operator) pass through.
        for value in ["/opt/vimanam", "bin/vimanam", "./vimanam", "C:vimanam"] {
            assert_eq!(
                resolve_program_on_path(Path::new(value), Some(&search_path)),
                PathBuf::from(value)
            );
        }
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    }

    #[cfg(unix)]
    #[test]
    fn candidates_this_process_cannot_execute_are_skipped_for_later_path_entries() {
        // Earlier PATH entries hold a `vimanam` that `execvp` would skip: a
        // directory, a file with no execute bit, and (unless running as
        // root, which may execute any file with an x bit) a mode 0010 file
        // whose only execute bit is for the group class, which this owner
        // does not get. The search must go on to the runnable one.
        let as_directory = tempdir().expect("dir entry");
        fs::create_dir(as_directory.path().join("vimanam")).expect("mkdir");
        set_mode(&as_directory.path().join("vimanam"), 0o755);

        let not_executable = tempdir().expect("0644 entry");
        let path = write_executable(not_executable.path(), "vimanam");
        set_mode(&path, 0o644);

        let group_only = tempdir().expect("0010 entry");
        let path = write_executable(group_only.path(), "vimanam");
        set_mode(&path, 0o010);

        let real = tempdir().expect("real entry");
        let expected = write_executable(real.path(), "vimanam");

        let search_path = std::env::join_paths([
            as_directory.path(),
            not_executable.path(),
            group_only.path(),
            real.path(),
        ])
        .expect("join PATH");
        // SAFETY: geteuid has no preconditions.
        let is_root = unsafe { libc::geteuid() } == 0;
        if is_root {
            eprintln!("note: running as root; mode 0010 is executable, entry not asserted");
            let search_path =
                std::env::join_paths([as_directory.path(), not_executable.path(), real.path()])
                    .expect("join PATH");
            assert_eq!(
                resolve_program_on_path(Path::new("vimanam"), Some(&search_path)),
                expected
            );
            return;
        }
        assert!(!is_executable_file(&group_only.path().join("vimanam")));
        assert_eq!(
            resolve_program_on_path(Path::new("vimanam"), Some(&search_path)),
            expected
        );
        // With no runnable candidate at all, the name is not found.
        let search_path = std::env::join_paths([
            as_directory.path(),
            not_executable.path(),
            group_only.path(),
        ])
        .expect("join PATH");
        assert_eq!(find_on_path("vimanam", Some(&search_path)), None);
    }

    /// The `PATHEXT` a stock Windows install has, plus the `.PY;.PYW` the
    /// Python installer adds.
    const STOCK_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC;.PY;.PYW";

    #[test]
    fn windows_candidates_follow_pathext_and_never_use_extensionless_files() {
        // Default order when PATHEXT is unset, empty, or names nothing
        // spawnable.
        for pathext in [
            None,
            Some(OsStr::new("")),
            Some(OsStr::new(" ")),
            Some(OsStr::new(".JS;.VBS;.PY")),
        ] {
            assert_eq!(
                windows_candidates("git", pathext),
                ["git.COM", "git.EXE", "git.BAT", "git.CMD"],
                "{pathext:?}"
            );
        }
        // The stock PATHEXT keeps only what `Command` can spawn: `.VBS`,
        // `.JS`, `.WSF`, `.MSC`, `.PY` and the rest are dropped.
        assert_eq!(
            windows_candidates("git", Some(OsStr::new(STOCK_PATHEXT))),
            ["git.COM", "git.EXE", "git.BAT", "git.CMD"]
        );
        assert_eq!(
            windows_candidates("git", Some(&OsStr::new(STOCK_PATHEXT).to_ascii_lowercase())),
            ["git.com", "git.exe", "git.bat", "git.cmd"]
        );
        // A configured PATHEXT keeps its own order and spelling; junk,
        // duplicate and unspawnable entries drop.
        assert_eq!(
            windows_candidates(
                "vimanam",
                Some(OsStr::new(".EXE;;.CMD;JS;.VBS;.js;.exe; .Bat "))
            ),
            ["vimanam.EXE", "vimanam.CMD", "vimanam.Bat"]
        );
        // An explicit spawnable extension is tried as is (case-insensitive),
        // whatever PATHEXT says.
        assert_eq!(windows_candidates("git.exe", None), ["git.exe"]);
        assert_eq!(windows_candidates("tool.Cmd", None), ["tool.Cmd"]);
        assert_eq!(
            windows_candidates("tool.bat", Some(OsStr::new(".EXE"))),
            ["tool.bat"]
        );
        // Other extensions cannot be spawned: no candidate, even when listed
        // in PATHEXT.
        for name in ["tool.js", "git.vbs", "git.py", "tool.msc"] {
            assert!(
                windows_candidates(name, Some(OsStr::new(STOCK_PATHEXT))).is_empty(),
                "{name}"
            );
        }
    }

    /// Write a file this process can run: mode 0755 on Unix, a plain file
    /// elsewhere.
    fn write_runnable(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, "").expect("write candidate");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        path
    }

    #[test]
    fn windows_search_skips_unspawnable_pathext_files_for_later_path_entries() {
        // The first PATH directory holds only kinds `Command` cannot spawn
        // (all listed in the stock PATHEXT, and runnable files as far as the
        // filesystem is concerned); the second holds `git.EXE`.
        let first = tempdir().expect("first entry");
        for name in ["git", "git.JS", "git.VBS", "git.WSF", "git.MSC", "git.PY"] {
            write_runnable(first.path(), name);
        }
        let second = tempdir().expect("second entry");
        let expected = write_runnable(second.path(), "git.EXE");

        let candidates = windows_candidates("git", Some(OsStr::new(STOCK_PATHEXT)));
        let search_path = std::env::join_paths([first.path(), second.path()]).expect("join PATH");
        assert_eq!(
            find_candidates_on_path(&candidates, Some(&search_path)),
            Some(expected)
        );
        // With only the unspawnable directory on PATH: not found.
        let search_path = std::env::join_paths([first.path()]).expect("join PATH");
        assert_eq!(
            find_candidates_on_path(&candidates, Some(&search_path)),
            None
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_lookup_prefers_spawnable_matches_in_path_order() {
        // Passes with the stock PATHEXT (which lists `.JS`, `.VBS`, ...):
        // the live PATHEXT is intersected with `.COM;.EXE;.BAT;.CMD`.
        let first = tempdir().expect("first entry");
        // Neither an extensionless shim nor a script kind `Command` cannot
        // spawn is a candidate, even though PATHEXT may list them.
        fs::write(first.path().join("vimanam"), "#!/bin/sh\n").expect("write shim");
        fs::write(first.path().join("vimanam.js"), "").expect("write js");
        fs::write(first.path().join("vimanam.vbs"), "").expect("write vbs");
        let second = tempdir().expect("second entry");
        fs::write(second.path().join("vimanam.cmd"), "@echo off\r\n").expect("write cmd");
        fs::write(second.path().join("vimanam.exe"), "").expect("write exe");
        let third = tempdir().expect("third entry");
        fs::write(third.path().join("vimanam.com"), "").expect("write com");

        let search_path =
            std::env::join_paths([first.path(), second.path(), third.path()]).expect("join PATH");
        let resolved = resolve_program_on_path(Path::new("vimanam"), Some(&search_path));
        // The first PATH entry with a spawnable match wins; within it, the
        // first matching extension in (filtered) PATHEXT order.
        assert_eq!(resolved.parent(), Some(second.path()));
        let first_ext = candidate_file_names("vimanam")
            .into_iter()
            .find(|name| second.path().join(name).is_file())
            .expect("a spawnable candidate in the second entry");
        assert!(
            resolved
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(&first_ext)),
            "{resolved:?} vs {first_ext}"
        );

        // Only the shim and script kinds: not found (a non-existent path).
        let search_path = std::env::join_paths([first.path()]).expect("join PATH");
        let resolved = resolve_program_on_path(Path::new("vimanam"), Some(&search_path));
        assert!(!resolved.exists(), "{resolved:?}");

        // Relative entries are still never searched.
        let search_path = std::ffi::OsString::from(".;vimanam-dir");
        assert_eq!(find_on_path("vimanam", Some(&search_path)), None);
    }
}
