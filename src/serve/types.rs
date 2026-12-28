use crate::core::fence::{Grant, Refusal};
use crate::export::ExportError;
use crate::io::probe_runner::{DEFAULT_PROBE_TIMEOUT, ProbeError, refusal_message};
use crate::signing::SigningError;
use serde::Serialize;
use serde_json::{Map, Value};
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

/// Where requests go unless `--base-url` says otherwise, as in a probe plan.
pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:8080";

/// More operations than this get one tool for all of them.
pub const DEFAULT_TOOL_THRESHOLD: usize = 40;

/// The variable with the credential, as in a generated probe plan.
pub const TOKEN_VARIABLE: &str = "NASCA_PROBE_TOKEN";

/// Operations in one answer about the API.
pub(super) const DEFAULT_PAGE: usize = 50;
pub(super) const MAX_PAGE: usize = 200;

pub(super) const SCHEMA_PREFIX: &str = "#/components/schemas/";

/// Where the contract comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServeSource {
    /// The workspace of a repository; stored citations are re-verified.
    Workspace(PathBuf),
    /// A directory written by `nasca export`.
    Bundle {
        /// The directory.
        dir: PathBuf,
        /// Trusted keys. When there are any, the bundle must be signed by one.
        trusted_keys: Option<PathBuf>,
    },
}

/// Options of `nasca serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeOptions {
    /// Origin of the API.
    pub base_url: String,
    /// What the person who starts the server allows.
    pub grant: Grant,
    /// Most operations that get a tool each.
    pub threshold: usize,
    /// Limit for each request.
    pub timeout: Duration,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            base_url: DEFAULT_BASE_URL.to_owned(),
            grant: Grant::default(),
            threshold: DEFAULT_TOOL_THRESHOLD,
            timeout: DEFAULT_PROBE_TIMEOUT,
        }
    }
}

/// Failure to start serving.
#[derive(Debug)]
pub enum ServeError {
    /// The base URL is not usable, or is refused by the fence.
    BaseUrl(ProbeError),
    /// The contract cannot be read.
    Contract(ExportError),
    /// The keys or the bundle cannot be read.
    Bundle(SigningError),
    /// The bundle is not the one that was written or signed.
    Untrusted {
        /// Bundle directory.
        dir: PathBuf,
        /// Why.
        message: String,
    },
    /// The repository has no workspace.
    NoWorkspace(PathBuf),
    /// The credential cannot be a header value.
    Token,
}

impl ServeError {
    /// Stable CLI error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::BaseUrl(ProbeError::RemoteNotAllowed { .. }) => "remote_not_allowed",
            Self::BaseUrl(ProbeError::RemoteConfirmationRequired { .. }) => {
                "remote_confirmation_required"
            }
            Self::BaseUrl(_) => "invalid_base_url",
            Self::Contract(err) => err.code(),
            Self::Bundle(err) => err.code(),
            Self::Untrusted { .. } => "untrusted_bundle",
            Self::NoWorkspace(_) => "no_workspace",
            Self::Token => "invalid_token",
        }
    }
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BaseUrl(err) => write!(f, "{err}"),
            Self::Contract(err) => write!(f, "{err}"),
            Self::Bundle(err) => write!(f, "{err}"),
            Self::Untrusted { dir, message } => {
                write!(f, "will not serve {}: {message}", dir.display())
            }
            Self::NoWorkspace(repo) => write!(
                f,
                "{} has no Nasca workspace; run `nasca init` there, or give --bundle",
                repo.display()
            ),
            Self::Token => write!(
                f,
                "{TOKEN_VARIABLE} has a character that no header can have"
            ),
        }
    }
}

impl std::error::Error for ServeError {}

/// A call that sent nothing, or got no usable answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CallError {
    /// Stable code.
    pub code: &'static str,
    /// What is wrong.
    pub message: String,
}

impl CallError {
    pub(super) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(super) fn arguments(message: impl Into<String>) -> Self {
        Self::new("invalid_arguments", message)
    }
}

/// What the API answered.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Answer {
    /// `METHOD /path` of the operation.
    pub operation: String,
    /// HTTP status.
    pub status: u16,
    /// Its `Content-Type`.
    pub content_type: Option<String>,
    /// Its `Location`, which was not followed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// The body: parsed JSON, or other text as a string.
    pub body: Value,
    /// Why there is no body, or no JSON where the API promised some.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<&'static str>,
}

/// A tool for the MCP side to list.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolText {
    /// Tool name.
    pub name: String,
    /// Description, without prose of the contract.
    pub description: String,
    /// JSON Schema of the arguments.
    pub input_schema: Map<String, Value>,
    /// Whether it can only send `GET`.
    pub read_only: bool,
}

pub(super) fn refused(reason: Refusal) -> CallError {
    CallError::new("refused", refusal_message(reason))
}

pub(super) fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// `application/json` and the types that end in `+json`.
pub(super) fn is_json_type(media_type: &str) -> bool {
    let essence = media_type.split(';').next().unwrap_or_default().trim();
    let essence = essence.to_ascii_lowercase();
    essence == "application/json" || essence.ends_with("+json")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Path,
    Query,
    Header,
    Cookie,
}

impl Place {
    pub(super) const ALL: [Self; 4] = [Self::Path, Self::Query, Self::Header, Self::Cookie];

    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Query => "query",
            Self::Header => "header",
            Self::Cookie => "cookie",
        }
    }
}

#[derive(Debug)]
pub(super) struct Parameter {
    pub(super) name: String,
    pub(super) place: Place,
    pub(super) required: bool,
    pub(super) schema: Value,
    /// Whether an array is written as repeated parameters.
    pub(super) explode: bool,
    /// Whether it has a serialization that is not the default of its place.
    pub(super) unusual: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BodyForm {
    Json,
    Form,
    Text,
}

#[derive(Debug)]
pub(super) struct RequestBody {
    pub(super) required: bool,
    pub(super) media_type: String,
    /// `None` when Nasca cannot write the media type.
    pub(super) form: Option<BodyForm>,
    pub(super) schema: Value,
}

#[derive(Debug)]
pub(super) enum Credential {
    None,
    /// Headers that carry the token, each with what comes before it.
    Headers {
        headers: Vec<(String, &'static str)>,
        optional: bool,
    },
    Unsupported,
}

#[derive(Debug)]
pub(super) enum Piece {
    Text(String),
    Argument(String),
}

/// What it takes to call one operation.
#[derive(Debug)]
pub(super) struct Endpoint {
    pub(super) source: Option<String>,
    pub(super) path: Vec<Piece>,
    pub(super) parameters: Vec<Parameter>,
    /// Parameters that are not for the agent, as `place name`.
    pub(super) left_out: Vec<String>,
    pub(super) body: Option<RequestBody>,
    pub(super) credential: Credential,
    pub(super) responses: Value,
}
