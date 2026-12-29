//! Fenced live HTTP SSE streaming client with two-phase `Last-Event-ID`
//! reconnect support.

use std::io::{ErrorKind, Read};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::core::fence::{Caller, fence};
use crate::io::probe_runner::{
    BaseUrlPolicy, Method, ProbeError, fence_host, is_localhost_url, refusal_message,
    validate_base_url,
};

use super::SseProbeError;
use super::parser::{DEFAULT_MAX_FRAME_BYTES, DEFAULT_MAX_LINE_BYTES, SseFrame, SseParser};
use super::plan::{SseProbePlan, SseProbeStep};

const DEFAULT_READ_CHUNK_BYTES: usize = 4096;

/// Reason a streaming capture phase stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SseStopReason {
    /// A configured terminal event was received.
    TerminalEvent,
    /// `plan.max_frames` frames were captured.
    MaxFrames,
    /// Server closed the response stream cleanly.
    Eof,
    /// `plan.stream_timeout_ms` elapsed.
    Timeout,
    /// Phase 1 reached `step.reconnect_after_frame` non-heartbeat frames.
    ReconnectPoint,
}

/// Runtime options for the live SSE streaming client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SseClientOptions {
    /// Localhost safety policy (defaults to local-only; remote hosts require
    /// both `allow_remote` and `confirm_remote`).
    pub policy: BaseUrlPolicy,
    /// Maximum line length accepted by [`SseParser`].
    pub max_line_bytes: usize,
    /// Maximum frame size accepted by [`SseParser`].
    pub max_frame_bytes: usize,
    /// Read buffer size for incremental HTTP streaming.
    pub read_chunk_bytes: usize,
}

impl Default for SseClientOptions {
    fn default() -> Self {
        Self {
            policy: BaseUrlPolicy::LOCAL_ONLY,
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
            read_chunk_bytes: DEFAULT_READ_CHUNK_BYTES,
        }
    }
}

/// Phase-2 capture recorded when `step.reconnect_after_frame` triggers a
/// `Last-Event-ID` reconnect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseReconnectCapture {
    /// Value actually sent in the `Last-Event-ID` header on phase 2, if phase
    /// 1 produced at least one valid event ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_last_event_id: Option<String>,
    /// HTTP status code returned by the reconnect request.
    pub status: u16,
    /// Frames captured during phase 2.
    pub frames: Vec<SseFrame>,
    /// Reason phase 2 stopped.
    pub stop_reason: SseStopReason,
}

/// Full capture of one executed SSE probe step (including optional phase-2
/// reconnect).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedSseStream {
    /// Step ID from the plan.
    pub step_id: String,
    /// Resolved target URL.
    pub url: String,
    /// HTTP status code returned by phase 1.
    pub status: u16,
    /// Response `Content-Type` header, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// Frames captured during phase 1.
    pub frames: Vec<SseFrame>,
    /// Reason phase 1 stopped.
    pub stop_reason: SseStopReason,
    /// Last valid `id:` seen during phase 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_id: Option<String>,
    /// Phase-2 capture when `reconnect_after_frame` was configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconnect: Option<SseReconnectCapture>,
}

/// Execute every step in `plan` sequentially against `base_url`.
///
/// # Errors
///
/// Returns [`SseProbeError`] on invalid plans, fence refusals, HTTP/connect
/// failures, or frame parsing errors.
pub fn execute_sse_plan(
    base_url: &str,
    plan: &SseProbePlan,
    options: &SseClientOptions,
) -> Result<Vec<CapturedSseStream>, SseProbeError> {
    plan.validate()?;
    let mut captures = Vec::with_capacity(plan.steps.len());
    for step in &plan.steps {
        captures.push(execute_sse_step(base_url, plan, step, options)?);
    }
    Ok(captures)
}

/// Execute a single SSE probe step against `base_url`, enforcing Nasca's
/// localhost-only network fence unless both `allow_remote` and
/// `confirm_remote` are set in `options.policy`.
///
/// # Errors
///
/// Returns [`SseProbeError`] if the URL or policy is rejected, the HTTP
/// request fails to connect, or the stream violates parser limits.
pub fn execute_sse_step(
    base_url: &str,
    plan: &SseProbePlan,
    step: &SseProbeStep,
    options: &SseClientOptions,
) -> Result<CapturedSseStream, SseProbeError> {
    plan.validate()?;
    let base = validate_base_url(base_url, options.policy).map_err(|err| match err {
        ProbeError::RemoteNotAllowed { host } | ProbeError::RemoteConfirmationRequired { host } => {
            SseProbeError::FenceRefused {
                host,
                reason: "remote host requires both allow_remote and confirm_remote".to_owned(),
            }
        }
        other => SseProbeError::InvalidUrl(other.to_string()),
    })?;

    let method = Method::parse(&step.method)
        .ok_or_else(|| SseProbeError::InvalidPlan(format!("invalid method {:?}", step.method)))?;

    let resolved = resolve_step_url(&base, &step.path)?;
    let timeout = Duration::from_millis(plan.stream_timeout_ms);

    let phase1 = run_stream_phase(
        &base,
        &resolved,
        method,
        step,
        plan.max_frames,
        timeout,
        options,
        None,
        step.reconnect_after_frame,
    )?;

    let reconnect = if phase1.stop_reason == SseStopReason::ReconnectPoint {
        let resume_id = phase1.last_event_id.clone();
        let phase2 = run_stream_phase(
            &base,
            &resolved,
            method,
            step,
            plan.max_frames,
            timeout,
            options,
            resume_id.as_deref(),
            None,
        )?;
        Some(SseReconnectCapture {
            sent_last_event_id: resume_id,
            status: phase2.status,
            frames: phase2.frames,
            stop_reason: phase2.stop_reason,
        })
    } else {
        None
    };

    Ok(CapturedSseStream {
        step_id: step.id.clone(),
        url: resolved.to_string(),
        status: phase1.status,
        content_type: phase1.content_type,
        frames: phase1.frames,
        stop_reason: phase1.stop_reason,
        last_event_id: phase1.last_event_id,
        reconnect,
    })
}

struct PhaseResult {
    status: u16,
    content_type: Option<String>,
    frames: Vec<SseFrame>,
    stop_reason: SseStopReason,
    last_event_id: Option<String>,
}

fn resolve_step_url(base: &Url, path: &str) -> Result<Url, SseProbeError> {
    let resolved = base
        .join(path)
        .map_err(|err| SseProbeError::InvalidUrl(err.to_string()))?;
    let same_origin = base.scheme() == resolved.scheme()
        && base.host() == resolved.host()
        && base.port_or_known_default() == resolved.port_or_known_default();
    if !same_origin || !resolved.username().is_empty() || resolved.password().is_some() {
        return Err(SseProbeError::InvalidUrl(format!(
            "resolved URL `{resolved}` changed origin relative to `{base}`"
        )));
    }
    Ok(resolved)
}

fn sse_agent(base_url: &Url, timeout: Duration) -> ureq::Agent {
    let builder = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(timeout))
        .timeout_connect(Some(timeout))
        .timeout_per_read(Some(timeout))
        .user_agent("nasca-sse-probe/0.1");
    let builder = if is_localhost_url(base_url) {
        builder.proxy(None)
    } else {
        builder
    };
    builder.build().into()
}

fn to_http_method(method: Method) -> ureq::http::Method {
    use ureq::http::Method as HttpMethod;
    match method {
        Method::Get => HttpMethod::GET,
        Method::Post => HttpMethod::POST,
        Method::Put => HttpMethod::PUT,
        Method::Patch => HttpMethod::PATCH,
        Method::Delete => HttpMethod::DELETE,
        Method::Head => HttpMethod::HEAD,
        Method::Options => HttpMethod::OPTIONS,
        Method::Trace => HttpMethod::TRACE,
        Method::Connect => HttpMethod::CONNECT,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_stream_phase(
    base_url: &Url,
    url: &Url,
    method: Method,
    step: &SseProbeStep,
    max_frames: usize,
    timeout: Duration,
    options: &SseClientOptions,
    last_event_id_header: Option<&str>,
    stop_after_non_hb: Option<usize>,
) -> Result<PhaseResult, SseProbeError> {
    let host = fence_host(url).ok_or_else(|| SseProbeError::FenceRefused {
        host: String::new(),
        reason: "URL has no host".to_owned(),
    })?;
    if let Some(refusal) = fence(
        Caller::Step,
        host,
        method.as_str(),
        options.policy.grant(false),
    ) {
        return Err(SseProbeError::FenceRefused {
            host: url.host_str().unwrap_or_default().to_owned(),
            reason: refusal_message(refusal).to_owned(),
        });
    }

    let deadline = Instant::now() + timeout;
    let agent = sse_agent(base_url, timeout);

    let mut builder = ureq::http::Request::builder()
        .method(to_http_method(method))
        .uri(url.as_str());

    let mut has_accept = false;
    for (name, value) in &step.headers {
        if name.eq_ignore_ascii_case("accept") {
            has_accept = true;
        }
        if name.eq_ignore_ascii_case("last-event-id") && last_event_id_header.is_some() {
            continue;
        }
        builder = builder.header(name.as_str(), value.as_str());
    }
    if !has_accept {
        builder = builder.header("Accept", "text/event-stream");
    }
    if let Some(id) = last_event_id_header {
        builder = builder.header("Last-Event-ID", id);
    }

    let response = match &step.body {
        Some(body) => {
            let req =
                builder
                    .body(body.as_bytes().to_vec())
                    .map_err(|err| SseProbeError::Http {
                        step: step.id.clone(),
                        source: err.to_string(),
                    })?;
            agent.run(req)
        }
        None => {
            let req = builder.body(()).map_err(|err| SseProbeError::Http {
                step: step.id.clone(),
                source: err.to_string(),
            })?;
            agent.run(req)
        }
    }
    .map_err(|err| map_connect_error(&step.id, err))?;

    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(ureq::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    let mut reader = response.into_body().into_reader();
    let mut parser = SseParser::with_limits(options.max_line_bytes, options.max_frame_bytes);
    let mut frames = Vec::new();
    let mut non_hb_count = 0usize;
    let mut saw_terminal = false;
    let mut stop_reason = SseStopReason::Eof;
    let chunk_size = options.read_chunk_bytes.max(1);
    let mut buf = vec![0u8; chunk_size];

    loop {
        if Instant::now() >= deadline {
            stop_reason = SseStopReason::Timeout;
            break;
        }
        let read_res = reader.read(&mut buf);
        match read_res {
            Ok(0) => {
                let tail = parser.finish().map_err(|err| SseProbeError::ParseFrame {
                    step: step.id.clone(),
                    reason: err.to_string(),
                })?;
                if process_frames(
                    tail,
                    step,
                    max_frames,
                    stop_after_non_hb,
                    &mut frames,
                    &mut non_hb_count,
                    &mut saw_terminal,
                    &mut stop_reason,
                ) {
                    break;
                }
                stop_reason = if saw_terminal {
                    SseStopReason::TerminalEvent
                } else {
                    SseStopReason::Eof
                };
                break;
            }
            Ok(n) => {
                let parsed =
                    parser
                        .push_bytes(&buf[..n])
                        .map_err(|err| SseProbeError::ParseFrame {
                            step: step.id.clone(),
                            reason: err.to_string(),
                        })?;
                let hit_stop = process_frames(
                    parsed,
                    step,
                    max_frames,
                    stop_after_non_hb,
                    &mut frames,
                    &mut non_hb_count,
                    &mut saw_terminal,
                    &mut stop_reason,
                );
                if hit_stop {
                    break;
                }
                if saw_terminal {
                    stop_reason = SseStopReason::TerminalEvent;
                    break;
                }
            }
            Err(err) if is_timeout_io(&err) => {
                stop_reason = SseStopReason::Timeout;
                break;
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => {
                return Err(SseProbeError::Http {
                    step: step.id.clone(),
                    source: err.to_string(),
                });
            }
        }
    }

    Ok(PhaseResult {
        status,
        content_type,
        frames,
        stop_reason,
        last_event_id: parser.last_event_id().map(ToOwned::to_owned),
    })
}

/// Append parsed frames from the current chunk.
///
/// Returns `true` when reading must stop immediately (`MaxFrames` or
/// `ReconnectPoint`). When a terminal event is seen, `saw_terminal` is set so
/// the caller finishes appending any trailing frames delivered in the same
/// response chunk (allowing downstream validation to flag them) before
/// closing the stream.
#[allow(clippy::too_many_arguments)]
fn process_frames(
    parsed: Vec<SseFrame>,
    step: &SseProbeStep,
    max_frames: usize,
    stop_after_non_hb: Option<usize>,
    frames: &mut Vec<SseFrame>,
    non_hb_count: &mut usize,
    saw_terminal: &mut bool,
    stop_reason: &mut SseStopReason,
) -> bool {
    for frame in parsed {
        if frames.len() >= max_frames {
            *stop_reason = SseStopReason::MaxFrames;
            return true;
        }
        let is_hb = frame.is_heartbeat;
        let is_terminal = !is_hb && step.terminal_events.iter().any(|t| t == &frame.event);
        frames.push(frame);
        if is_terminal {
            *saw_terminal = true;
        }
        if !is_hb {
            *non_hb_count += 1;
            if let Some(target) = stop_after_non_hb
                && *non_hb_count >= target
            {
                *stop_reason = SseStopReason::ReconnectPoint;
                return true;
            }
        }
        if frames.len() >= max_frames {
            *stop_reason = if *saw_terminal {
                SseStopReason::TerminalEvent
            } else {
                SseStopReason::MaxFrames
            };
            return true;
        }
    }
    false
}

fn is_timeout_io(err: &std::io::Error) -> bool {
    matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
        || err
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<ureq::Error>())
            .is_some_and(|ue| matches!(ue, ureq::Error::Timeout(_)))
}

fn map_connect_error(step_id: &str, err: ureq::Error) -> SseProbeError {
    match err {
        ureq::Error::Timeout(_) => SseProbeError::Timeout {
            step: step_id.to_owned(),
        },
        ureq::Error::Io(io_err)
            if matches!(io_err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
        {
            SseProbeError::Timeout {
                step: step_id.to_owned(),
            }
        }
        other => SseProbeError::Http {
            step: step_id.to_owned(),
            source: other.to_string(),
        },
    }
}
