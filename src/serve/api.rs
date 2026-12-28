use super::contract::Definitions;
use super::types::{
    Answer, CallError, DEFAULT_PAGE, Endpoint, MAX_PAGE, ServeError, ServeOptions, ServeSource,
    ToolText, is_json_type, object, refused,
};
use crate::app::{EVIDENCE_FILENAME, OPENAPI_FILENAME};
use crate::core::fence::Grant;
use crate::core::serve::{
    GENERIC_TOOL, Operation, Outcome, Surface, call, split, surface as make_surface,
};
use crate::export::{
    BUNDLE_FORMAT_VERSION, Bundle, BundleManifest, ExportError, ExportSource, all_operations,
    from_documents,
};
use crate::io::pointer::STATIC_FALLBACK_POINTER;
use crate::io::probe_runner::{
    BaseUrlPolicy, DEFAULT_MAX_RESPONSE_SIZE, Method, PreparedRequest, fence_host, http_agent,
    send_request, validate_base_url,
};
use crate::io::sha256::sha256_hex;
use crate::signing::{SigningError, printable, read_directory, verify_bundle};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::{fmt, fs};
use url::Url;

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
pub(super) struct AboutArgs {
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

/// Read a bundle, and check it before anything in it is used.
pub(super) fn read_bundle(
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
