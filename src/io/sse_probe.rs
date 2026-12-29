//! Live differential Server-Sent Events (SSE) prober (issue #222).
//!
//! Provides an RFC/WHATWG-compliant incremental SSE frame parser, a declarative
//! TOML probe plan schema, a fenced localhost-by-default streaming HTTP client
//! (with two-phase `Last-Event-ID` reconnect support), stream validation and
//! differential comparison (exact or recursively key-sorted canonical JSON),
//! and monotone evidence reconciliation.

pub mod client;
pub mod compare;
pub mod parser;
pub mod plan;

#[cfg(test)]
mod tests;

use std::fmt;
use std::path::PathBuf;

pub use client::{
    CapturedSseStream, SseClientOptions, SseReconnectCapture, SseStopReason, execute_sse_plan,
    execute_sse_step,
};
pub use compare::{
    SseCompareReport, SseReconcileOutcome, SseStepDiff, SseStepValidation, SseViolation,
    SseViolationKind, canonicalize_json, compare_sse_reports, compare_sse_streams,
    reconcile_sse_report, reconcile_sse_step, validate_captured_stream,
};
pub use parser::{
    DEFAULT_MAX_FRAME_BYTES, DEFAULT_MAX_LINE_BYTES, SseFrame, SseParseError, SseParser,
    parse_sse_bytes,
};
pub use plan::{
    DEFAULT_EXPECT_STATUS, DEFAULT_MAX_FRAMES, DEFAULT_STREAM_TIMEOUT_MS, SseIdOrdering,
    SsePayloadMode, SseProbePlan, SseProbeStep, load_sse_probe_plan, parse_sse_probe_plan,
};

/// Structured errors returned by the SSE probe plan loader, parser, and client.
#[derive(Debug)]
pub enum SseProbeError {
    /// Reading a plan file from disk failed.
    Io {
        /// Path that could not be read.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// Parsing a TOML SSE probe plan failed.
    ParsePlan(toml::de::Error),
    /// A loaded or constructed probe plan violated validation rules.
    InvalidPlan(String),
    /// The target URL or resolved step path was invalid or changed origin.
    InvalidUrl(String),
    /// The request was refused by Nasca's network fence.
    FenceRefused {
        /// Target host (when available).
        host: String,
        /// Human-readable refusal reason.
        reason: String,
    },
    /// Building or executing the HTTP request failed.
    Http {
        /// Step identifier.
        step: String,
        /// Error detail.
        source: String,
    },
    /// Connecting to or reading headers from the stream timed out.
    Timeout {
        /// Step identifier.
        step: String,
    },
    /// Parsing the SSE byte stream failed (e.g., oversized line/frame).
    ParseFrame {
        /// Step identifier.
        step: String,
        /// Error detail.
        reason: String,
    },
}

impl fmt::Display for SseProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(
                    f,
                    "failed to read SSE probe plan `{}`: {source}",
                    path.display()
                )
            }
            Self::ParsePlan(err) => write!(f, "failed to parse SSE probe plan TOML: {err}"),
            Self::InvalidPlan(reason) => write!(f, "invalid SSE probe plan: {reason}"),
            Self::InvalidUrl(reason) => write!(f, "invalid SSE probe URL: {reason}"),
            Self::FenceRefused { host, reason } => {
                write!(
                    f,
                    "SSE probe request to `{host}` refused by fence: {reason}"
                )
            }
            Self::Http { step, source } => {
                write!(f, "SSE probe HTTP error on step `{step}`: {source}")
            }
            Self::Timeout { step } => {
                write!(f, "SSE probe timed out on step `{step}`")
            }
            Self::ParseFrame { step, reason } => {
                write!(f, "SSE frame parse error on step `{step}`: {reason}")
            }
        }
    }
}

impl std::error::Error for SseProbeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::ParsePlan(err) => Some(err),
            Self::InvalidPlan(_)
            | Self::InvalidUrl(_)
            | Self::FenceRefused { .. }
            | Self::Http { .. }
            | Self::Timeout { .. }
            | Self::ParseFrame { .. } => None,
        }
    }
}
