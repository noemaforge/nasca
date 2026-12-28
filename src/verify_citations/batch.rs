use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

use crate::io::git_repo::GitRepo;

use super::MAX_BATCH_HEADER_BYTES;
use super::git::bound_git_message;
use super::types::VerifyCitationsError;

/// One persistent `git cat-file --batch` connection for all repo-wide scans.
/// Blob bytes are bounded by the response size and the scan limit; the child is
/// killed and reaped on every return path.
pub(super) struct BatchBlobReader {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl BatchBlobReader {
    pub(super) fn spawn(repo: &GitRepo) -> Result<Self, VerifyCitationsError> {
        let mut child = repo
            .command()
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // A long-running child cannot have its stderr drained only after a
            // failed response without risking a full-pipe deadlock. Protocol
            // errors below carry the deterministic failure detail instead.
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| VerifyCitationsError::Git {
                operation: "cat-file",
                message: bound_git_message(format!("could not run git cat-file --batch: {err}")),
            })?;
        let stdin = child.stdin.take().expect("batch stdin was piped");
        let stdout = child.stdout.take().expect("batch stdout was piped");
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: BufReader::new(stdout),
        })
    }

    pub(super) fn read_blob(
        &mut self,
        object: &str,
        max_bytes: u64,
    ) -> Result<Option<Vec<u8>>, VerifyCitationsError> {
        let stdin = self.stdin.as_mut().expect("batch stdin remains open");
        stdin
            .write_all(object.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
            .map_err(|err| batch_git_error(format!("could not request object {object}: {err}")))?;
        read_batch_blob(&mut self.stdout, object, max_bytes)
    }
}

impl Drop for BatchBlobReader {
    fn drop(&mut self) {
        // Closing stdin lets real git exit normally; kill also handles a broken
        // or malicious replacement. Always wait so no zombie survives a scan.
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn batch_git_error(message: String) -> VerifyCitationsError {
    VerifyCitationsError::Git {
        operation: "cat-file",
        message: bound_git_message(format!("git cat-file --batch: {message}")),
    }
}

/// Read one `--batch` response. Oversize payloads are drained into a sink so
/// the next response stays aligned without ever allocating the blob.
pub(super) fn read_batch_blob(
    reader: &mut impl BufRead,
    object: &str,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, VerifyCitationsError> {
    let header = read_batch_header(reader)?;
    let header = std::str::from_utf8(&header)
        .map_err(|_| batch_git_error("response header is not UTF-8".to_owned()))?;
    let mut fields = header.split_ascii_whitespace();
    let response_object = fields.next().unwrap_or_default();
    if response_object != object {
        return Err(batch_git_error(format!(
            "response object {response_object:?} does not match requested object {object:?}"
        )));
    }
    let kind = fields
        .next()
        .ok_or_else(|| batch_git_error("response header has no object type".to_owned()))?;
    if kind == "missing" {
        return Err(batch_git_error(format!("object {object} is missing")));
    }
    if kind != "blob" {
        return Err(batch_git_error(format!(
            "object {object} has unexpected type {kind:?}"
        )));
    }
    let size = fields
        .next()
        .ok_or_else(|| batch_git_error("response header has no blob size".to_owned()))?
        .parse::<u64>()
        .map_err(|_| batch_git_error("response header has an invalid blob size".to_owned()))?;
    if fields.next().is_some() {
        return Err(batch_git_error(
            "response header has unexpected fields".to_owned(),
        ));
    }

    if size > max_bytes {
        let copied = io::copy(&mut reader.by_ref().take(size), &mut io::sink())
            .map_err(|err| batch_git_error(format!("could not skip oversize blob: {err}")))?;
        if copied != size {
            return Err(batch_git_error(format!(
                "truncated oversize blob: expected {size} bytes, read {copied}"
            )));
        }
        read_batch_content_newline(reader)?;
        return Ok(None);
    }

    let size = usize::try_from(size)
        .map_err(|_| batch_git_error("blob size does not fit in memory".to_owned()))?;
    let mut content = vec![0; size];
    reader
        .read_exact(&mut content)
        .map_err(|err| batch_git_error(format!("truncated blob content: {err}")))?;
    read_batch_content_newline(reader)?;
    Ok(Some(content))
}

fn read_batch_content_newline(reader: &mut impl BufRead) -> Result<(), VerifyCitationsError> {
    let mut newline = [0];
    reader
        .read_exact(&mut newline)
        .map_err(|err| batch_git_error(format!("missing blob terminator: {err}")))?;
    if newline != *b"\n" {
        return Err(batch_git_error(format!(
            "invalid blob terminator byte {:?}",
            newline[0]
        )));
    }
    Ok(())
}

fn read_batch_header(reader: &mut impl BufRead) -> Result<Vec<u8>, VerifyCitationsError> {
    let mut header = Vec::new();
    loop {
        let (consumed, complete) = {
            let available = reader
                .fill_buf()
                .map_err(|err| batch_git_error(format!("could not read response: {err}")))?;
            if available.is_empty() {
                return Err(batch_git_error(
                    "unexpected end of output while reading response header".to_owned(),
                ));
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let consumed = newline.map_or(available.len(), |index| index + 1);
            if header.len().saturating_add(consumed) > MAX_BATCH_HEADER_BYTES {
                return Err(batch_git_error("response header is too long".to_owned()));
            }
            header.extend_from_slice(&available[..consumed]);
            (consumed, newline.is_some())
        };
        reader.consume(consumed);
        if complete {
            header.pop();
            return Ok(header);
        }
    }
}
pub(super) fn rename_map_between(
    repo: &GitRepo,
    from: &str,
    target: &str,
) -> Result<BTreeMap<String, String>, VerifyCitationsError> {
    if from == target {
        return Ok(BTreeMap::new());
    }
    let ancestry = repo
        .command()
        .args(["merge-base", "--is-ancestor", from, target])
        .output()
        .map_err(|err| VerifyCitationsError::Git {
            operation: "merge-base",
            message: bound_git_message(format!("could not run git: {err}")),
        })?;
    if !ancestry.status.success() {
        return match ancestry.status.code() {
            Some(1) => Ok(BTreeMap::new()),
            _ => Err(VerifyCitationsError::Git {
                operation: "merge-base",
                message: bound_git_message(format!(
                    "git exited with {}: {}",
                    ancestry.status,
                    String::from_utf8_lossy(&ancestry.stderr).trim()
                )),
            }),
        };
    }
    let output = repo
        .command()
        .args([
            "--literal-pathspecs",
            "diff",
            "--find-renames",
            "--name-status",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            from,
            target,
        ])
        .args(repo.pathspec())
        .output()
        .map_err(|err| VerifyCitationsError::Git {
            operation: "diff",
            message: bound_git_message(format!("could not run git: {err}")),
        })?;
    if !output.status.success() {
        return Err(VerifyCitationsError::Git {
            operation: "diff",
            message: bound_git_message(format!(
                "git exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )),
        });
    }
    // Both sides lie under the prefix (the pathspec restricts the diff);
    // translate them to root-relative paths.
    Ok(parse_rename_status(&output.stdout)?
        .into_iter()
        .filter_map(|(old, new)| Some((repo.to_root_path(&old)?, repo.to_root_path(&new)?)))
        .collect())
}

fn malformed_rename_status(detail: impl Into<String>) -> VerifyCitationsError {
    VerifyCitationsError::Git {
        operation: "diff",
        message: bound_git_message(format!("malformed rename status output: {}", detail.into())),
    }
}

pub(super) fn parse_rename_status(
    stdout: &[u8],
) -> Result<BTreeMap<String, String>, VerifyCitationsError> {
    let mut renames = BTreeMap::new();
    if stdout.is_empty() {
        return Ok(renames);
    }
    let mut fields: Vec<&[u8]> = stdout.split(|byte| *byte == 0).collect();
    if !fields.last().is_some_and(|last| last.is_empty()) {
        return Err(malformed_rename_status("missing NUL terminator"));
    }
    fields.pop();
    let mut fields = fields.into_iter();
    while let Some(status_bytes) = fields.next() {
        if status_bytes.is_empty() {
            return Err(malformed_rename_status("empty status record"));
        }
        let status = std::str::from_utf8(status_bytes)
            .map_err(|_| malformed_rename_status("status is not UTF-8"))?;
        let kind = status
            .chars()
            .next()
            .ok_or_else(|| malformed_rename_status("empty status"))?;
        match kind {
            'A' | 'D' | 'M' | 'T' => {
                if status.len() != 1 {
                    return Err(malformed_rename_status(format!(
                        "unexpected status {status:?}"
                    )));
                }
                let path = fields
                    .next()
                    .filter(|path| !path.is_empty())
                    .ok_or_else(|| malformed_rename_status(format!("truncated {status} record")))?;
                let _ = path;
            }
            'R' | 'C' => {
                if !status[1..].chars().all(|ch| ch.is_ascii_digit()) {
                    return Err(malformed_rename_status(format!(
                        "unexpected status {status:?}"
                    )));
                }
                let old = fields
                    .next()
                    .filter(|path| !path.is_empty())
                    .ok_or_else(|| malformed_rename_status(format!("truncated {status} record")))?;
                let new = fields
                    .next()
                    .filter(|path| !path.is_empty())
                    .ok_or_else(|| malformed_rename_status(format!("truncated {status} record")))?;
                if kind == 'R' {
                    renames.insert(
                        String::from_utf8_lossy(old).into_owned(),
                        String::from_utf8_lossy(new).into_owned(),
                    );
                }
            }
            _ => {
                return Err(malformed_rename_status(format!(
                    "unknown status {status:?}"
                )));
            }
        }
    }
    Ok(renames)
}
