//! `nasca serve`: call the operations of a contract through MCP (issue #150).
//!
//! [`crate::core::serve`] decides which operations are offered and what a call
//! leads to, and [`crate::core::fence`] whether its request may be sent. This
//! module reads the contract, describes the arguments of each operation, and makes
//! the request. `crate::mcp::serve` is the MCP side.
//!
//! Arguments cannot change the method, the origin or the path template of an
//! operation: a path argument is one encoded segment, only parameters of the
//! contract are taken, none sets the host, the framing, the credentials or another
//! method, and redirects are not followed.
//!
//! Prose of the contract (summaries and descriptions) is not shown, as in
//! [`crate::context`]: an agent could take it for instructions.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;

use crate::app::{EVIDENCE_FILENAME, OPENAPI_FILENAME};
use crate::core::fence::{Grant, Refusal};
use crate::core::fingerprint::resolve_local_ref;
use crate::core::path_template::is_plausible_regex;
use crate::core::serve::{
    GENERIC_TOOL, Operation, Outcome, Surface, call, split, surface as make_surface,
};
use crate::export::{
    BUNDLE_FORMAT_VERSION, Bundle, BundleManifest, BundleOperation, ExportError, ExportSource,
    all_operations, from_documents,
};
use crate::io::pointer::{STATIC_FALLBACK_POINTER, route_pointer, unescape_token};
use crate::io::probe_runner::{
    BaseUrlPolicy, DEFAULT_MAX_RESPONSE_SIZE, DEFAULT_PROBE_TIMEOUT, Method, PreparedRequest,
    ProbeError, encode_path_segment, fence_host, http_agent, refusal_message, send_request,
    validate_base_url,
};
use crate::io::sha256::sha256_hex;
use crate::signing::{SigningError, printable, read_directory, verify_bundle};

/// Where requests go unless `--base-url` says otherwise, as in a probe plan.
pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:8080";

/// More operations than this get one tool for all of them.
pub const DEFAULT_TOOL_THRESHOLD: usize = 40;

/// The variable with the credential, as in a generated probe plan.
pub const TOKEN_VARIABLE: &str = "NASCA_PROBE_TOKEN";

/// Operations in one answer about the API.
const DEFAULT_PAGE: usize = 50;
const MAX_PAGE: usize = 200;

const SCHEMA_PREFIX: &str = "#/components/schemas/";

/// Headers that belong to HTTP or to the credential, not to the agent.
const TRANSPORT_HEADERS: [&str; 15] = [
    "accept",
    "authorization",
    "connection",
    "content-encoding",
    "content-length",
    "content-type",
    "cookie",
    "expect",
    "forwarded",
    "host",
    "keep-alive",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Headers that a proxy sets, and that servers believe about the path, the host or the
/// client.
const PROXY_HEADERS: [&str; 13] = [
    "cf-connecting-ip",
    "client-ip",
    "true-client-ip",
    "via",
    "x-client-ip",
    "x-cluster-client-ip",
    "x-host",
    "x-http-host-override",
    "x-original-host",
    "x-original-uri",
    "x-original-url",
    "x-real-ip",
    "x-rewrite-url",
];

/// Parameters that some servers take for the method of the request, as
/// [`plain_name`] writes them.
const METHOD_OVERRIDES: [&str; 6] = [
    "-method",
    "x-http-method",
    "x-http-method-override",
    "x-method",
    "x-method-override",
    "x-original-method",
];

/// A parameter name as servers compare it: some do not tell `_` from `-`, and some
/// read `name[]` as `name`.
fn plain_name(name: &str) -> String {
    let name = name.split('[').next().unwrap_or(name).trim();
    name.to_ascii_lowercase().replace('_', "-")
}

/// Whether a header belongs to HTTP or to a proxy.
fn is_transport_header(name: &str) -> bool {
    let name = plain_name(name);
    TRANSPORT_HEADERS.contains(&name.as_str())
        || PROXY_HEADERS.contains(&name.as_str())
        || ["x-forwarded", "x-envoy-", "proxy-"]
            .iter()
            .any(|start| name.starts_with(start))
}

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
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn arguments(message: impl Into<String>) -> Self {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Path,
    Query,
    Header,
    Cookie,
}

impl Place {
    const ALL: [Self; 4] = [Self::Path, Self::Query, Self::Header, Self::Cookie];

    const fn name(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Query => "query",
            Self::Header => "header",
            Self::Cookie => "cookie",
        }
    }
}

#[derive(Debug)]
struct Parameter {
    name: String,
    place: Place,
    required: bool,
    schema: Value,
    /// Whether an array is written as repeated parameters.
    explode: bool,
    /// Whether it has a serialization that is not the default of its place.
    unusual: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyForm {
    Json,
    Form,
    Text,
}

#[derive(Debug)]
struct RequestBody {
    required: bool,
    media_type: String,
    /// `None` when Nasca cannot write the media type.
    form: Option<BodyForm>,
    schema: Value,
}

#[derive(Debug)]
enum Credential {
    None,
    /// Headers that carry the token, each with what comes before it.
    Headers {
        headers: Vec<(String, &'static str)>,
        optional: bool,
    },
    Unsupported,
}

#[derive(Debug)]
enum Piece {
    Text(String),
    Argument(String),
}

/// What it takes to call one operation.
#[derive(Debug)]
struct Endpoint {
    source: Option<String>,
    path: Vec<Piece>,
    parameters: Vec<Parameter>,
    /// Parameters that are not for the agent, as `place name`.
    left_out: Vec<String>,
    body: Option<RequestBody>,
    credential: Credential,
    responses: Value,
}

/// A contract that is being served.
pub struct Api {
    base: Url,
    grant: Grant,
    threshold: usize,
    contract: Value,
    origin: Value,
    surface: Surface,
    withheld: Vec<Operation>,
    endpoints: HashMap<String, Endpoint>,
    agent: ureq::Agent,
    token: Option<String>,
}

/// Arguments of the tool that says what is served.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AboutArgs {
    operation: Option<String>,
    text: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

/// Without the token.
impl fmt::Debug for Api {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Api")
            .field("summary", &self.summary())
            .finish_non_exhaustive()
    }
}

impl Api {
    /// Read the contract and decide what is served. `token` is the value of
    /// [`TOKEN_VARIABLE`]. Sends nothing.
    ///
    /// # Errors
    ///
    /// See [`ServeError`].
    pub fn open(
        source: &ServeSource,
        options: &ServeOptions,
        token: Option<String>,
    ) -> Result<Self, ServeError> {
        let policy = BaseUrlPolicy::new(options.grant.allow_remote, options.grant.confirm_remote);
        let base = validate_base_url(&options.base_url, policy).map_err(ServeError::BaseUrl)?;
        let token = token.filter(|token| !token.is_empty());
        if token
            .as_ref()
            .is_some_and(|token| !token.chars().all(|c| c == ' ' || c.is_ascii_graphic()))
        {
            return Err(ServeError::Token);
        }
        // Opening a workspace would create one.
        if let ServeSource::Workspace(repo) = source
            && !repo.join(".nasca").join("state.db").is_file()
        {
            return Err(ServeError::NoWorkspace(repo.clone()));
        }
        let (bundle, signed_by) = match source {
            ServeSource::Workspace(repo) => (
                crate::export::build(&ExportSource::Workspace(repo.clone()))
                    .map_err(ServeError::Contract)?,
                None,
            ),
            ServeSource::Bundle { dir, trusted_keys } => read_bundle(dir, trusted_keys.as_deref())?,
        };
        let origin = json!({
            "from": match source {
                ServeSource::Workspace(_) => "workspace",
                ServeSource::Bundle { .. } => "bundle",
            },
            "commit": bundle.manifest.commit.as_deref().map(printable),
            "signed_by": signed_by,
        });
        let contract: Value = serde_yaml_ng::from_str(&bundle.openapi).map_err(|err| {
            ServeError::Contract(ExportError::Input(
                crate::standalone::StandaloneError::SpecYaml {
                    path: PathBuf::from(OPENAPI_FILENAME),
                    message: err.to_string(),
                },
            ))
        })?;
        let mut plain: HashMap<(String, String), bool> = HashMap::new();
        for operation in all_operations(&contract) {
            let http = operation.pointer != STATIC_FALLBACK_POINTER
                && operation
                    .body
                    .get("x-transport")
                    .is_none_or(|transport| transport == "http");
            *plain
                .entry((operation.method, operation.path))
                .or_insert(true) &= http;
        }
        let mut operations = Vec::new();
        let mut endpoints = HashMap::new();
        for (key, operation) in &bundle.operations.operations {
            let route = (operation.method.clone(), operation.path.clone());
            operations.push(Operation {
                key: key.clone(),
                method: operation.method.clone(),
                path: operation.path.clone(),
                http: plain.get(&route).copied().unwrap_or(false),
            });
            endpoints.insert(
                key.clone(),
                Endpoint::read(&contract, &bundle, operation, options.grant.mutations),
            );
        }
        let (offered, withheld) = split(options.grant, operations);
        Ok(Self {
            agent: http_agent(&base, options.timeout, "nasca-serve/0.1"),
            base,
            grant: options.grant,
            threshold: options.threshold,
            contract,
            origin,
            surface: make_surface(options.threshold, offered),
            withheld,
            endpoints,
            token,
        })
    }

    fn offered(&self) -> Vec<(Option<&str>, &Operation)> {
        match &self.surface {
            Surface::Tools(named) => named
                .iter()
                .map(|(name, operation)| (Some(name.as_str()), operation))
                .collect(),
            Surface::Generic(operations) => operations
                .iter()
                .map(|operation| (None, operation))
                .collect(),
        }
    }

    /// One line that says what is served, and in which form.
    #[must_use]
    pub fn summary(&self) -> String {
        let (offered, withheld) = (self.offered().len(), self.withheld.len());
        let form = match &self.surface {
            Surface::Tools(_) => "one tool for each operation".to_owned(),
            Surface::Generic(_) => format!("one tool, {GENERIC_TOOL}, for all operations"),
        };
        let methods = if self.grant.mutations {
            "all methods"
        } else {
            "GET only"
        };
        format!(
            "Mode: {form}. Operations offered: {offered} (threshold {}), withheld: {withheld}. \
             {methods}. Requests go to {}.",
            self.threshold,
            self.base.origin().ascii_serialization()
        )
    }

    /// The tools, in the order in which they are listed.
    #[must_use]
    pub fn tools(&self) -> Vec<ToolText> {
        let mut tools = vec![ToolText {
            name: crate::core::serve::ABOUT_TOOL.to_owned(),
            description: format!(
                "What this server offers of the API, found in its source code by Nasca. {} \
                 Without arguments it lists the operations, also those that are withheld and \
                 why. With `operation` it shows the arguments, the responses and the source \
                 of one. It sends no request.",
                self.summary()
            ),
            input_schema: object(json!({
                "type": "object",
                "properties": {
                    "operation": {"type": "string", "description": "Show this operation."},
                    "text": {
                        "type": "string",
                        "description": "List only operations with this text in the key, the method, the path or a schema name.",
                    },
                    "offset": {"type": "integer", "minimum": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_PAGE},
                },
                "additionalProperties": false,
            })),
            read_only: true,
        }];
        match &self.surface {
            Surface::Tools(named) => {
                tools.extend(
                    named
                        .iter()
                        .map(|(name, operation)| self.tool(name, operation)),
                );
            }
            Surface::Generic(operations) => tools.push(ToolText {
                name: GENERIC_TOOL.to_owned(),
                description: format!(
                    "Call one operation of the API and return its status and body. {} Find the \
                     operation and its arguments with {} first.",
                    self.summary(),
                    crate::core::serve::ABOUT_TOOL
                ),
                input_schema: object(json!({
                    "type": "object",
                    "properties": {
                        "operation": {"type": "string"},
                        "path": {"type": "object"},
                        "query": {"type": "object"},
                        "header": {"type": "object"},
                        "cookie": {"type": "object"},
                        "body": {},
                    },
                    "required": ["operation"],
                    "additionalProperties": false,
                })),
                read_only: operations.iter().all(|operation| operation.method == "GET"),
            }),
        }
        tools
    }

    fn tool(&self, name: &str, operation: &Operation) -> ToolText {
        let mut description = format!(
            "{} {}. Returns the status and body of the response.",
            operation.method,
            printable(&operation.path)
        );
        let mut input_schema = Map::new();
        if let Some(endpoint) = self.endpoints.get(&operation.key) {
            if let Some(source) = &endpoint.source {
                description.push_str(&format!(" Source: {source}."));
            }
            for problem in endpoint.problems() {
                description.push_str(&format!(" {problem}"));
            }
            let mut definitions = Definitions::new(&self.contract);
            input_schema = object(endpoint.arguments(&mut definitions));
            let definitions = definitions.finish();
            if !definitions.is_empty() {
                input_schema.insert("$defs".to_owned(), Value::Object(definitions));
            }
        }
        ToolText {
            name: name.to_owned(),
            description,
            input_schema,
            read_only: operation.method == "GET",
        }
    }

    /// Answer the tool that says what is served.
    ///
    /// # Errors
    ///
    /// Arguments that are not valid, or an operation that does not exist.
    pub fn about(&self, arguments: Map<String, Value>) -> Result<Value, CallError> {
        let arguments: AboutArgs = serde_json::from_value(Value::Object(arguments))
            .map_err(|err| CallError::arguments(err.to_string()))?;
        let withheld = self.withheld.iter().map(|operation| {
            let reason = if operation.http {
                "not a GET; the person who starts the server can allow it with --allow-mutations"
            } else {
                "not one request with one response"
            };
            (operation, None, Some(reason))
        });
        let mut all: Vec<(&Operation, Option<&str>, Option<&str>)> = self
            .offered()
            .into_iter()
            .map(|(tool, operation)| (operation, tool.or(Some(GENERIC_TOOL)), None))
            .chain(withheld)
            .collect();
        all.sort_by(|a, b| a.0.key.cmp(&b.0.key));
        let entry = |(operation, tool, withheld): &(&Operation, Option<&str>, Option<&str>)| {
            let mut entry = json!({
                "operation": operation.key,
                "method": operation.method,
                "path": operation.path,
                "source": self.endpoints.get(&operation.key).and_then(|one| one.source.clone()),
            });
            match withheld {
                Some(reason) => entry["withheld"] = json!(reason),
                None => entry["tool"] = json!(tool),
            }
            entry
        };
        if let Some(key) = &arguments.operation {
            if arguments.text.is_some() || arguments.offset.is_some() || arguments.limit.is_some() {
                return Err(CallError::arguments(
                    "`operation` cannot be combined with `text`, `offset` or `limit`",
                ));
            }
            let found = all.iter().find(|(operation, ..)| &operation.key == key);
            let (Some(found), Some(endpoint)) = (found, self.endpoints.get(key)) else {
                return Err(CallError::new(
                    "unknown_operation",
                    format!("the contract has no operation {key:?}"),
                ));
            };
            let mut entry = entry(found);
            let mut definitions = Definitions::new(&self.contract);
            entry["arguments"] = endpoint.arguments(&mut definitions);
            entry["responses"] = definitions.responses(&endpoint.responses);
            entry["notes"] = json!(endpoint.problems());
            entry["credential"] = json!(endpoint.credential_text());
            entry["$defs"] = Value::Object(definitions.finish());
            return Ok(entry);
        }
        if let Some(text) = &arguments.text {
            let text = text.to_lowercase();
            all.retain(|(operation, ..)| {
                let has = |value: &str| value.to_lowercase().contains(&text);
                has(&operation.key)
                    || has(&format!("{} {}", operation.method, operation.path))
                    || self.endpoints.get(&operation.key).is_some_and(|endpoint| {
                        let mut definitions = Definitions::new(&self.contract);
                        endpoint.arguments(&mut definitions);
                        definitions.responses(&endpoint.responses);
                        definitions.finish().keys().any(|name| has(name))
                    })
            });
        }
        let limit = arguments.limit.unwrap_or(DEFAULT_PAGE);
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(CallError::arguments(format!(
                "`limit` must be between 1 and {MAX_PAGE}"
            )));
        }
        let page: Vec<Value> = all
            .iter()
            .skip(arguments.offset.unwrap_or(0))
            .take(limit)
            .map(entry)
            .collect();
        Ok(json!({
            "mode": match &self.surface {
                Surface::Tools(_) => "tool_per_operation",
                Surface::Generic(_) => "generic",
            },
            "summary": self.summary(),
            "threshold": self.threshold,
            "offered": self.offered().len(),
            "withheld": self.withheld.len(),
            "mutations_allowed": self.grant.mutations,
            "base_url": self.base.origin().ascii_serialization(),
            "contract": self.origin,
            "total": all.len(),
            "returned": page.len(),
            "operations": page,
        }))
    }

    /// Call an operation through `tool`. `None` when there is no such tool.
    ///
    /// # Errors
    ///
    /// Arguments that are not valid, a refusal of the fence, or a request that
    /// failed. An HTTP error status is an answer.
    pub fn call(
        &self,
        tool: &str,
        mut arguments: Map<String, Value>,
    ) -> Option<Result<Answer, CallError>> {
        let mut key = None;
        if let Surface::Generic(_) = &self.surface {
            if tool != GENERIC_TOOL {
                return None;
            }
            match arguments.remove("operation") {
                Some(Value::String(operation)) => key = Some(operation),
                _ => {
                    return Some(Err(CallError::arguments(
                        "`operation` must be the key of an operation",
                    )));
                }
            }
        }
        let host = fence_host(&self.base)?;
        match call(self.grant, host, &self.surface, tool, key.as_deref()) {
            Outcome::Unknown => key.map(|key| {
                let withheld = self.withheld.iter().any(|operation| operation.key == key);
                Err(if withheld {
                    CallError::new("operation_withheld", format!("{key:?} is withheld"))
                } else {
                    CallError::new(
                        "unknown_operation",
                        format!("the contract has no operation {key:?}"),
                    )
                })
            }),
            Outcome::Refused(reason) => Some(Err(refused(reason))),
            Outcome::Sent(operation) => Some(self.send(operation, arguments)),
        }
    }

    fn send(
        &self,
        operation: &Operation,
        arguments: Map<String, Value>,
    ) -> Result<Answer, CallError> {
        let route = format!("{} {}", operation.method, operation.path);
        let endpoint = self
            .endpoints
            .get(&operation.key)
            .ok_or_else(|| CallError::new("unknown_operation", route.clone()))?;
        let method = Method::parse(&operation.method)
            .ok_or_else(|| CallError::new("unsupported_method", operation.method.clone()))?;
        let mut request = PreparedRequest {
            caller: crate::core::fence::Caller::Tool,
            grant: self.grant,
            method,
            url: self.base.clone(),
            headers: Vec::new(),
            body: None,
        };
        endpoint.fill(arguments, &mut request)?;
        endpoint.authorize(self.token.as_deref(), &mut request)?;
        let failed = |err: crate::io::probe_runner::ProbeRunError| {
            let message = err.to_string();
            let message = message.strip_prefix("probe step ").unwrap_or(&message);
            CallError::new("request_failed", message)
        };
        let response = send_request(&self.agent, &request, &route).map_err(failed)?;
        let status = response.status().as_u16();
        let header = |name: ureq::http::HeaderName| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        };
        let content_type = header(ureq::http::header::CONTENT_TYPE);
        let location = header(ureq::http::header::LOCATION);
        let bytes = response
            .into_body()
            .with_config()
            .limit(DEFAULT_MAX_RESPONSE_SIZE as u64)
            .read_to_vec()
            .map_err(|err| match err {
                ureq::Error::BodyExceedsLimit(_) => CallError::new(
                    "response_too_large",
                    format!(
                        "status {status}, and a body of more than {DEFAULT_MAX_RESPONSE_SIZE} bytes"
                    ),
                ),
                err => failed(crate::io::probe_runner::map_ureq_error(&route, err)),
            })?;
        let is_json = content_type.as_deref().is_some_and(is_json_type);
        let (body, note) = match serde_json::from_slice(&bytes) {
            _ if bytes.is_empty() => (Value::Null, None),
            Ok(body) if is_json => (body, None),
            parsed => match String::from_utf8(bytes) {
                Ok(text) if is_json && parsed.is_err() => {
                    (Value::String(text), Some("the body is not valid JSON"))
                }
                Ok(text) => (Value::String(text), None),
                Err(_) => (Value::Null, Some("the body is not text and was left out")),
            },
        };
        Ok(Answer {
            operation: route,
            status,
            content_type,
            location,
            body,
            note,
        })
    }
}

fn refused(reason: Refusal) -> CallError {
    CallError::new("refused", refusal_message(reason))
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// `application/json` and the types that end in `+json`.
fn is_json_type(media_type: &str) -> bool {
    let essence = media_type.split(';').next().unwrap_or_default().trim();
    let essence = essence.to_ascii_lowercase();
    essence == "application/json" || essence.ends_with("+json")
}

/// Read a bundle, and check it before anything in it is used.
fn read_bundle(
    dir: &Path,
    trusted_keys: Option<&Path>,
) -> Result<(Bundle, Option<String>), ServeError> {
    let untrusted = |message: String| ServeError::Untrusted {
        dir: dir.to_path_buf(),
        message,
    };
    let read = |name: &str| {
        let path = dir.join(name);
        let error = |message: String| {
            ServeError::Bundle(SigningError::Bundle {
                path: path.clone(),
                message,
            })
        };
        let kind = fs::symlink_metadata(&path).map_err(|err| error(err.to_string()))?;
        if !kind.is_file() {
            return Err(error("not a regular file".to_owned()));
        }
        fs::read_to_string(&path).map_err(|err| error(err.to_string()))
    };
    let text = read("manifest.json")?;
    let manifest: BundleManifest = serde_json::from_str(&text).map_err(|err| {
        untrusted(format!(
            "manifest.json is not that of `nasca export`: {}",
            printable(&err.to_string())
        ))
    })?;
    if manifest.format_version != BUNDLE_FORMAT_VERSION {
        return Err(untrusted(format!(
            "its format is {}, and this Nasca reads {BUNDLE_FORMAT_VERSION}",
            printable(&manifest.format_version)
        )));
    }
    let (openapi, evidence) = (read(OPENAPI_FILENAME)?, read(EVIDENCE_FILENAME)?);
    let signed_by = match (&manifest.signature, trusted_keys) {
        (Some(signature), None) => {
            return Err(untrusted(format!(
                "it is signed by {}, and there are no keys to check that with; give --trusted-keys",
                printable(&signature.key_id)
            )));
        }
        (_, Some(keys)) => {
            let report = verify_bundle(dir, keys).map_err(ServeError::Bundle)?;
            if report.exit_code != 0 {
                return Err(untrusted(report.render().trim_end().to_owned()));
            }
            report.key_id
        }
        (None, None) => {
            let files = read_directory(dir).map_err(ServeError::Bundle)?;
            if files != manifest.files {
                return Err(untrusted(
                    "its files are not those that manifest.json lists".to_owned(),
                ));
            }
            None
        }
    };
    // What was checked is what was read before.
    let same = |name: &str, contents: &str| {
        manifest.files.get(name).map(String::as_str) == Some(&sha256_hex(contents.as_bytes()))
    };
    if read("manifest.json")? != text
        || !same(OPENAPI_FILENAME, &openapi)
        || !same(EVIDENCE_FILENAME, &evidence)
    {
        return Err(untrusted("it changed while it was read".to_owned()));
    }
    let mut bundle = from_documents(
        openapi,
        evidence,
        None,
        &dir.join(OPENAPI_FILENAME),
        &dir.join(EVIDENCE_FILENAME),
    )
    .map_err(ServeError::Contract)?;
    bundle.manifest = manifest;
    Ok((bundle, signed_by))
}

impl Endpoint {
    fn read(
        contract: &Value,
        bundle: &Bundle,
        operation: &BundleOperation,
        mutations: bool,
    ) -> Self {
        let source = bundle
            .source_map
            .elements
            .get(&route_pointer(&operation.method, &operation.path))
            .and_then(|entry| {
                let (file, start) = (entry.file.as_deref()?, entry.start_line?);
                Some(match entry.end_line {
                    Some(end) if end != start => format!("{}:{start}-{end}", printable(file)),
                    _ => format!("{}:{start}", printable(file)),
                })
            });
        let credential = read_credential(contract, &operation.security);
        let api_keys = api_keys(contract);
        let mut parameters: Vec<Parameter> = Vec::new();
        let mut left_out = Vec::new();
        for parameter in operation.parameters.as_array().into_iter().flatten() {
            let parameter = resolve_local_ref(contract, parameter, 0);
            let text = |key: &str| parameter.get(key).and_then(Value::as_str);
            let place = text("in")
                .and_then(|text| Place::ALL.into_iter().find(|place| place.name() == text));
            let (Some(name), Some(place)) = (text("name"), place) else {
                continue;
            };
            let plain = plain_name(name);
            let kept_back = (place == Place::Header && is_transport_header(name))
                || api_keys.contains(&(place.name().to_owned(), plain.clone()))
                || (place != Place::Path
                    && !mutations
                    && METHOD_OVERRIDES.contains(&plain.as_str()));
            if kept_back {
                left_out.push(format!("{} {}", place.name(), printable(name)));
                continue;
            }
            let default_style = match place {
                Place::Path | Place::Header => "simple",
                Place::Query | Place::Cookie => "form",
            };
            parameters.push(Parameter {
                name: name.to_owned(),
                place,
                required: place == Place::Path
                    || parameter.get("required").and_then(Value::as_bool) == Some(true),
                schema: parameter
                    .get("schema")
                    .cloned()
                    .unwrap_or(Value::Bool(true)),
                explode: parameter
                    .get("explode")
                    .and_then(Value::as_bool)
                    .unwrap_or(default_style == "form"),
                unusual: text("style").is_some_and(|style| style != default_style)
                    || parameter.get("content").is_some()
                    || parameter
                        .get("schema")
                        .is_some_and(|schema| !is_writable(contract, schema, true, 0)),
            });
        }
        let path = split_path(&operation.path, &parameters);
        for piece in &path {
            if let Piece::Argument(name) = piece
                && !parameters
                    .iter()
                    .any(|one| one.place == Place::Path && &one.name == name)
            {
                parameters.push(Parameter {
                    name: name.clone(),
                    place: Place::Path,
                    required: true,
                    schema: json!({"type": "string"}),
                    explode: false,
                    unusual: false,
                });
            }
        }
        Self {
            source,
            path,
            parameters,
            left_out,
            body: read_body(contract, &operation.request_body),
            credential,
            responses: operation.responses.clone(),
        }
    }

    /// What an agent should know that the schema does not say.
    fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if !self.left_out.is_empty() {
            problems.push(format!("Not for you to set: {}.", self.left_out.join(", ")));
        }
        for parameter in self.parameters.iter().filter(|one| one.unusual) {
            problems.push(format!(
                "The {} parameter {} cannot be sent.",
                parameter.place.name(),
                printable(&parameter.name)
            ));
        }
        if let Some(body) = &self.body
            && body.form.is_none()
        {
            problems.push(format!(
                "A body of type {} cannot be sent.",
                printable(&body.media_type)
            ));
        }
        if matches!(self.credential, Credential::Unsupported) {
            problems.push("Its kind of credential is not supported.".to_owned());
        }
        problems
    }

    fn credential_text(&self) -> String {
        match &self.credential {
            Credential::None => "none stated in the contract; none is sent".to_owned(),
            Credential::Unsupported => "not supported".to_owned(),
            Credential::Headers { headers, .. } => {
                let names: Vec<String> = headers.iter().map(|(name, _)| printable(name)).collect();
                format!("{TOKEN_VARIABLE}, sent as {}", names.join(" and "))
            }
        }
    }

    /// JSON Schema of the arguments: one object for each place, and `body`.
    fn arguments(&self, definitions: &mut Definitions<'_>) -> Value {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for place in Place::ALL {
            let mut members = Map::new();
            let mut needed = Vec::new();
            for parameter in self.parameters.iter().filter(|one| one.place == place) {
                members.insert(
                    parameter.name.clone(),
                    definitions.schema(&parameter.schema),
                );
                if parameter.required {
                    needed.push(parameter.name.clone());
                }
            }
            if members.is_empty() {
                continue;
            }
            if !needed.is_empty() {
                required.push(place.name());
            }
            properties.insert(
                place.name().to_owned(),
                json!({
                    "type": "object",
                    "properties": members,
                    "required": needed,
                    "additionalProperties": false,
                }),
            );
        }
        if let Some(body) = &self.body
            && body.form.is_some()
        {
            properties.insert("body".to_owned(), definitions.schema(&body.schema));
            if body.required {
                required.push("body");
            }
        }
        json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        })
    }

    /// Put the arguments into the request.
    fn fill(
        &self,
        mut arguments: Map<String, Value>,
        request: &mut PreparedRequest,
    ) -> Result<(), CallError> {
        let mut query = Vec::new();
        let mut cookies = Vec::new();
        let mut path_values = BTreeMap::new();
        for place in Place::ALL {
            let mut given = match arguments.remove(place.name()) {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(given)) => given,
                Some(_) => {
                    return Err(CallError::arguments(format!(
                        "`{}` must be an object",
                        place.name()
                    )));
                }
            };
            for parameter in self.parameters.iter().filter(|one| one.place == place) {
                let label = format!("{} parameter {:?}", place.name(), parameter.name);
                let value = given.remove(&parameter.name).filter(|one| !one.is_null());
                let Some(value) = value else {
                    if parameter.required {
                        return Err(CallError::arguments(format!("{label} is required")));
                    }
                    continue;
                };
                if parameter.unusual {
                    return Err(CallError::new(
                        "unsupported_parameter",
                        format!("{label} has a serialization that Nasca cannot write"),
                    ));
                }
                let values = texts(&value).ok_or_else(|| {
                    CallError::arguments(format!(
                        "{label} must be a string, a number, a boolean, or a list of them"
                    ))
                })?;
                match place {
                    Place::Path => {
                        path_values.insert(parameter.name.clone(), path_value(&label, &values)?);
                    }
                    Place::Query | Place::Cookie if parameter.explode => {
                        for value in values {
                            let pair = (parameter.name.clone(), value);
                            if place == Place::Query {
                                query.push(format!(
                                    "{}={}",
                                    encode_path_segment(&pair.0),
                                    encode_path_segment(&pair.1)
                                ));
                            } else {
                                cookies.push(pair);
                            }
                        }
                    }
                    Place::Query => {
                        let values: Vec<String> =
                            values.iter().map(|one| encode_path_segment(one)).collect();
                        query.push(format!(
                            "{}={}",
                            encode_path_segment(&parameter.name),
                            values.join(",")
                        ));
                    }
                    Place::Cookie => cookies.push((parameter.name.clone(), values.join(","))),
                    Place::Header => {
                        let value = values.join(",");
                        if !value.chars().all(|c| c == ' ' || c.is_ascii_graphic()) {
                            return Err(CallError::arguments(format!(
                                "{label} has a character that no header can have"
                            )));
                        }
                        request.headers.push((parameter.name.clone(), value));
                    }
                }
            }
            if let Some(name) = given.keys().next() {
                return Err(CallError::arguments(format!(
                    "the operation has no {} parameter {name:?}",
                    place.name()
                )));
            }
        }
        if !cookies.is_empty() {
            let legal = |text: &str| {
                text.chars()
                    .all(|c| c.is_ascii_graphic() && !matches!(c, ';' | ',' | '"' | '\\'))
            };
            if !cookies
                .iter()
                .all(|(name, value)| legal(name) && !name.contains('=') && legal(value))
            {
                return Err(CallError::arguments(
                    "a cookie has a character that no cookie can have",
                ));
            }
            let cookies: Vec<String> = cookies
                .into_iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            request
                .headers
                .push(("Cookie".to_owned(), cookies.join("; ")));
        }
        self.fill_body(arguments.remove("body"), request)?;
        if let Some(name) = arguments.keys().next() {
            return Err(CallError::arguments(format!("unknown argument {name:?}")));
        }
        let mut path = String::new();
        for piece in &self.path {
            match piece {
                Piece::Text(text) => path.push_str(text),
                Piece::Argument(name) => {
                    path.push_str(path_values.get(name).map_or("", String::as_str));
                }
            }
        }
        request.url.set_path(&path);
        if request.url.path() != path {
            return Err(CallError::new(
                "unsupported_path",
                "the path of the operation cannot be written as a URL",
            ));
        }
        if !query.is_empty() {
            request.url.set_query(Some(&query.join("&")));
        }
        Ok(())
    }

    fn fill_body(
        &self,
        given: Option<Value>,
        request: &mut PreparedRequest,
    ) -> Result<(), CallError> {
        let Some(body) = &self.body else {
            return match given {
                None | Some(Value::Null) => Ok(()),
                Some(_) => Err(CallError::arguments("the operation has no body")),
            };
        };
        let Some(given) = given.filter(|given| body.required || !given.is_null()) else {
            if body.required {
                return Err(CallError::arguments("`body` is required"));
            }
            return Ok(());
        };
        let bytes = match body.form {
            None => {
                return Err(CallError::new(
                    "unsupported_body",
                    format!("a body of type {} cannot be sent", body.media_type),
                ));
            }
            Some(BodyForm::Json) => given.to_string(),
            Some(BodyForm::Text) => match given {
                Value::String(text) => text,
                _ => return Err(CallError::arguments("`body` must be a string")),
            },
            Some(BodyForm::Form) => {
                let Value::Object(fields) = given else {
                    return Err(CallError::arguments("`body` must be an object"));
                };
                let mut pairs = Vec::new();
                for (name, value) in fields {
                    if value.is_null() {
                        continue;
                    }
                    let values = texts(&value).ok_or_else(|| {
                        CallError::arguments(format!(
                            "form field {name:?} must be a string, a number, a boolean, or a list of them"
                        ))
                    })?;
                    pairs.extend(values.iter().map(|value| {
                        format!(
                            "{}={}",
                            encode_path_segment(&name),
                            encode_path_segment(value)
                        )
                    }));
                }
                pairs.join("&")
            }
        };
        request
            .headers
            .push(("Content-Type".to_owned(), body.media_type.clone()));
        request.body = Some(bytes.into_bytes());
        Ok(())
    }

    fn authorize(
        &self,
        token: Option<&str>,
        request: &mut PreparedRequest,
    ) -> Result<(), CallError> {
        match (&self.credential, token) {
            (Credential::None, _) | (Credential::Headers { optional: true, .. }, None) => Ok(()),
            (Credential::Unsupported, _) => Err(CallError::new(
                "unsupported_credential",
                "the operation needs a kind of credential that Nasca cannot send",
            )),
            (Credential::Headers { .. }, None) => Err(CallError::new(
                "missing_credential",
                format!(
                    "the operation needs a credential; the person who starts the server gives it in {TOKEN_VARIABLE}"
                ),
            )),
            (Credential::Headers { headers, .. }, Some(token)) => {
                for (name, prefix) in headers {
                    request
                        .headers
                        .push((name.clone(), format!("{prefix}{token}")));
                }
                Ok(())
            }
        }
    }
}

/// A scalar as text, or a list of them.
fn texts(value: &Value) -> Option<Vec<String>> {
    let text = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    };
    match value {
        Value::Array(items) => items.iter().map(text).collect(),
        value => text(value).map(|text| vec![text]),
    }
}

/// One path segment. An empty segment, a dot segment and a slash would lead to
/// another path. Encoding a slash is not enough: many servers decode the path before
/// they look for the route, and some decode it twice.
fn path_value(label: &str, values: &[String]) -> Result<String, CallError> {
    let whole = values.concat();
    if whole.is_empty() || whole == "." || whole == ".." {
        return Err(CallError::arguments(format!(
            "{label} must not be empty, `.` or `..`"
        )));
    }
    let mut decoded = whole.into_bytes();
    let mut rounds = 0;
    loop {
        if decoded.iter().any(|byte| matches!(byte, b'/' | b'\\')) {
            return Err(CallError::arguments(format!(
                "{label} must not contain a slash or a backslash, also not encoded"
            )));
        }
        let next = percent_decoded(&decoded);
        if next == decoded {
            break;
        }
        // Nobody encodes a value this often, and each round reads all of it.
        rounds += 1;
        if rounds > 4 {
            return Err(CallError::arguments(format!(
                "{label} is percent-encoded too many times"
            )));
        }
        decoded = next;
    }
    if decoded == b"." || decoded == b".." {
        return Err(CallError::arguments(format!(
            "{label} must not be an encoded `.` or `..`"
        )));
    }
    let values: Vec<String> = values.iter().map(|one| encode_path_segment(one)).collect();
    Ok(values.join(","))
}

/// Decode `%XX` once. The result is shorter, or the same.
fn percent_decoded(text: &[u8]) -> Vec<u8> {
    let hex = |byte: Option<&u8>| byte.and_then(|byte| char::from(*byte).to_digit(16));
    let mut out = Vec::with_capacity(text.len());
    let mut index = 0;
    while let Some(&byte) = text.get(index) {
        let pair = (hex(text.get(index + 1)), hex(text.get(index + 2)));
        if let (b'%', (Some(high), Some(low))) = (byte, pair) {
            out.extend(u8::try_from(high * 16 + low));
            index += 3;
        } else {
            out.push(byte);
            index += 1;
        }
    }
    out
}

/// Split `/users/{id}` into text and arguments. A placeholder has the name of the
/// path parameter that it belongs to, also as `{id:[0-9]+}`, `{*id}` or `{id...}`.
fn split_path(path: &str, parameters: &[Parameter]) -> Vec<Piece> {
    let known = |name: &str| {
        parameters
            .iter()
            .any(|one| one.place == Place::Path && one.name == name)
    };
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut rest = path;
    while let Some(c) = rest.chars().next() {
        let end = (c == '{').then(|| closing_brace(rest)).flatten();
        if let Some(end) = end {
            let raw = &rest[1..end];
            let bare = raw.split(':').next().unwrap_or(raw);
            let bare = bare.trim_start_matches('*').trim_end_matches("...");
            let name = if !known(raw) && known(bare) {
                bare
            } else {
                raw
            };
            pieces.push(Piece::Text(std::mem::take(&mut text)));
            pieces.push(Piece::Argument(name.to_owned()));
            rest = &rest[end + 1..];
            continue;
        }
        if c.is_ascii_alphanumeric() || "/%-_.~!$&'()*+,;=:@".contains(c) {
            text.push(c);
        } else {
            for byte in c.to_string().bytes() {
                text.push_str(&format!("%{byte:02X}"));
            }
        }
        rest = &rest[c.len_utf8()..];
    }
    pieces.push(Piece::Text(text));
    pieces
}

/// The index of the brace that closes the one at the start.
fn closing_brace(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn read_body(contract: &Value, body: &Value) -> Option<RequestBody> {
    let body = resolve_local_ref(contract, body, 0);
    let content = body.get("content")?.as_object()?;
    let form = |media_type: &str| {
        let lower = media_type.to_ascii_lowercase();
        if is_json_type(media_type) {
            Some(BodyForm::Json)
        } else if lower == "application/x-www-form-urlencoded" {
            Some(BodyForm::Form)
        } else if lower.starts_with("text/") && !lower.contains('*') {
            Some(BodyForm::Text)
        } else {
            None
        }
    };
    let (media_type, media) = content
        .iter()
        .find(|(name, _)| is_json_type(name))
        .or_else(|| content.iter().find(|(name, _)| form(name).is_some()))
        .or_else(|| content.iter().next())?;
    Some(RequestBody {
        required: body.get("required").and_then(Value::as_bool) == Some(true),
        media_type: media_type.clone(),
        form: form(media_type),
        schema: media.get("schema").cloned().unwrap_or(Value::Bool(true)),
    })
}

/// The first alternative that the token can satisfy, as in a generated probe plan.
fn read_credential(contract: &Value, security: &Value) -> Credential {
    let Some(alternatives) = security.as_array().filter(|list| !list.is_empty()) else {
        return Credential::None;
    };
    let empty = |one: &Value| one.as_object().is_some_and(Map::is_empty);
    let optional = alternatives.iter().any(empty);
    let headers = alternatives
        .iter()
        .filter(|one| !empty(one))
        .find_map(|one| {
            let mut headers: Vec<(String, &'static str)> = Vec::new();
            for name in one.as_object()?.keys() {
                let scheme = contract
                    .get("components")?
                    .get("securitySchemes")?
                    .get(name)?;
                let header = scheme_header(resolve_local_ref(contract, scheme, 0))?;
                if headers
                    .iter()
                    .any(|(known, _)| known.eq_ignore_ascii_case(&header.0))
                {
                    return None;
                }
                headers.push(header);
            }
            Some(headers)
        });
    match headers {
        Some(headers) => Credential::Headers { headers, optional },
        None if optional => Credential::None,
        None => Credential::Unsupported,
    }
}

/// Place and name of every API key of the contract, also of those that the operation
/// does not ask for: an agent must not act under a credential of its own.
fn api_keys(contract: &Value) -> BTreeSet<(String, String)> {
    let schemes = contract.pointer("/components/securitySchemes");
    schemes
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(_, scheme)| {
            let scheme = resolve_local_ref(contract, scheme, 0);
            let text = |key: &str| scheme.get(key).and_then(Value::as_str);
            (text("type") == Some("apiKey"))
                .then(|| Some((text("in")?.to_owned(), plain_name(text("name")?))))?
        })
        .collect()
}

/// Whether some value of the schema is a scalar, or with `lists` a list of scalars.
/// Nasca writes nothing else into a URL or a header.
fn is_writable(contract: &Value, schema: &Value, lists: bool, depth: usize) -> bool {
    // A schema that refers to itself this often is no scalar.
    if depth > 16 {
        return false;
    }
    let schema = resolve_local_ref(contract, schema, 0);
    let writable = |schema: &Value| is_writable(contract, schema, lists, depth + 1);
    let part = |key: &str| schema.get(key).and_then(Value::as_array);
    let by_type = |name: &str| match name {
        "string" | "number" | "integer" | "boolean" => true,
        "array" => {
            lists
                && schema
                    .get("items")
                    .is_none_or(|items| is_writable(contract, items, false, depth + 1))
        }
        _ => false,
    };
    let own = match schema.get("type") {
        Some(Value::String(name)) => by_type(name),
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).any(by_type),
        _ => schema.get("properties").is_none(),
    };
    own && part("allOf").is_none_or(|all| all.iter().all(writable))
        && ["anyOf", "oneOf"]
            .into_iter()
            .filter_map(part)
            .all(|any| any.iter().any(writable))
}

/// Whether a pattern is one that JSON Schema can have. Clients compile it as ECMA-262
/// with the `u` flag, and one that does not compile can cost them the whole tool list.
/// Python and Go have groups, flags and escapes that ECMA-262 lacks.
fn is_portable_pattern(pattern: &str) -> bool {
    let mut rest = pattern.chars();
    while let Some(c) = rest.next() {
        if c == '\\'
            && !rest.next().is_some_and(|c| {
                c.is_ascii_digit() || r"^$\.*+?()[]{}|/-dDwWsSbBfnrtvcxupPk".contains(c)
            })
        {
            return false;
        }
    }
    let groups_are_known = pattern.split("(?").skip(1).all(|group| {
        [":", "=", "!", "<"]
            .iter()
            .any(|kind| group.starts_with(kind))
    });
    groups_are_known && is_plausible_regex(pattern)
}

fn scheme_header(scheme: &Value) -> Option<(String, &'static str)> {
    let text = |key: &str| scheme.get(key).and_then(Value::as_str);
    let authorization = |prefix| Some(("Authorization".to_owned(), prefix));
    match text("type")? {
        "oauth2" | "openIdConnect" => authorization("Bearer "),
        "http" => match text("scheme")?.to_ascii_lowercase().as_str() {
            "bearer" => authorization("Bearer "),
            "basic" => authorization("Basic "),
            "digest" => authorization("Digest "),
            _ => None,
        },
        "apiKey" if text("in") == Some("header") => {
            let name = text("name")?;
            let framing = is_transport_header(name) && plain_name(name) != "authorization";
            (!framing).then(|| (name.to_owned(), ""))
        }
        _ => None,
    }
}

/// Schemas without prose, with the component schemas they need as `$defs`.
struct Definitions<'a> {
    contract: &'a Value,
    pending: Vec<String>,
    seen: BTreeSet<String>,
    /// Whether something that restricts values was left out.
    lost: bool,
}

impl<'a> Definitions<'a> {
    const fn new(contract: &'a Value) -> Self {
        Self {
            contract,
            pending: Vec::new(),
            seen: BTreeSet::new(),
            lost: false,
        }
    }

    /// The component schema that a reference names.
    fn component(&self, name: &str) -> Option<&'a Value> {
        self.contract.get("components")?.get("schemas")?.get(name)
    }

    fn schema(&mut self, schema: &Value) -> Value {
        let Value::Object(members) = schema else {
            self.lost |= !schema.is_boolean();
            return Value::Bool(schema.as_bool().unwrap_or(true));
        };
        // Without its patterns, a schema would refuse the names that they allow.
        let patterns = members.get("patternProperties").and_then(Value::as_object);
        let open = patterns.is_some_and(|map| !map.keys().all(|key| is_portable_pattern(key)));
        let mut out = Map::new();
        for (key, value) in members {
            let by_name = matches!(
                key.as_str(),
                "patternProperties" | "additionalProperties" | "unevaluatedProperties"
            );
            let kept = if open && by_name {
                None
            } else {
                self.keyword(key, value)
            };
            match kept {
                Some(value) => {
                    out.insert(key.clone(), value);
                }
                None => {
                    self.lost |= !matches!(
                        key.as_str(),
                        "title" | "description" | "$comment" | "example" | "examples"
                    ) && !key.starts_with("x-");
                }
            }
        }
        Value::Object(out)
    }

    /// Like [`Self::schema`], but `None` when something was lost. In places where
    /// matching more values allows fewer, a schema must be exact.
    fn exact(&mut self, schema: &Value) -> Option<Value> {
        let before = std::mem::take(&mut self.lost);
        let out = self.schema(schema);
        let lost = std::mem::replace(&mut self.lost, before);
        (!lost).then_some(out)
    }

    /// The value of a keyword, or `None` to leave it out. Only keywords of JSON Schema
    /// that say what is allowed stay, and only with a value that they can have: a
    /// client may refuse the whole tool list for one schema that is not valid, and
    /// anything else may be prose.
    fn keyword(&mut self, key: &str, value: &Value) -> Option<Value> {
        let is_schema = |value: &Value| value.is_object() || value.is_boolean();
        let names = |value: &Value| {
            value.as_array().is_some_and(|names| {
                let unique: BTreeSet<Option<&str>> = names.iter().map(Value::as_str).collect();
                unique.len() == names.len() && !unique.contains(&None)
            })
        };
        let valid = match key {
            "$ref" => {
                let token = value.as_str()?.strip_prefix(SCHEMA_PREFIX)?;
                let name = unescape_token(token).ok()?;
                self.component(&name)?;
                if self.seen.insert(name.clone()) {
                    self.pending.push(name);
                }
                return Some(json!(format!("#/$defs/{token}")));
            }
            "properties" | "patternProperties" | "dependentSchemas" => {
                let map = value.as_object()?.iter();
                return Some(Value::Object(
                    map.map(|(name, one)| (name.clone(), self.schema(one)))
                        .collect(),
                ));
            }
            "oneOf" => {
                let list = value.as_array().filter(|list| !list.is_empty())?;
                let list: Option<Vec<Value>> = list.iter().map(|one| self.exact(one)).collect();
                return list.map(Value::Array);
            }
            "not" | "if" | "contains" => return self.exact(value),
            "allOf" | "anyOf" | "prefixItems" => {
                let list = value.as_array().filter(|list| !list.is_empty())?;
                return Some(Value::Array(
                    list.iter().map(|one| self.schema(one)).collect(),
                ));
            }
            "items"
            | "additionalProperties"
            | "then"
            | "else"
            | "propertyNames"
            | "unevaluatedItems"
            | "unevaluatedProperties" => {
                return is_schema(value).then(|| self.schema(value));
            }
            "type" => {
                let known = |value: &Value| {
                    value.as_str().is_some_and(|name| {
                        [
                            "array", "boolean", "integer", "null", "number", "object", "string",
                        ]
                        .contains(&name)
                    })
                };
                known(value)
                    || (names(value)
                        && value
                            .as_array()
                            .is_some_and(|list| !list.is_empty() && list.iter().all(known)))
            }
            "format" => value
                .as_str()
                .is_some_and(|name| !name.contains(char::is_whitespace)),
            "pattern" => value.as_str().is_some_and(is_portable_pattern),
            "enum" => value.as_array().is_some_and(|values| !values.is_empty()),
            "const" | "default" => true,
            "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => value.is_number(),
            "multipleOf" => value.as_f64().is_some_and(|number| number > 0.0),
            "minLength" | "maxLength" | "minItems" | "maxItems" | "minProperties"
            | "maxProperties" | "minContains" | "maxContains" => value.is_u64(),
            "uniqueItems" | "deprecated" | "readOnly" | "writeOnly" => value.is_boolean(),
            "required" => names(value),
            "dependentRequired" => value.as_object().is_some_and(|map| map.values().all(names)),
            _ => false,
        };
        valid.then(|| value.clone())
    }

    /// The responses: schemas, headers, and the examples of the contract.
    fn responses(&mut self, responses: &Value) -> Value {
        let mut out = Map::new();
        for (status, response) in responses.as_object().into_iter().flatten() {
            let response = resolve_local_ref(self.contract, response, 0);
            let mut content = Map::new();
            for (media_type, media) in members(response, "content") {
                let mut entry = Map::new();
                if let Some(schema) = media.get("schema") {
                    entry.insert("schema".to_owned(), self.schema(schema));
                }
                let examples: Vec<Value> = media
                    .get("example")
                    .into_iter()
                    .chain(members(media, "examples").filter_map(|(_, one)| {
                        resolve_local_ref(self.contract, one, 0).get("value")
                    }))
                    .cloned()
                    .collect();
                if !examples.is_empty() {
                    entry.insert("examples".to_owned(), Value::Array(examples));
                }
                content.insert(media_type.clone(), Value::Object(entry));
            }
            let headers: Vec<&String> =
                members(response, "headers").map(|(name, _)| name).collect();
            out.insert(
                status.clone(),
                json!({"content": content, "headers": headers}),
            );
        }
        Value::Object(out)
    }

    /// The component schemas that were needed, and those that they need.
    fn finish(mut self) -> Map<String, Value> {
        let mut out = Map::new();
        while let Some(name) = self.pending.pop() {
            if let Some(schema) = self.component(&name) {
                let schema = self.schema(schema);
                out.insert(name, schema);
            }
        }
        out
    }
}

fn members<'v>(value: &'v Value, key: &str) -> impl Iterator<Item = (&'v String, &'v Value)> {
    value
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
}
