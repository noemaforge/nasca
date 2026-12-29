//! Concrete serde contract types for SSE streams attached to `ResponseDraft`
//! (issue #222).

use crate::core::fragment::{Citation, FragmentError, PropertyDraft};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Event ID ordering guarantee for a concrete SSE stream contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SseIdOrdering {
    /// No monotonic ID guarantee.
    #[default]
    None,
    /// Non-heartbeat frame IDs must be non-decreasing (until a `reset` event).
    Monotonic,
}

impl SseIdOrdering {
    /// Stable wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Monotonic => "monotonic",
        }
    }
}

/// Optional SSE heartbeat comment frame declaration (e.g. `: ping`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseHeartbeatDraft {
    /// Heartbeat comment frame text (e.g. `: ping` or `ping`).
    pub comment: String,
    /// Citation proving the heartbeat frame is emitted by the server.
    pub citation: Citation,
}

impl SseHeartbeatDraft {
    /// Validate this heartbeat declaration at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        if self.comment.trim().is_empty() {
            return Err(FragmentError::MissingField {
                field: format!("{pointer}.comment"),
            });
        }
        self.citation.validate_at(&format!("{pointer}.citation"))
    }
}

/// One declared SSE event type inside an [`SseStreamDraft`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseEventDraft {
    /// Event name (`event: <name>` on the wire).
    pub name: String,
    /// Optional shared component schema reference for the JSON `data:` payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_ref: Option<String>,
    /// Optional inline object properties for the JSON `data:` payload.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, PropertyDraft>,
    /// Whether this event terminates the logical stream.
    #[serde(default, skip_serializing_if = "is_false")]
    pub terminal: bool,
    /// Whether this event resets monotonic ID tracking.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reset: bool,
    /// Optional inferred prose description (never part of the structural fingerprint).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Citation proving this SSE event name is emitted by the server.
    pub citation: Citation,
}

impl SseEventDraft {
    /// Validate this event declaration at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        if self.name.trim().is_empty() {
            return Err(FragmentError::MissingField {
                field: format!("{pointer}.name"),
            });
        }
        if let Some(schema_ref) = &self.schema_ref
            && schema_ref.trim().is_empty()
        {
            return Err(FragmentError::MissingField {
                field: format!("{pointer}.schema_ref"),
            });
        }
        if self.schema_ref.is_some() && !self.properties.is_empty() {
            return Err(FragmentError::InvalidSseContract {
                pointer: pointer.to_owned(),
                reason: "declares both schema_ref and inline properties; use at most one"
                    .to_owned(),
            });
        }
        if let Some(description) = &self.description
            && description.trim().is_empty()
        {
            return Err(FragmentError::MissingField {
                field: format!("{pointer}.description"),
            });
        }
        self.citation.validate_at(&format!("{pointer}.citation"))?;
        for (prop_name, prop) in &self.properties {
            if prop_name.trim().is_empty() {
                return Err(FragmentError::MissingField {
                    field: format!("{pointer}.properties property name"),
                });
            }
            prop.validate_at(&format!("{pointer}.properties.{prop_name}"))?;
        }
        Ok(())
    }

    /// The shared component schema name referenced by this event, if any.
    #[must_use]
    pub fn schema_name(&self) -> Option<&str> {
        self.schema_ref.as_deref()
    }
}

/// Concrete SSE stream contract attached to a `text/event-stream` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseStreamDraft {
    /// Declared SSE event types (must be non-empty with unique names).
    pub events: Vec<SseEventDraft>,
    /// Event ID ordering guarantee.
    #[serde(default)]
    pub id_ordering: SseIdOrdering,
    /// Whether the endpoint supports `Last-Event-ID` reconnect.
    #[serde(default, skip_serializing_if = "is_false")]
    pub last_event_id_reconnect: bool,
    /// Optional heartbeat comment frame declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat: Option<SseHeartbeatDraft>,
    /// Citation proving `Last-Event-ID` is read by the server (required when
    /// `last_event_id_reconnect` is `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconnect_citation: Option<Citation>,
    /// Optional inferred prose description (never part of the structural fingerprint).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl SseStreamDraft {
    /// Validate this SSE stream contract at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        if self.events.is_empty() {
            return Err(FragmentError::InvalidSseContract {
                pointer: pointer.to_owned(),
                reason: "events must be non-empty".to_owned(),
            });
        }
        let mut seen_names = BTreeSet::new();
        for (index, event) in self.events.iter().enumerate() {
            let ev_pointer = format!("{pointer}.events[{index}]");
            event.validate_at(&ev_pointer)?;
            if !seen_names.insert(event.name.as_str()) {
                return Err(FragmentError::InvalidSseContract {
                    pointer: ev_pointer,
                    reason: format!("duplicate SSE event name {:?}", event.name),
                });
            }
        }
        if let Some(heartbeat) = &self.heartbeat {
            heartbeat.validate_at(&format!("{pointer}.heartbeat"))?;
        }
        if self.last_event_id_reconnect {
            match &self.reconnect_citation {
                Some(citation) => {
                    citation.validate_at(&format!("{pointer}.reconnect_citation"))?;
                }
                None => {
                    return Err(FragmentError::InvalidSseContract {
                        pointer: format!("{pointer}.reconnect_citation"),
                        reason: "required when last_event_id_reconnect is true".to_owned(),
                    });
                }
            }
        } else if let Some(citation) = &self.reconnect_citation {
            citation.validate_at(&format!("{pointer}.reconnect_citation"))?;
        }
        if let Some(description) = &self.description
            && description.trim().is_empty()
        {
            return Err(FragmentError::MissingField {
                field: format!("{pointer}.description"),
            });
        }
        Ok(())
    }

    /// All shared schema names referenced by events in this stream.
    pub fn referenced_schema_names(&self) -> impl Iterator<Item = &str> {
        self.events.iter().filter_map(SseEventDraft::schema_name)
    }
}

/// Whether `content_type` has media type essence `text/event-stream`
/// (case-insensitive, ignoring parameters such as `; charset=utf-8`).
#[must_use]
pub fn is_event_stream_media_type(content_type: &str) -> bool {
    let essence = content_type.split(';').next().unwrap_or("").trim();
    essence.eq_ignore_ascii_case("text/event-stream")
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_false(value: &bool) -> bool {
    !*value
}
