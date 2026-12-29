//! Differential comparison of original vs ported CLI probe executions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::io::sha256::sha256_hex;

use super::CliProbeError;
use super::plan::{CliProbePlan, CliProbeStep, OutputCompareMode};
use super::runner::{StepExecution, run_cli_probe_step};

/// Comparison result for a single output stream (`stdout` or `stderr`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputDiff {
    /// Comparison mode used.
    pub mode: OutputCompareMode,
    /// Whether the two streams matched under `mode`.
    pub matched: bool,
    /// Explanation when `matched` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// SHA-256 hex digest of the original stream bytes.
    pub orig_sha256: String,
    /// SHA-256 hex digest of the ported stream bytes.
    pub port_sha256: String,
    /// Byte length of the original stream.
    pub orig_len: usize,
    /// Byte length of the ported stream.
    pub port_len: usize,
}

/// Kind of divergence between original and ported output files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileDiffKind {
    /// Present only in the ported working directory.
    Added,
    /// Present only in the original working directory.
    Removed,
    /// Present in both working directories with differing bytes.
    Modified,
}

/// Byte-level divergence record for a single relative output file path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// POSIX-normalized relative path inside the isolated working directory.
    pub path: String,
    /// Classification of the difference.
    pub kind: FileDiffKind,
    /// SHA-256 hex digest of the original file, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_sha256: Option<String>,
    /// SHA-256 hex digest of the ported file, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_sha256: Option<String>,
    /// Byte length of the original file, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_len: Option<usize>,
    /// Byte length of the ported file, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_len: Option<usize>,
}

/// Differential comparison result for one probe step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepDiff {
    /// Probe step ID.
    pub id: String,
    /// Logical command path associated with this step.
    pub command_path: Vec<String>,
    /// Whether the step passed every check.
    pub passed: bool,
    /// Whether the original binary timed out.
    pub orig_timed_out: bool,
    /// Whether the ported binary timed out.
    pub port_timed_out: bool,
    /// Optional expected exit code from the plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_exit: Option<i32>,
    /// Exit code from the original run (`None` on signal/timeout kill).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_exit_code: Option<i32>,
    /// Exit code from the ported run (`None` on signal/timeout kill).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_exit_code: Option<i32>,
    /// Whether exit codes matched (and matched `expect_exit` when configured).
    pub exit_matched: bool,
    /// Standard output comparison.
    pub stdout: OutputDiff,
    /// Standard error comparison.
    pub stderr: OutputDiff,
    /// Divergent output files (empty when matched or file comparison disabled).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_diffs: Vec<FileDiff>,
    /// Human-readable reasons for failure (empty when `passed` is `true`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failure_reasons: Vec<String>,
}

/// Complete differential CLI comparison report across all steps of a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliCompareReport {
    /// Path to the original binary.
    pub orig_bin: PathBuf,
    /// Path to the ported binary.
    pub port_bin: PathBuf,
    /// Total number of steps executed.
    pub total_steps: usize,
    /// Number of passing steps.
    pub passed_steps: usize,
    /// Number of failing steps.
    pub failed_steps: usize,
    /// Whether every step in the plan passed.
    pub all_passed: bool,
    /// Per-step diff results in plan order.
    pub steps: Vec<StepDiff>,
}

/// Compare captured original and ported executions for a single probe step.
#[must_use]
pub fn compare_step_runs(
    step: &CliProbeStep,
    orig: &StepExecution,
    port: &StepExecution,
) -> StepDiff {
    let mut failure_reasons = Vec::new();

    if orig.timed_out {
        failure_reasons.push("original binary timed out".to_owned());
    }
    if port.timed_out {
        failure_reasons.push("ported binary timed out".to_owned());
    }

    let exit_matched = if let Some(expected) = step.expect_exit {
        let orig_ok = orig.exit_code == Some(expected);
        let port_ok = port.exit_code == Some(expected);
        if !orig_ok {
            failure_reasons.push(format!(
                "original exit code {:?} did not match expected {expected}",
                orig.exit_code
            ));
        }
        if !port_ok {
            failure_reasons.push(format!(
                "ported exit code {:?} did not match expected {expected}",
                port.exit_code
            ));
        }
        orig_ok && port_ok
    } else if orig.exit_code != port.exit_code {
        failure_reasons.push(format!(
            "exit code mismatch: original {:?}, ported {:?}",
            orig.exit_code, port.exit_code
        ));
        false
    } else {
        true
    };

    let stdout = compare_stream("stdout", step.stdout_mode, &orig.stdout, &port.stdout);
    if !stdout.matched {
        let detail = stdout.reason.as_deref().unwrap_or("mismatch");
        failure_reasons.push(format!("stdout mismatch ({detail})"));
    }

    let stderr = compare_stream("stderr", step.stderr_mode, &orig.stderr, &port.stderr);
    if !stderr.matched {
        let detail = stderr.reason.as_deref().unwrap_or("mismatch");
        failure_reasons.push(format!("stderr mismatch ({detail})"));
    }

    let file_diffs = if step.should_compare_files() {
        diff_output_files(&orig.output_files, &port.output_files)
    } else {
        Vec::new()
    };
    if !file_diffs.is_empty() {
        let paths: Vec<&str> = file_diffs.iter().map(|d| d.path.as_str()).collect();
        failure_reasons.push(format!("output file mismatch: {}", paths.join(", ")));
    }

    let passed = !orig.timed_out
        && !port.timed_out
        && exit_matched
        && stdout.matched
        && stderr.matched
        && file_diffs.is_empty();

    StepDiff {
        id: step.id.clone(),
        command_path: step.command_path.clone(),
        passed,
        orig_timed_out: orig.timed_out,
        port_timed_out: port.timed_out,
        expect_exit: step.expect_exit,
        orig_exit_code: orig.exit_code,
        port_exit_code: port.exit_code,
        exit_matched,
        stdout,
        stderr,
        file_diffs,
        failure_reasons,
    }
}

/// Run every step in `plan` against both `orig_bin` and `port_bin` in isolated
/// working directories under `work_root` and return the structured comparison
/// report.
///
/// # Errors
///
/// Returns [`CliProbeError`] if preparing a working directory, copying a
/// fixture, collecting outputs, or spawning either binary fails. A behavioral
/// mismatch or timeout is recorded in the returned [`CliCompareReport`], not
/// returned as an error.
pub fn compare_cli_binaries(
    orig_bin: &Path,
    port_bin: &Path,
    plan: &CliProbePlan,
    work_root: Option<&Path>,
) -> Result<CliCompareReport, CliProbeError> {
    let timeout_ms = plan.effective_timeout_ms();
    let mut steps = Vec::with_capacity(plan.steps.len());

    for step in &plan.steps {
        let orig = run_cli_probe_step(orig_bin, step, timeout_ms, work_root)?;
        let port = run_cli_probe_step(port_bin, step, timeout_ms, work_root)?;
        steps.push(compare_step_runs(step, &orig, &port));
    }

    let total_steps = steps.len();
    let passed_steps = steps.iter().filter(|step| step.passed).count();
    let failed_steps = total_steps - passed_steps;

    Ok(CliCompareReport {
        orig_bin: orig_bin.to_path_buf(),
        port_bin: port_bin.to_path_buf(),
        total_steps,
        passed_steps,
        failed_steps,
        all_passed: failed_steps == 0,
        steps,
    })
}

fn compare_stream(channel: &str, mode: OutputCompareMode, orig: &[u8], port: &[u8]) -> OutputDiff {
    let orig_sha256 = sha256_hex(orig);
    let port_sha256 = sha256_hex(port);
    let (matched, reason) = match mode {
        OutputCompareMode::Ignore => (true, None),
        OutputCompareMode::Exact => {
            if orig == port {
                (true, None)
            } else {
                (false, Some("bytes differ".to_owned()))
            }
        }
        OutputCompareMode::CanonicalJson => compare_canonical_json(channel, orig, port),
    };

    OutputDiff {
        mode,
        matched,
        reason,
        orig_sha256,
        port_sha256,
        orig_len: orig.len(),
        port_len: port.len(),
    }
}

fn compare_canonical_json(channel: &str, orig: &[u8], port: &[u8]) -> (bool, Option<String>) {
    let orig_val: Value = match serde_json::from_slice(orig) {
        Ok(value) => canonicalize_json(value),
        Err(err) => {
            return (
                false,
                Some(format!("invalid JSON in original {channel}: {err}")),
            );
        }
    };
    let port_val: Value = match serde_json::from_slice(port) {
        Ok(value) => canonicalize_json(value),
        Err(err) => {
            return (
                false,
                Some(format!("invalid JSON in ported {channel}: {err}")),
            );
        }
    };
    if orig_val == port_val {
        (true, None)
    } else {
        (false, Some("canonical JSON differs".to_owned()))
    }
}

/// Recursively sort all object keys so JSON comparison is independent of key
/// order while preserving array element order.
fn canonicalize_json(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_json).collect()),
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .into_iter()
                .map(|(k, v)| (k, canonicalize_json(v)))
                .collect();
            let mut out = Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        other => other,
    }
}

fn diff_output_files(
    orig: &BTreeMap<String, Vec<u8>>,
    port: &BTreeMap<String, Vec<u8>>,
) -> Vec<FileDiff> {
    let all_paths: BTreeSet<&String> = orig.keys().chain(port.keys()).collect();
    let mut diffs = Vec::new();
    for path in all_paths {
        match (orig.get(path), port.get(path)) {
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => diffs.push(FileDiff {
                path: path.clone(),
                kind: FileDiffKind::Modified,
                orig_sha256: Some(sha256_hex(a)),
                port_sha256: Some(sha256_hex(b)),
                orig_len: Some(a.len()),
                port_len: Some(b.len()),
            }),
            (Some(a), None) => diffs.push(FileDiff {
                path: path.clone(),
                kind: FileDiffKind::Removed,
                orig_sha256: Some(sha256_hex(a)),
                port_sha256: None,
                orig_len: Some(a.len()),
                port_len: None,
            }),
            (None, Some(b)) => diffs.push(FileDiff {
                path: path.clone(),
                kind: FileDiffKind::Added,
                orig_sha256: None,
                port_sha256: Some(sha256_hex(b)),
                orig_len: None,
                port_len: Some(b.len()),
            }),
            (None, None) => {}
        }
    }
    diffs
}
