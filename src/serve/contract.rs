use super::types::{BodyForm, Credential, RequestBody, SCHEMA_PREFIX, is_json_type};
use crate::core::fingerprint::resolve_local_ref;
use crate::core::portable_regex::is_portable_pattern;
use crate::io::pointer::unescape_token;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

pub(super) fn read_body(contract: &Value, body: &Value) -> Option<RequestBody> {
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
pub(super) fn read_credential(contract: &Value, security: &Value) -> Credential {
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
pub(super) fn api_keys(contract: &Value) -> BTreeSet<(String, String)> {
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
/// Nasca writes nothing else into a URL or a header. `budget` is how many schemas may
/// still be looked at: one that refers to itself could take forever.
pub(super) fn is_writable(
    contract: &Value,
    schema: &Value,
    lists: bool,
    budget: &mut usize,
) -> bool {
    let Some(left) = budget.checked_sub(1) else {
        return false;
    };
    *budget = left;
    let schema = resolve_local_ref(contract, schema, 0);
    let mut by_type = |name: &str| match name {
        "string" | "number" | "integer" | "boolean" => true,
        "array" => {
            lists
                && schema
                    .get("items")
                    .is_none_or(|items| is_writable(contract, items, false, budget))
        }
        _ => false,
    };
    let own = match schema.get("type") {
        Some(Value::String(name)) => by_type(name),
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).any(by_type),
        _ => schema.get("properties").is_none(),
    };
    let part = |key: &str| schema.get(key).and_then(Value::as_array);
    own && part("allOf").is_none_or(|all| {
        all.iter()
            .all(|one| is_writable(contract, one, lists, budget))
    }) && ["anyOf", "oneOf"].into_iter().filter_map(part).all(|any| {
        any.iter()
            .any(|one| is_writable(contract, one, lists, budget))
    })
}

pub(super) fn scheme_header(scheme: &Value) -> Option<(String, &'static str)> {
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

/// Headers that belong to HTTP or to the credential, not to the agent.
pub(super) const TRANSPORT_HEADERS: [&str; 15] = [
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

/// Headers that a proxy sets, and that servers believe about the path, the host, the
/// client or the user.
pub(super) const PROXY_HEADERS: [&str; 13] = [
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
pub(super) const METHOD_OVERRIDES: [&str; 6] = [
    "-method",
    "x-http-method",
    "x-http-method-override",
    "x-method",
    "x-method-override",
    "x-original-method",
];

/// A parameter name as servers compare it: some do not tell `_` from `-`, and some
/// read `name[]` as `name`.
pub(super) fn plain_name(name: &str) -> String {
    let name = name.split('[').next().unwrap_or(name).trim();
    name.to_ascii_lowercase().replace('_', "-")
}

/// Whether a header belongs to HTTP or to a proxy.
pub(super) fn is_transport_header(name: &str) -> bool {
    let name = plain_name(name);
    TRANSPORT_HEADERS.contains(&name.as_str())
        || PROXY_HEADERS.contains(&name.as_str())
        || [
            "x-forwarded",
            "x-envoy-",
            "proxy-",
            "remote-",
            "x-remote-",
            "x-auth-request-",
            "x-webauth-",
            "x-goog-authenticated-user-",
            "x-goog-iap-",
            "x-amzn-oidc-",
            "x-ms-client-principal",
            "x-ssl-",
            "tailscale-user-",
        ]
        .iter()
        .any(|start| name.starts_with(start))
}

/// Schemas without prose, with the component schemas they need as `$defs`.
///
/// They allow every value that the contract allows, and perhaps more: a client that
/// checks arguments must not refuse a call that the API takes. So only keywords stay for
/// which leaving something out below them, however deep, cannot make a schema stricter.
/// `not`, `if`, `contains` and `unevaluatedProperties` are not among them, and `oneOf`
/// becomes `anyOf`.
pub(super) struct Definitions<'a> {
    contract: &'a Value,
    pending: Vec<String>,
    seen: BTreeSet<String>,
}

impl<'a> Definitions<'a> {
    pub(super) const fn new(contract: &'a Value) -> Self {
        Self {
            contract,
            pending: Vec::new(),
            seen: BTreeSet::new(),
        }
    }

    /// The component schema that a reference names.
    fn component(&self, name: &str) -> Option<&'a Value> {
        self.contract.get("components")?.get("schemas")?.get(name)
    }

    pub(super) fn schema(&mut self, schema: &Value) -> Value {
        let Value::Object(members) = schema else {
            return Value::Bool(schema.as_bool().unwrap_or(true));
        };
        let mut out = Map::new();
        for (key, value) in members {
            if let Some(value) = self.keyword(key, value) {
                out.insert(key.clone(), value);
            }
        }
        // How OpenAPI 3.0 says that a value may be null.
        if members.get("nullable") == Some(&Value::Bool(true))
            && let Some(kind) = out.get_mut("type")
        {
            let mut kinds = match kind.take() {
                Value::Array(kinds) => kinds,
                one => vec![one],
            };
            if !kinds.iter().any(|one| one == "null") {
                kinds.push(json!("null"));
            }
            *kind = Value::Array(kinds);
        }
        // These are about what the others leave over, so they go when one of them went.
        for (rest, others) in [
            (
                "additionalProperties",
                &["properties", "patternProperties"][..],
            ),
            ("items", &["prefixItems"][..]),
        ] {
            if others
                .iter()
                .any(|key| members.contains_key(*key) && !out.contains_key(*key))
            {
                out.remove(rest);
            }
        }
        if let Some(one_of) = members.get("oneOf")
            && !out.contains_key("anyOf")
            && let Some(any_of) = self.keyword("anyOf", one_of)
        {
            out.insert("anyOf".to_owned(), any_of);
        }
        Value::Object(out)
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
                // A reference is a URL, so this would name another definition.
                if name.contains('%') {
                    return None;
                }
                if self.seen.insert(name.clone()) {
                    self.pending.push(name);
                }
                return Some(json!(format!("#/$defs/{token}")));
            }
            "properties" | "patternProperties" | "dependentSchemas" => {
                let map = value.as_object()?;
                if key == "patternProperties" && !map.keys().all(|key| is_portable_pattern(key)) {
                    return None;
                }
                return Some(Value::Object(
                    map.iter()
                        .map(|(name, one)| (name.clone(), self.schema(one)))
                        .collect(),
                ));
            }
            "allOf" | "anyOf" | "prefixItems" => {
                let list = value.as_array().filter(|list| !list.is_empty())?;
                return Some(Value::Array(
                    list.iter().map(|one| self.schema(one)).collect(),
                ));
            }
            "items" | "additionalProperties" | "propertyNames" => {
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
            | "maxProperties" => value.is_u64(),
            "uniqueItems" | "deprecated" | "readOnly" | "writeOnly" => value.is_boolean(),
            "required" => names(value),
            "dependentRequired" => value.as_object().is_some_and(|map| map.values().all(names)),
            _ => false,
        };
        valid.then(|| value.clone())
    }

    /// The responses: schemas, headers, and the examples of the contract.
    pub(super) fn responses(&mut self, responses: &Value) -> Value {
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
    pub(super) fn finish(mut self) -> Map<String, Value> {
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

pub(super) fn members<'v>(
    value: &'v Value,
    key: &str,
) -> impl Iterator<Item = (&'v String, &'v Value)> {
    value
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
}
