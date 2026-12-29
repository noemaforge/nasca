//! Pure SSE contract model mirroring `formal/NascaProofs/SseContract.lean`,
//! plus concrete serde draft types for `ResponseDraft.sse` (issue #222).
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access.

mod model;
mod schema;

pub use self::model::{
    ModelIdOrdering, ModelSseDelta, ModelSseDeltaTarget, ModelSseEventSpec, ModelSseEventView,
    ModelSseFingerprint, ModelSseFrame, ModelSseStreamSpec, ModelSseViolation,
    model_compare_sse_streams, model_diff_sse_fingerprints, model_normalize_frames,
    model_sse_fingerprint, model_validate_sse_stream,
};
pub use self::schema::{
    SseEventDraft, SseHeartbeatDraft, SseIdOrdering, SseStreamDraft, is_event_stream_media_type,
};

#[cfg(test)]
mod tests;
