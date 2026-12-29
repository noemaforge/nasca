//! Pure UTF-8/BOM-aware `.srt` and `.vtt` caption parser, normalizer, and
//! cue-by-cue comparator (issue #223).
//!
//! Zero I/O, zero panics on malformed UTF-8 or timestamp overflow.

use serde::{Deserialize, Serialize};

use super::model::{ModelFileViolationKind, ModelSubtitleCue};
use super::schema::{FileFormatKind, NormalizePolicy};
use crate::io::sha256::sha256_bytes;

/// Parsed and normalized subtitle cue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubtitleCue {
    /// Optional cue identifier line (numeric in `.srt`, arbitrary in `.vtt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Start timestamp in exact milliseconds.
    pub start_ms: u64,
    /// End timestamp in exact milliseconds.
    pub end_ms: u64,
    /// Normalized cue text lines joined with `\n`.
    pub text: String,
}

impl SubtitleCue {
    /// Convert to the abstract Lean-mirrored cue with a stable 64-bit text digest.
    #[must_use]
    pub fn to_model(&self) -> ModelSubtitleCue {
        let digest = sha256_bytes(self.text.as_bytes());
        let text_hash = u64::from_be_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ]);
        ModelSubtitleCue {
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            text_hash,
        }
    }
}

/// Parse error emitted for invalid `.srt` or `.vtt` payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptionParseError {
    /// 1-based line number where parsing failed.
    pub line: usize,
    /// Human-readable reason.
    pub message: String,
}

impl std::fmt::Display for CaptionParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for CaptionParseError {}

/// Cue-level diff entry emitted when comparing two parsed caption streams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptionCueDiff {
    /// 0-based cue index (or min length for `CueCountMismatch`).
    pub cue_index: usize,
    /// Violation kind mirroring [`ModelFileViolationKind`].
    pub kind: CaptionDiffKind,
    /// Human-readable detail string.
    pub detail: String,
}

/// Subtitle diff violation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionDiffKind {
    /// Cue counts differed between original and ported caption files.
    CueCountMismatch,
    /// Cue start or end timestamp drifted outside `timestamp_tolerance_ms`.
    CueTimestampDrift,
    /// Normalized cue text differed.
    CueTextDrift,
}

impl CaptionDiffKind {
    /// Map to the abstract Lean-mirrored violation kind.
    #[must_use]
    pub const fn to_model(self) -> ModelFileViolationKind {
        match self {
            Self::CueCountMismatch => ModelFileViolationKind::CueCountMismatch,
            Self::CueTimestampDrift => ModelFileViolationKind::CueTimestampDrift,
            Self::CueTextDrift => ModelFileViolationKind::CueTextDrift,
        }
    }
}

/// Parse raw `.srt` or `.vtt` bytes under `policy`.
///
/// Respects `policy.strip_bom`, `policy.normalize_newlines`, and
/// `policy.trim_trailing_whitespace`.
pub fn parse_captions(
    format: FileFormatKind,
    raw: &[u8],
    policy: &NormalizePolicy,
) -> Result<Vec<SubtitleCue>, CaptionParseError> {
    let text = preprocess_text(raw, policy)?;
    match format {
        FileFormatKind::Srt => parse_srt(&text, policy),
        FileFormatKind::Vtt => parse_vtt(&text, policy),
        other => Err(CaptionParseError {
            line: 1,
            message: format!(
                "format {:?} is not a subtitle caption format",
                other.as_str()
            ),
        }),
    }
}

fn preprocess_text(raw: &[u8], policy: &NormalizePolicy) -> Result<String, CaptionParseError> {
    let bytes = if policy.strip_bom && raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &raw[3..]
    } else {
        raw
    };
    let s = std::str::from_utf8(bytes).map_err(|err| CaptionParseError {
        line: 1,
        message: format!("invalid UTF-8 at byte {}: {err}", err.valid_up_to()),
    })?;
    if policy.normalize_newlines {
        Ok(normalize_newlines(s))
    } else {
        Ok(s.to_owned())
    }
}

/// Replace `\r\n` and standalone `\r` with `\n`.
#[must_use]
pub(crate) fn normalize_newlines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(ch);
        }
    }
    out
}

fn maybe_trim_trailing(line: &str, trim: bool) -> &str {
    if trim {
        line.trim_end_matches([' ', '\t'])
    } else {
        line
    }
}

fn parse_srt(text: &str, policy: &NormalizePolicy) -> Result<Vec<SubtitleCue>, CaptionParseError> {
    if text.contains('\r') {
        return Err(CaptionParseError {
            line: 1,
            message: "unnormalized CR line ending in SRT input".to_owned(),
        });
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut cues = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        // Skip blank lines between cues.
        while i < lines.len() && lines[i].trim().is_empty() {
            i += 1;
        }
        if i >= lines.len() {
            break;
        }
        let block_start = i;
        while i < lines.len() && !lines[i].trim().is_empty() {
            i += 1;
        }
        let block = &lines[block_start..i];
        let cue = parse_srt_block(block, block_start + 1, policy)?;
        cues.push(cue);
    }
    Ok(cues)
}

fn parse_srt_block(
    block: &[&str],
    start_line: usize,
    policy: &NormalizePolicy,
) -> Result<SubtitleCue, CaptionParseError> {
    let first = block[0].trim();
    let (id, timing_idx) = if first.contains("-->") {
        (None, 0usize)
    } else {
        // Optional numeric cue ID.
        if !first.chars().all(|c| c.is_ascii_digit()) || first.is_empty() {
            return Err(CaptionParseError {
                line: start_line,
                message: format!("expected numeric SRT cue id or timestamp line, got {first:?}"),
            });
        }
        if block.len() < 2 {
            return Err(CaptionParseError {
                line: start_line,
                message: format!("SRT cue {first} is missing timestamp line"),
            });
        }
        (Some(first.to_owned()), 1usize)
    };

    let timing_line = block[timing_idx].trim();
    let (start_ms, end_ms) = parse_timing_line(timing_line, false, start_line + timing_idx)?;
    let text = block[timing_idx + 1..]
        .iter()
        .map(|l| maybe_trim_trailing(l, policy.trim_trailing_whitespace))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(SubtitleCue {
        id,
        start_ms,
        end_ms,
        text,
    })
}

fn parse_vtt(text: &str, policy: &NormalizePolicy) -> Result<Vec<SubtitleCue>, CaptionParseError> {
    if text.contains('\r') {
        return Err(CaptionParseError {
            line: 1,
            message: "unnormalized CR line ending in WebVTT input".to_owned(),
        });
    }
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.is_empty() {
        return Err(CaptionParseError {
            line: 1,
            message: "empty WebVTT input; missing WEBVTT header".to_owned(),
        });
    }
    let header = lines[0];
    let valid_header =
        header == "WEBVTT" || header.starts_with("WEBVTT ") || header.starts_with("WEBVTT\t");
    if !valid_header {
        return Err(CaptionParseError {
            line: 1,
            message: format!(
                "invalid WebVTT header {header:?}; expected line starting with WEBVTT"
            ),
        });
    }

    // Skip optional header metadata block up to the first blank line.
    let mut i = 1;
    while i < lines.len() && !lines[i].trim().is_empty() {
        if lines[i].contains("-->") {
            return Err(CaptionParseError {
                line: i + 1,
                message: "WebVTT header must be separated from cues by a blank line".to_owned(),
            });
        }
        i += 1;
    }

    let mut cues = Vec::new();
    while i < lines.len() {
        while i < lines.len() && lines[i].trim().is_empty() {
            i += 1;
        }
        if i >= lines.len() {
            break;
        }
        let block_start = i;
        while i < lines.len() && !lines[i].trim().is_empty() {
            i += 1;
        }
        let block = &lines[block_start..i];
        let first = block[0].trim();
        // Skip NOTE comment blocks, STYLE blocks, and REGION blocks.
        if first == "NOTE"
            || first.starts_with("NOTE ")
            || first.starts_with("NOTE\t")
            || first == "STYLE"
            || first == "REGION"
        {
            continue;
        }
        let cue = parse_vtt_block(block, block_start + 1, policy)?;
        cues.push(cue);
    }
    Ok(cues)
}

fn parse_vtt_block(
    block: &[&str],
    start_line: usize,
    policy: &NormalizePolicy,
) -> Result<SubtitleCue, CaptionParseError> {
    let first = block[0].trim();
    let (id, timing_idx) = if first.contains("-->") {
        (None, 0usize)
    } else {
        if block.len() < 2 {
            return Err(CaptionParseError {
                line: start_line,
                message: format!("WebVTT cue {first:?} is missing timestamp line"),
            });
        }
        (Some(first.to_owned()), 1usize)
    };
    let timing_line = block[timing_idx].trim();
    let (start_ms, end_ms) = parse_timing_line(timing_line, true, start_line + timing_idx)?;
    let text = block[timing_idx + 1..]
        .iter()
        .map(|l| maybe_trim_trailing(l, policy.trim_trailing_whitespace))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(SubtitleCue {
        id,
        start_ms,
        end_ms,
        text,
    })
}

fn parse_timing_line(
    line: &str,
    is_vtt: bool,
    line_no: usize,
) -> Result<(u64, u64), CaptionParseError> {
    let Some((lhs, rhs)) = line.split_once("-->") else {
        return Err(CaptionParseError {
            line: line_no,
            message: format!("malformed timestamp line {line:?}; missing '-->'"),
        });
    };
    let start_tok = lhs.trim();
    // WebVTT allows optional cue settings after the end timestamp separated by whitespace.
    let end_tok = if is_vtt {
        rhs.split_whitespace().next().unwrap_or("")
    } else {
        rhs.trim()
    };
    let start_ms = parse_timestamp(start_tok, is_vtt, line_no)?;
    let end_ms = parse_timestamp(end_tok, is_vtt, line_no)?;
    if end_ms < start_ms {
        return Err(CaptionParseError {
            line: line_no,
            message: format!(
                "cue end timestamp {end_tok:?} precedes start timestamp {start_tok:?}"
            ),
        });
    }
    Ok((start_ms, end_ms))
}

fn parse_timestamp(token: &str, is_vtt: bool, line_no: usize) -> Result<u64, CaptionParseError> {
    let sep = if is_vtt { '.' } else { ',' };
    let Some((hms, ms_str)) = token.split_once(sep) else {
        return Err(CaptionParseError {
            line: line_no,
            message: format!("malformed timestamp {token:?}; expected '{sep}' before milliseconds"),
        });
    };
    if ms_str.len() != 3 || !ms_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CaptionParseError {
            line: line_no,
            message: format!("malformed milliseconds in timestamp {token:?}"),
        });
    }
    let ms = parse_u64_digits(ms_str, token, line_no)?;
    let parts: Vec<&str> = hms.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [mm, ss] if is_vtt => {
            if mm.len() != 2 || ss.len() != 2 {
                return Err(CaptionParseError {
                    line: line_no,
                    message: format!("malformed MM:SS timestamp {token:?}"),
                });
            }
            (
                0u64,
                parse_u64_digits(mm, token, line_no)?,
                parse_u64_digits(ss, token, line_no)?,
            )
        }
        [hh, mm, ss] => {
            if hh.len() < 2 || mm.len() != 2 || ss.len() != 2 {
                return Err(CaptionParseError {
                    line: line_no,
                    message: format!("malformed HH:MM:SS timestamp {token:?}"),
                });
            }
            (
                parse_u64_digits(hh, token, line_no)?,
                parse_u64_digits(mm, token, line_no)?,
                parse_u64_digits(ss, token, line_no)?,
            )
        }
        _ => {
            return Err(CaptionParseError {
                line: line_no,
                message: format!("malformed timestamp {token:?}"),
            });
        }
    };
    if minutes >= 60 || seconds >= 60 {
        return Err(CaptionParseError {
            line: line_no,
            message: format!("timestamp {token:?} has out-of-range minutes or seconds"),
        });
    }
    hours
        .checked_mul(3_600_000)
        .and_then(|h| minutes.checked_mul(60_000).and_then(|m| h.checked_add(m)))
        .and_then(|hm| seconds.checked_mul(1_000).and_then(|s| hm.checked_add(s)))
        .and_then(|hms_ms| hms_ms.checked_add(ms))
        .ok_or_else(|| CaptionParseError {
            line: line_no,
            message: format!("timestamp {token:?} overflows u64 milliseconds"),
        })
}

fn parse_u64_digits(s: &str, full_token: &str, line_no: usize) -> Result<u64, CaptionParseError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CaptionParseError {
            line: line_no,
            message: format!("non-digit component {s:?} in timestamp {full_token:?}"),
        });
    }
    s.parse::<u64>().map_err(|_| CaptionParseError {
        line: line_no,
        message: format!("timestamp component {s:?} overflows in {full_token:?}"),
    })
}

/// Compare two parsed caption cue lists under `policy.timestamp_tolerance_ms`.
#[must_use]
pub fn diff_captions(
    orig: &[SubtitleCue],
    port: &[SubtitleCue],
    tolerance_ms: u64,
) -> Vec<CaptionCueDiff> {
    let mut diffs = Vec::new();
    let shared = orig.len().min(port.len());
    for i in 0..shared {
        let o = &orig[i];
        let p = &port[i];
        let start_drift = o.start_ms.abs_diff(p.start_ms);
        let end_drift = o.end_ms.abs_diff(p.end_ms);
        if start_drift > tolerance_ms || end_drift > tolerance_ms {
            diffs.push(CaptionCueDiff {
                cue_index: i,
                kind: CaptionDiffKind::CueTimestampDrift,
                detail: format!(
                    "cue {i} timing drifted: expected {}..={}ms, got {}..={}ms (tolerance {}ms)",
                    o.start_ms, o.end_ms, p.start_ms, p.end_ms, tolerance_ms
                ),
            });
        }
        if o.text != p.text {
            diffs.push(CaptionCueDiff {
                cue_index: i,
                kind: CaptionDiffKind::CueTextDrift,
                detail: format!(
                    "cue {i} text drifted: expected {:?}, got {:?}",
                    o.text, p.text
                ),
            });
        }
    }
    if orig.len() != port.len() {
        diffs.push(CaptionCueDiff {
            cue_index: shared,
            kind: CaptionDiffKind::CueCountMismatch,
            detail: format!(
                "cue count mismatch: expected {}, got {}",
                orig.len(),
                port.len()
            ),
        });
    }
    diffs
}
