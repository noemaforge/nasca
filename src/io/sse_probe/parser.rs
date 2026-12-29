//! Incremental RFC/WHATWG EventSource SSE frame parser.
//!
//! Handles `event:`, `id:`, multi-line `data:` joined with `\n`, `: comment`
//! heartbeats (with comment text preserved), `retry:`, `\r\n` / `\r` / `\n`
//! line endings split across chunk boundaries, a single leading UTF-8 BOM,
//! blank-line frame boundaries, and configurable line/frame byte limits.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Default maximum length (in bytes) of a single SSE line before line ending.
pub const DEFAULT_MAX_LINE_BYTES: usize = 64 * 1024;

/// Default maximum accumulated payload size (in bytes) of a single SSE frame.
pub const DEFAULT_MAX_FRAME_BYTES: usize = 1024 * 1024;

/// UTF-8 byte order mark (`U+FEFF`).
const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// Error returned when an SSE byte stream cannot be parsed safely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseParseError {
    /// A single line exceeded `max_line_bytes`.
    LineTooLong {
        /// Configured line byte limit.
        max_bytes: usize,
    },
    /// A single frame exceeded `max_frame_bytes`.
    FrameTooLong {
        /// Configured frame byte limit.
        max_bytes: usize,
    },
    /// A line or BOM prefix was not valid UTF-8.
    InvalidUtf8(std::str::Utf8Error),
}

impl fmt::Display for SseParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LineTooLong { max_bytes } => {
                write!(f, "SSE line exceeded maximum length of {max_bytes} bytes")
            }
            Self::FrameTooLong { max_bytes } => {
                write!(f, "SSE frame exceeded maximum size of {max_bytes} bytes")
            }
            Self::InvalidUtf8(err) => write!(f, "SSE stream contains invalid UTF-8: {err}"),
        }
    }
}

impl std::error::Error for SseParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidUtf8(err) => Some(err),
            Self::LineTooLong { .. } | Self::FrameTooLong { .. } => None,
        }
    }
}

/// One parsed SSE event or `: comment` heartbeat frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseFrame {
    /// Event type (`"message"` when no `event:` field was specified; empty
    /// string for heartbeat comment frames).
    pub event: String,
    /// Explicit `id:` value set on this frame, if any (values containing NUL
    /// are ignored per the EventSource specification).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Multi-line `data:` payload joined with `\n`.
    pub data: String,
    /// Preserved comment text (with at most one leading space stripped) for
    /// heartbeat frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Reconnection delay in milliseconds if a valid `retry:` field appeared
    /// in this frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<u64>,
    /// Whether this frame represents a `: comment` heartbeat rather than a
    /// dispatched data event.
    pub is_heartbeat: bool,
}

impl SseFrame {
    fn heartbeat(comment: String) -> Self {
        Self {
            event: String::new(),
            id: None,
            data: String::new(),
            comment: Some(comment),
            retry: None,
            is_heartbeat: true,
        }
    }
}

/// Incremental SSE byte-stream parser.
#[derive(Debug, Clone)]
pub struct SseParser {
    max_line_bytes: usize,
    max_frame_bytes: usize,
    bom_buffer: Vec<u8>,
    bom_checked: bool,
    line_buf: Vec<u8>,
    pending_cr: bool,
    event_type: Option<String>,
    frame_id: Option<String>,
    data_buf: String,
    has_data: bool,
    pending_retry: Option<u64>,
    frame_bytes: usize,
    last_event_id: Option<String>,
    last_retry_ms: Option<u64>,
}

impl Default for SseParser {
    fn default() -> Self {
        Self::new()
    }
}

impl SseParser {
    /// Construct a parser with [`DEFAULT_MAX_LINE_BYTES`] and
    /// [`DEFAULT_MAX_FRAME_BYTES`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_LINE_BYTES, DEFAULT_MAX_FRAME_BYTES)
    }

    /// Construct a parser with explicit line and frame byte limits.
    #[must_use]
    pub fn with_limits(max_line_bytes: usize, max_frame_bytes: usize) -> Self {
        Self {
            max_line_bytes,
            max_frame_bytes,
            bom_buffer: Vec::with_capacity(UTF8_BOM.len()),
            bom_checked: false,
            line_buf: Vec::new(),
            pending_cr: false,
            event_type: None,
            frame_id: None,
            data_buf: String::new(),
            has_data: false,
            pending_retry: None,
            frame_bytes: 0,
            last_event_id: None,
            last_retry_ms: None,
        }
    }

    /// Last valid `id:` value observed across the stream (for `Last-Event-ID`
    /// reconnection).
    #[must_use]
    pub fn last_event_id(&self) -> Option<&str> {
        self.last_event_id.as_deref()
    }

    /// Last valid `retry:` value in milliseconds observed across the stream.
    #[must_use]
    pub fn last_retry_ms(&self) -> Option<u64> {
        self.last_retry_ms
    }

    /// Feed an arbitrary chunk of bytes into the parser, returning any frames
    /// completed by this chunk.
    ///
    /// # Errors
    ///
    /// Returns [`SseParseError`] if a line exceeds `max_line_bytes`, a frame
    /// exceeds `max_frame_bytes`, or a line is not valid UTF-8.
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Result<Vec<SseFrame>, SseParseError> {
        let mut out = Vec::new();
        for &byte in chunk {
            if !self.bom_checked {
                self.bom_buffer.push(byte);
                if self.bom_buffer.len() < UTF8_BOM.len() {
                    if self.bom_buffer[..] != UTF8_BOM[..self.bom_buffer.len()] {
                        let buffered = std::mem::take(&mut self.bom_buffer);
                        self.bom_checked = true;
                        for b in buffered {
                            self.push_body_byte(b, &mut out)?;
                        }
                    }
                    continue;
                }
                let buffered = std::mem::take(&mut self.bom_buffer);
                self.bom_checked = true;
                if buffered == UTF8_BOM {
                    continue;
                }
                for b in buffered {
                    self.push_body_byte(b, &mut out)?;
                }
                continue;
            }
            self.push_body_byte(byte, &mut out)?;
        }
        Ok(out)
    }

    /// Signal end-of-stream, flushing a trailing `\r`-terminated line or short
    /// non-BOM prefix without inventing a terminator for an incomplete line.
    ///
    /// # Errors
    ///
    /// Returns [`SseParseError`] if buffered bytes violate UTF-8 or size caps.
    pub fn finish(&mut self) -> Result<Vec<SseFrame>, SseParseError> {
        let mut out = Vec::new();
        if !self.bom_checked {
            let buffered = std::mem::take(&mut self.bom_buffer);
            self.bom_checked = true;
            for b in buffered {
                self.push_body_byte(b, &mut out)?;
            }
        }
        if self.pending_cr {
            self.pending_cr = false;
            self.flush_line(&mut out)?;
        }
        Ok(out)
    }

    fn push_body_byte(&mut self, byte: u8, out: &mut Vec<SseFrame>) -> Result<(), SseParseError> {
        if self.pending_cr {
            self.pending_cr = false;
            if byte == b'\n' {
                return Ok(());
            }
        }
        match byte {
            b'\r' => {
                self.flush_line(out)?;
                self.pending_cr = true;
            }
            b'\n' => {
                self.flush_line(out)?;
            }
            other => {
                if self.line_buf.len() >= self.max_line_bytes {
                    return Err(SseParseError::LineTooLong {
                        max_bytes: self.max_line_bytes,
                    });
                }
                self.line_buf.push(other);
            }
        }
        Ok(())
    }

    fn flush_line(&mut self, out: &mut Vec<SseFrame>) -> Result<(), SseParseError> {
        let raw = std::mem::take(&mut self.line_buf);
        let line = std::str::from_utf8(&raw).map_err(SseParseError::InvalidUtf8)?;

        if line.is_empty() {
            if let Some(frame) = self.dispatch_frame() {
                out.push(frame);
            }
            return Ok(());
        }

        if let Some(rest) = line.strip_prefix(':') {
            let comment = rest.strip_prefix(' ').unwrap_or(rest).to_owned();
            if comment.len() > self.max_frame_bytes {
                return Err(SseParseError::FrameTooLong {
                    max_bytes: self.max_frame_bytes,
                });
            }
            out.push(SseFrame::heartbeat(comment));
            return Ok(());
        }

        let (field, value) = match line.split_once(':') {
            Some((name, rest)) => (name, rest.strip_prefix(' ').unwrap_or(rest)),
            None => (line, ""),
        };

        match field {
            "event" => {
                self.replace_frame_bytes(
                    self.event_type.as_deref().map_or(0, str::len),
                    value.len(),
                )?;
                self.event_type = if value.is_empty() {
                    None
                } else {
                    Some(value.to_owned())
                };
            }
            "data" => {
                let extra = usize::from(self.has_data) + value.len();
                self.add_frame_bytes(extra)?;
                if self.has_data {
                    self.data_buf.push('\n');
                }
                self.data_buf.push_str(value);
                self.has_data = true;
            }
            "id" => {
                if !value.contains('\0') {
                    self.replace_frame_bytes(
                        self.frame_id.as_deref().map_or(0, str::len),
                        value.len(),
                    )?;
                    let id = value.to_owned();
                    self.frame_id = Some(id.clone());
                    self.last_event_id = Some(id);
                }
            }
            "retry" => {
                if !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_digit())
                    && let Ok(ms) = value.parse::<u64>()
                {
                    self.pending_retry = Some(ms);
                    self.last_retry_ms = Some(ms);
                }
            }
            _ => {
                // Unknown fields are ignored per the EventSource specification.
            }
        }

        Ok(())
    }

    fn add_frame_bytes(&mut self, additional: usize) -> Result<(), SseParseError> {
        let next = self
            .frame_bytes
            .checked_add(additional)
            .ok_or(SseParseError::FrameTooLong {
                max_bytes: self.max_frame_bytes,
            })?;
        if next > self.max_frame_bytes {
            return Err(SseParseError::FrameTooLong {
                max_bytes: self.max_frame_bytes,
            });
        }
        self.frame_bytes = next;
        Ok(())
    }

    fn replace_frame_bytes(&mut self, old_len: usize, new_len: usize) -> Result<(), SseParseError> {
        let base = self.frame_bytes.saturating_sub(old_len);
        let next = base
            .checked_add(new_len)
            .ok_or(SseParseError::FrameTooLong {
                max_bytes: self.max_frame_bytes,
            })?;
        if next > self.max_frame_bytes {
            return Err(SseParseError::FrameTooLong {
                max_bytes: self.max_frame_bytes,
            });
        }
        self.frame_bytes = next;
        Ok(())
    }

    fn dispatch_frame(&mut self) -> Option<SseFrame> {
        let event_type = self.event_type.take();
        let frame_id = self.frame_id.take();
        let data = std::mem::take(&mut self.data_buf);
        let retry = self.pending_retry.take();
        let has_data = self.has_data;
        self.has_data = false;
        self.frame_bytes = 0;

        if !has_data {
            return None;
        }

        Some(SseFrame {
            event: event_type.unwrap_or_else(|| "message".to_owned()),
            id: frame_id,
            data,
            comment: None,
            retry,
            is_heartbeat: false,
        })
    }
}

/// Convenience helper that parses a complete SSE byte slice with default caps.
///
/// # Errors
///
/// Returns [`SseParseError`] on oversized lines/frames or invalid UTF-8.
pub fn parse_sse_bytes(bytes: &[u8]) -> Result<Vec<SseFrame>, SseParseError> {
    let mut parser = SseParser::new();
    let mut frames = parser.push_bytes(bytes)?;
    frames.extend(parser.finish()?);
    Ok(frames)
}
