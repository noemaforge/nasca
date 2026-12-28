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
mod tests;
