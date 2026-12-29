//! Isolated child-process execution for differential CLI probing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::CliProbeError;
use super::plan::{CliProbeStep, validate_relative_subpath};

/// Counter keeping isolated working directory names unique across concurrent
/// calls within the same process.
static WORKDIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// Maximum wait for stdout/stderr reader threads after killing a timed-out
/// child (prevents hanging if a grandchild process inherited the pipe).
const POST_KILL_DRAIN_MS: u64 = 200;

/// Captured result of running a single probe step against one CLI binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepExecution {
    /// Process exit code, or `None` if terminated by signal / timeout kill.
    pub exit_code: Option<i32>,
    /// Whether the step exceeded its timeout and was forcefully killed.
    pub timed_out: bool,
    /// Captured standard output bytes.
    pub stdout: Vec<u8>,
    /// Captured standard error bytes.
    pub stderr: Vec<u8>,
    /// Captured relative working-directory output files (POSIX `/`-separated
    /// paths) when file comparison is enabled for the step.
    pub output_files: BTreeMap<String, Vec<u8>>,
}

/// RAII guard for a per-invocation isolated working directory.
struct IsolatedWorkDir(PathBuf);

impl IsolatedWorkDir {
    fn create(work_root: Option<&Path>, step_id: &str) -> Result<Self, CliProbeError> {
        let base = match work_root {
            Some(root) => root.to_path_buf(),
            None => std::env::temp_dir(),
        };
        fs::create_dir_all(&base).map_err(|source| CliProbeError::Io {
            path: base.clone(),
            source,
        })?;
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let safe_id: String = step_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .take(32)
            .collect();

        for _ in 0..64 {
            let seq = WORKDIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("nasca-cli-probe-{pid}-{nanos}-{seq}-{safe_id}"));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(source) => {
                    return Err(CliProbeError::Io { path: dir, source });
                }
            }
        }

        Err(CliProbeError::Io {
            path: base,
            source: std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "could not allocate unique isolated working directory",
            ),
        })
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for IsolatedWorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Execute `step` against `binary` in a fresh isolated working directory.
///
/// If `step.fixture_dir` is set, its contents are copied into the working
/// directory before spawning `binary` (rejecting any symlink that escapes the
/// fixture directory). `work_root` controls where the temporary working
/// directory is created; when `None`, `std::env::temp_dir()` is used.
///
/// # Errors
///
/// Returns [`CliProbeError`] if the isolated directory cannot be prepared,
/// an unsafe symlink is encountered while copying fixtures or collecting
/// outputs, or the binary cannot be spawned.
pub fn run_cli_probe_step(
    binary: &Path,
    step: &CliProbeStep,
    timeout_ms: u64,
    work_root: Option<&Path>,
) -> Result<StepExecution, CliProbeError> {
    let workdir = IsolatedWorkDir::create(work_root, &step.id)?;
    let canon_workdir = fs::canonicalize(workdir.path()).map_err(|source| CliProbeError::Io {
        path: workdir.path().to_path_buf(),
        source,
    })?;

    if let Some(fixture_dir) = &step.fixture_dir {
        let canon_fixture = fs::canonicalize(fixture_dir).map_err(|source| CliProbeError::Io {
            path: fixture_dir.clone(),
            source,
        })?;
        let mut ancestors = BTreeSet::new();
        ancestors.insert(canon_fixture.clone());
        copy_dir_confined(
            &canon_fixture,
            &canon_fixture,
            &canon_workdir,
            &mut ancestors,
        )?;
    }

    let resolved_binary = resolve_executable_path(binary);
    let mut cmd = Command::new(&resolved_binary);
    cmd.args(&step.args)
        .current_dir(&canon_workdir)
        .envs(&step.env)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if step.stdin.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child = cmd.spawn().map_err(|source| CliProbeError::Spawn {
        binary: binary.to_path_buf(),
        step_id: step.id.clone(),
        source,
    })?;

    // Write stdin on a dedicated thread so large payloads cannot deadlock with
    // full stdout/stderr pipes.
    let stdin_handle = step.stdin.as_ref().and_then(|input| {
        let mut stdin = child.stdin.take()?;
        let bytes = input.as_bytes().to_vec();
        Some(thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
            drop(stdin);
        }))
    });

    // Drain stdout and stderr concurrently via channels so we can bound post-
    // kill wait time if a grandchild keeps a pipe open.
    let stdout_rx = child.stdout.take().map(spawn_pipe_reader);
    let stderr_rx = child.stderr.take().map(spawn_pipe_reader);

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let (exit_code, timed_out) = wait_with_timeout(&mut child, deadline, binary, &step.id)?;

    let drain_timeout = Duration::from_millis(POST_KILL_DRAIN_MS);
    let stdout = collect_pipe(stdout_rx, timed_out, drain_timeout);
    let stderr = collect_pipe(stderr_rx, timed_out, drain_timeout);

    if let Some(handle) = stdin_handle
        && !timed_out
    {
        let _ = handle.join();
    }

    let output_files = if step.should_compare_files() {
        collect_output_files(&canon_workdir, &step.id, &step.output_files)?
    } else {
        BTreeMap::new()
    };

    Ok(StepExecution {
        exit_code,
        timed_out,
        stdout,
        stderr,
        output_files,
    })
}

fn spawn_pipe_reader<R: Read + Send + 'static>(mut reader: R) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

fn collect_pipe(
    rx: Option<mpsc::Receiver<Vec<u8>>>,
    timed_out: bool,
    drain_timeout: Duration,
) -> Vec<u8> {
    let Some(rx) = rx else {
        return Vec::new();
    };
    if timed_out {
        rx.recv_timeout(drain_timeout).unwrap_or_default()
    } else {
        rx.recv().unwrap_or_default()
    }
}

fn wait_with_timeout(
    child: &mut std::process::Child,
    deadline: Instant,
    binary: &Path,
    step_id: &str,
) -> Result<(Option<i32>, bool), CliProbeError> {
    let mut sleep_ms = 2u64;
    loop {
        match child.try_wait().map_err(|source| CliProbeError::Spawn {
            binary: binary.to_path_buf(),
            step_id: step_id.to_owned(),
            source,
        })? {
            Some(status) => return Ok((status.code(), false)),
            None => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let status = child.wait().map_err(|source| CliProbeError::Spawn {
                        binary: binary.to_path_buf(),
                        step_id: step_id.to_owned(),
                        source,
                    })?;
                    return Ok((status.code(), true));
                }
                let remaining = deadline.saturating_duration_since(now);
                thread::sleep(Duration::from_millis(sleep_ms).min(remaining));
                sleep_ms = (sleep_ms * 2).min(20);
            }
        }
    }
}

fn resolve_executable_path(binary: &Path) -> PathBuf {
    if binary.is_absolute() {
        return binary.to_path_buf();
    }
    let has_separator = binary.components().count() > 1;
    if has_separator || binary.exists() {
        if let Ok(canon) = fs::canonicalize(binary) {
            return canon;
        }
        if let Ok(cwd) = std::env::current_dir() {
            return cwd.join(binary);
        }
    }
    binary.to_path_buf()
}

fn copy_dir_confined(
    root: &Path,
    src: &Path,
    dst: &Path,
    ancestors: &mut BTreeSet<PathBuf>,
) -> Result<(), CliProbeError> {
    let entries = fs::read_dir(src).map_err(|source| CliProbeError::Io {
        path: src.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| CliProbeError::Io {
            path: src.to_path_buf(),
            source,
        })?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let sym_meta = fs::symlink_metadata(&src_path).map_err(|source| CliProbeError::Io {
            path: src_path.clone(),
            source,
        })?;
        let file_type = sym_meta.file_type();
        if file_type.is_symlink() {
            let target = ensure_confined_symlink(root, &src_path, "fixture symlink")?;
            let target_meta = fs::metadata(&target).map_err(|source| CliProbeError::Io {
                path: target.clone(),
                source,
            })?;
            if target_meta.is_dir() {
                if !ancestors.insert(target.clone()) {
                    return Err(CliProbeError::UnsafePath {
                        path: src_path,
                        reason: "fixture directory symlink cycle detected".to_owned(),
                    });
                }
                fs::create_dir_all(&dst_path).map_err(|source| CliProbeError::Io {
                    path: dst_path.clone(),
                    source,
                })?;
                let res = copy_dir_confined(root, &target, &dst_path, ancestors);
                ancestors.remove(&target);
                res?;
            } else if target_meta.is_file() {
                fs::copy(&target, &dst_path).map_err(|source| CliProbeError::Io {
                    path: dst_path,
                    source,
                })?;
            }
        } else if file_type.is_dir() {
            let canon_dir = fs::canonicalize(&src_path).map_err(|source| CliProbeError::Io {
                path: src_path.clone(),
                source,
            })?;
            if !ancestors.insert(canon_dir.clone()) {
                return Err(CliProbeError::UnsafePath {
                    path: src_path,
                    reason: "fixture directory cycle detected".to_owned(),
                });
            }
            fs::create_dir_all(&dst_path).map_err(|source| CliProbeError::Io {
                path: dst_path.clone(),
                source,
            })?;
            let res = copy_dir_confined(root, &src_path, &dst_path, ancestors);
            ancestors.remove(&canon_dir);
            res?;
        } else if file_type.is_file() {
            fs::copy(&src_path, &dst_path).map_err(|source| CliProbeError::Io {
                path: dst_path,
                source,
            })?;
        }
    }
    Ok(())
}

fn collect_output_files(
    canon_workdir: &Path,
    step_id: &str,
    explicit: &[String],
) -> Result<BTreeMap<String, Vec<u8>>, CliProbeError> {
    let mut files = BTreeMap::new();
    if explicit.is_empty() {
        walk_output_files(canon_workdir, canon_workdir, &mut files)?;
    } else {
        for raw_rel in explicit {
            validate_relative_subpath(raw_rel, step_id)?;
            let normalized = normalize_rel_path(Path::new(raw_rel));
            let candidate = canon_workdir.join(raw_rel);
            let sym_meta = match fs::symlink_metadata(&candidate) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(source) => {
                    return Err(CliProbeError::Io {
                        path: candidate,
                        source,
                    });
                }
            };
            let target = if sym_meta.file_type().is_symlink() {
                ensure_confined_symlink(canon_workdir, &candidate, "output symlink")?
            } else {
                let canon = fs::canonicalize(&candidate).map_err(|source| CliProbeError::Io {
                    path: candidate.clone(),
                    source,
                })?;
                if !canon.starts_with(canon_workdir) {
                    return Err(CliProbeError::UnsafePath {
                        path: candidate,
                        reason: "output path escapes isolated working directory".to_owned(),
                    });
                }
                canon
            };
            let meta = fs::metadata(&target).map_err(|source| CliProbeError::Io {
                path: target.clone(),
                source,
            })?;
            if meta.is_file() {
                let bytes = fs::read(&target).map_err(|source| CliProbeError::Io {
                    path: target,
                    source,
                })?;
                files.insert(normalized, bytes);
            }
        }
    }
    Ok(files)
}

fn walk_output_files(
    canon_root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), CliProbeError> {
    let entries = fs::read_dir(dir).map_err(|source| CliProbeError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| CliProbeError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let sym_meta = fs::symlink_metadata(&path).map_err(|source| CliProbeError::Io {
            path: path.clone(),
            source,
        })?;
        let file_type = sym_meta.file_type();
        if file_type.is_symlink() {
            let target = ensure_confined_symlink(canon_root, &path, "output symlink")?;
            let meta = fs::metadata(&target).map_err(|source| CliProbeError::Io {
                path: target.clone(),
                source,
            })?;
            if meta.is_file() {
                let rel = path
                    .strip_prefix(canon_root)
                    .map_err(|_| CliProbeError::UnsafePath {
                        path: path.clone(),
                        reason: "output file is outside working directory".to_owned(),
                    })?;
                let bytes = fs::read(&target).map_err(|source| CliProbeError::Io {
                    path: target,
                    source,
                })?;
                out.insert(normalize_rel_path(rel), bytes);
            }
        } else if file_type.is_dir() {
            walk_output_files(canon_root, &path, out)?;
        } else if file_type.is_file() {
            let rel = path
                .strip_prefix(canon_root)
                .map_err(|_| CliProbeError::UnsafePath {
                    path: path.clone(),
                    reason: "output file is outside working directory".to_owned(),
                })?;
            let bytes = fs::read(&path).map_err(|source| CliProbeError::Io {
                path: path.clone(),
                source,
            })?;
            out.insert(normalize_rel_path(rel), bytes);
        }
    }
    Ok(())
}

fn ensure_confined_symlink(
    canon_root: &Path,
    symlink_path: &Path,
    kind: &str,
) -> Result<PathBuf, CliProbeError> {
    let target = fs::canonicalize(symlink_path).map_err(|_| CliProbeError::UnsafePath {
        path: symlink_path.to_path_buf(),
        reason: format!("{kind} target cannot be resolved safely"),
    })?;
    if !target.starts_with(canon_root) {
        return Err(CliProbeError::UnsafePath {
            path: symlink_path.to_path_buf(),
            reason: format!("{kind} escapes allowed root {}", canon_root.display()),
        });
    }
    Ok(target)
}

fn normalize_rel_path(rel: &Path) -> String {
    let parts: Vec<String> = rel
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    parts.join("/")
}
