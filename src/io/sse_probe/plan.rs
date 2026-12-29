//! TOML probe plan schema, parsing, and validation for differential SSE
//! probing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::io::probe_runner::Method;

use super::SseProbeError;

/// Default per-stream timeout in milliseconds.
pub const DEFAULT_STREAM_TIMEOUT_MS: u64 = 5_000;

/// Default maximum number of frames captured per stream phase.
pub const DEFAULT_MAX_FRAMES: usize = 100;

/// Default expected HTTP status code for SSE endpoints.
pub const DEFAULT_EXPECT_STATUS: u16 = 200;

fn default_stream_timeout_ms() -> u64 {
    DEFAULT_STREAM_TIMEOUT_MS
}

fn default_max_frames() -> usize {
    DEFAULT_MAX_FRAMES
}

fn default_method() -> String {
    "GET".to_owned()
}

fn default_expect_status() -> u16 {
    DEFAULT_EXPECT_STATUS
}

/// Ordering rule enforced on non-heartbeat SSE `id:` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SseIdOrdering {
    /// Do not enforce ordering between event IDs.
    #[default]
    None,
    /// Require event IDs to be monotonically non-decreasing (numeric when both
    /// IDs parse as integers, lexicographic otherwise).
    Monotonic,
}

/// Comparison mode applied to SSE frame `data:` payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SsePayloadMode {
    /// Raw string equality on frame `data`.
    Exact,
    /// Parse both payloads as JSON and compare with recursively sorted object
    /// keys (array element order preserved).
    #[default]
    CanonicalJson,
}

/// Top-level TOML differential SSE probe plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SseProbePlan {
    /// Optional default base URL (may be overridden by the caller).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Per-stream timeout in milliseconds. Must be positive.
    #[serde(default = "default_stream_timeout_ms")]
    pub stream_timeout_ms: u64,
    /// Maximum frames captured per stream phase. Must be positive.
    #[serde(default = "default_max_frames")]
    pub max_frames: usize,
    /// Whether heartbeat comment frames are excluded from differential
    /// comparison.
    #[serde(default)]
    pub ignore_heartbeats: bool,
    /// Ordered list of SSE probe steps (`[[step]]`).
    #[serde(rename = "step", default)]
    pub steps: Vec<SseProbeStep>,
}

/// One declarative SSE probe step in an [`SseProbePlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SseProbeStep {
    /// Unique non-empty step identifier.
    pub id: String,
    /// HTTP method (default `"GET"`).
    #[serde(default = "default_method")]
    pub method: String,
    /// Request path starting with `/` (must not start with `//`).
    pub path: String,
    /// Additional request headers sent on initial and reconnect requests.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Optional raw UTF-8 request body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Expected HTTP response status code (default `200`).
    #[serde(default = "default_expect_status")]
    pub expect_status: u16,
    /// Event names that terminate the stream; non-heartbeat frames appearing
    /// after any terminal event fail validation.
    #[serde(default)]
    pub terminal_events: Vec<String>,
    /// Event names that must appear at least once in the captured stream.
    #[serde(default)]
    pub expect_events: Vec<String>,
    /// Ordering constraint for SSE `id:` fields.
    #[serde(default)]
    pub id_ordering: SseIdOrdering,
    /// Whether at least one `: comment` heartbeat frame is required.
    #[serde(default)]
    pub require_heartbeat: bool,
    /// When set to `Some(k)`, close phase 1 after `k` non-heartbeat frames and
    /// run a second request carrying `Last-Event-ID`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconnect_after_frame: Option<usize>,
    /// Whether the reconnect phase must emit a `"reset"` event.
    #[serde(default)]
    pub expect_reset_on_reconnect: bool,
    /// Payload comparison mode (`exact` or `canonical_json`).
    #[serde(default)]
    pub payload_mode: SsePayloadMode,
}

impl SseProbePlan {
    /// Validate plan-level and per-step invariants.
    ///
    /// # Errors
    ///
    /// Returns [`SseProbeError::InvalidPlan`] if any invariant fails.
    pub fn validate(&self) -> Result<(), SseProbeError> {
        if self.stream_timeout_ms == 0 {
            return Err(SseProbeError::InvalidPlan(
                "stream_timeout_ms must be greater than 0".to_owned(),
            ));
        }
        if self.max_frames == 0 {
            return Err(SseProbeError::InvalidPlan(
                "max_frames must be greater than 0".to_owned(),
            ));
        }

        let mut seen_ids = BTreeSet::new();
        for (index, step) in self.steps.iter().enumerate() {
            if step.id.trim().is_empty() {
                return Err(SseProbeError::InvalidPlan(format!(
                    "step[{index}] id must not be empty"
                )));
            }
            if !seen_ids.insert(step.id.as_str()) {
                return Err(SseProbeError::InvalidPlan(format!(
                    "duplicate step id {:?}",
                    step.id
                )));
            }
            if Method::parse(&step.method).is_none() {
                return Err(SseProbeError::InvalidPlan(format!(
                    "step `{}` has invalid HTTP method {:?}",
                    step.id, step.method
                )));
            }
            validate_step_path(&step.id, &step.path)?;
            if !(100..=599).contains(&step.expect_status) {
                return Err(SseProbeError::InvalidPlan(format!(
                    "step `{}` expect_status {} must be in 100..=599",
                    step.id, step.expect_status
                )));
            }
            for (header, value) in &step.headers {
                if header.trim().is_empty()
                    || header
                        .chars()
                        .any(|ch| ch.is_control() || ch.is_whitespace())
                {
                    return Err(SseProbeError::InvalidPlan(format!(
                        "step `{}` has invalid header name {:?}",
                        step.id, header
                    )));
                }
                if value.chars().any(char::is_control) {
                    return Err(SseProbeError::InvalidPlan(format!(
                        "step `{}` header `{header}` contains control characters",
                        step.id
                    )));
                }
            }
            for event in &step.terminal_events {
                if event.trim().is_empty() {
                    return Err(SseProbeError::InvalidPlan(format!(
                        "step `{}` terminal_events must not contain empty names",
                        step.id
                    )));
                }
            }
            for event in &step.expect_events {
                if event.trim().is_empty() {
                    return Err(SseProbeError::InvalidPlan(format!(
                        "step `{}` expect_events must not contain empty names",
                        step.id
                    )));
                }
            }
            if step.reconnect_after_frame == Some(0) {
                return Err(SseProbeError::InvalidPlan(format!(
                    "step `{}` reconnect_after_frame must be greater than 0",
                    step.id
                )));
            }
        }

        Ok(())
    }
}

fn validate_step_path(step_id: &str, path: &str) -> Result<(), SseProbeError> {
    if !path.starts_with('/') {
        return Err(SseProbeError::InvalidPlan(format!(
            "step `{step_id}` path {path:?} must start with '/'"
        )));
    }
    if path.starts_with("//") {
        return Err(SseProbeError::InvalidPlan(format!(
            "step `{step_id}` path {path:?} must not start with '//'"
        )));
    }
    if path.contains('\\') {
        return Err(SseProbeError::InvalidPlan(format!(
            "step `{step_id}` path {path:?} must not contain '\\\\'"
        )));
    }
    if path.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(SseProbeError::InvalidPlan(format!(
            "step `{step_id}` path {path:?} must not contain whitespace or control characters"
        )));
    }
    Ok(())
}

/// Parse and validate an [`SseProbePlan`] from TOML text.
///
/// # Errors
///
/// Returns [`SseProbeError::ParsePlan`] on TOML syntax or schema errors and
/// [`SseProbeError::InvalidPlan`] when validation fails.
pub fn parse_sse_probe_plan(input: &str) -> Result<SseProbePlan, SseProbeError> {
    let plan: SseProbePlan = toml::from_str(input).map_err(SseProbeError::ParsePlan)?;
    plan.validate()?;
    Ok(plan)
}

/// Read, parse, and validate an [`SseProbePlan`] from disk.
///
/// # Errors
///
/// Returns [`SseProbeError::Io`], [`SseProbeError::ParsePlan`], or
/// [`SseProbeError::InvalidPlan`].
pub fn load_sse_probe_plan(path: &Path) -> Result<SseProbePlan, SseProbeError> {
    let raw = fs::read_to_string(path).map_err(|source| SseProbeError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_sse_probe_plan(&raw)
}
