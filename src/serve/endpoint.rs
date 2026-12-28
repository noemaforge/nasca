use super::contract::{
    Definitions, METHOD_OVERRIDES, api_keys, is_transport_header, is_writable, plain_name,
    read_body, read_credential,
};
use super::types::{
    BodyForm, CallError, Credential, Endpoint, Parameter, Piece, Place, TOKEN_VARIABLE,
};
use crate::core::fingerprint::resolve_local_ref;
use crate::export::{Bundle, BundleOperation};
use crate::io::pointer::route_pointer;
use crate::io::probe_runner::{PreparedRequest, encode_path_segment};
use crate::signing::printable;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

impl Endpoint {
    pub(super) fn read(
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
            // One that is listed twice is still one.
            if parameters
                .iter()
                .any(|one| one.place == place && one.name == name)
            {
                continue;
            }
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
                        .is_some_and(|schema| !is_writable(contract, schema, true, &mut 200)),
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
    pub(super) fn problems(&self) -> Vec<String> {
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

    pub(super) fn credential_text(&self) -> String {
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
    pub(super) fn arguments(&self, definitions: &mut Definitions<'_>) -> Value {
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
    pub(super) fn fill(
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
        // The whole segment counts: `{a}{b}` can put `%2` and `F` together.
        if !path_values.is_empty() && path.split('/').any(leads_elsewhere) {
            return Err(CallError::arguments(
                "a path parameter must not be `.` or `..`, or have a slash or a backslash, \
                 also not encoded",
            ));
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

    pub(super) fn authorize(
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
pub(super) fn texts(value: &Value) -> Option<Vec<String>> {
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

/// The encoded value of a path argument, which must not be empty.
pub(super) fn path_value(label: &str, values: &[String]) -> Result<String, CallError> {
    if values.iter().all(String::is_empty) {
        return Err(CallError::arguments(format!("{label} must not be empty")));
    }
    let values: Vec<String> = values.iter().map(|one| encode_path_segment(one)).collect();
    Ok(values.join(","))
}

/// Whether a path segment is a dot segment or has a slash once it is decoded. Encoding
/// a slash is not enough: many servers decode the path before they look for the route,
/// and some decode it twice.
pub(super) fn leads_elsewhere(segment: &str) -> bool {
    let mut text = segment.as_bytes().to_vec();
    // Nobody encodes a value more often, and each round reads all of it.
    for _ in 0..6 {
        // Some servers cut off what follows a semicolon.
        let name = text.split(|byte| *byte == b';').next().unwrap_or_default();
        if name == b"." || name == b".." || text.iter().any(|byte| matches!(byte, b'/' | b'\\')) {
            return true;
        }
        let next = percent_decoded(&text);
        if next == text {
            return false;
        }
        text = next;
    }
    true
}

/// Decode `%XX` once. The result is shorter, or the same.
pub(super) fn percent_decoded(text: &[u8]) -> Vec<u8> {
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
pub(super) fn split_path(path: &str, parameters: &[Parameter]) -> Vec<Piece> {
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
pub(super) fn closing_brace(text: &str) -> Option<usize> {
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
