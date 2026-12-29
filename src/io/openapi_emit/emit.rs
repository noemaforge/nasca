//! Public `emit` entry point, validation, status phrases, and evidence merging.

use super::*;

/// Validate one OpenAPI `servers[].url` entry: it must be an absolute
/// HTTP or HTTPS URL with a host, with no whitespace or control characters.
///
/// The raw string is checked before parsing because WHATWG URL parsing strips
/// leading/trailing ASCII whitespace, removes tabs/newlines, and treats
/// extra slashes after `http:` as authority slashes (`http:///host`).
pub fn validate_server_url(url: &str) -> Result<(), String> {
    if let Some(ch) = url.chars().find(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err(format!(
            "server URL must not contain whitespace or control characters (found {ch:?})"
        ));
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err("server URL must be an absolute http or https URL".to_owned());
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(format!(
            "unsupported scheme {scheme:?}: expected an absolute http or https URL"
        ));
    }
    if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
        return Err("server URL must include a host".to_owned());
    }
    let parsed = url::Url::parse(url).map_err(|err| err.to_string())?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "unsupported scheme {other:?}: expected an absolute http or https URL"
            ));
        }
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("server URL must include a host".to_owned());
    }
    Ok(())
}

/// JSON Schema 2020-12 `type` list for a schema type: appends `"null"` when
/// `nullable` (never emitting the OpenAPI 3.0 `nullable: true` keyword).
#[must_use]
pub fn json_schema_type_array(schema_type: SchemaType, nullable: bool) -> Vec<&'static str> {
    let mut types = vec![schema_type.as_str()];
    if nullable && schema_type != SchemaType::Null {
        types.push("null");
    }
    types
}

/// Emit OpenAPI 3.1.0 YAML and the `evidence.json` sidecar from verified
/// fragments, verified pointer evidence, and security schemes.
///
/// # Errors
///
/// Returns [`EmitError`] when a fragment is invalid, a `$ref` target is
/// missing, a duplicate schema/operation/pointer is declared, supplied
/// evidence is inadmissible, or security schemes conflict or use an unknown
/// spelling.
pub fn emit(input: &EmitInput<'_>) -> Result<EmitOutput, EmitError> {
    for schema in input.schemas {
        schema.validate()?;
    }
    for route in input.routes {
        route.validate()?;
    }
    for url in &input.servers {
        validate_server_url(url).map_err(|reason| EmitError::InvalidServerUrl {
            url: url.clone(),
            reason,
        })?;
    }

    let mut schema_names = BTreeSet::new();
    for schema in input.schemas {
        if !schema_names.insert(schema.name.clone()) {
            return Err(EmitError::DuplicateSchema {
                name: schema.name.clone(),
            });
        }
    }

    let schemes = collect_security_schemes(input.routes, input.security_schemes)?;
    let verified = merge_pointer_evidence(input.evidence);

    let mut emitter = Emitter {
        schema_names,
        verified,
        nullable: &input.nullable_pointers,
        inline_evidence: input.inline_evidence,
        entries: BTreeMap::new(),
        examples: input.examples,
        shown: Vec::new(),
    };

    let (paths, static_fallback) = emitter.build_paths(input.routes)?;

    let mut sorted_schemas: Vec<&SchemaFragment> = input.schemas.iter().collect();
    sorted_schemas.sort_by(|a, b| a.name.cmp(&b.name));
    let components = emitter.build_components(&sorted_schemas, &schemes)?;

    let title = input
        .title
        .clone()
        .unwrap_or_else(|| "Nasca API".to_owned());
    let version = input.version.clone().unwrap_or_else(|| "0.1.0".to_owned());
    let mut root = vec![
        ("openapi".to_owned(), Yaml::Str("3.1.0".to_owned())),
        (
            "info".to_owned(),
            Yaml::Map(vec![
                ("title".to_owned(), Yaml::Str(title)),
                ("version".to_owned(), Yaml::Str(version)),
            ]),
        ),
    ];
    if !input.servers.is_empty() {
        let servers = input
            .servers
            .iter()
            .map(|url| Yaml::Map(vec![("url".to_owned(), Yaml::Str(url.clone()))]))
            .collect();
        root.push(("servers".to_owned(), Yaml::Seq(servers)));
    }
    root.push(("paths".to_owned(), paths));
    if let Some(static_fallback) = static_fallback {
        root.push(("x-static-fallback".to_owned(), static_fallback));
    }
    if let Some(components) = components {
        root.push(("components".to_owned(), components));
    }

    let yaml = render_yaml(&Yaml::Map(root));
    let evidence_json =
        render_evidence_json(&emitter.entries, &emitter.shown, input.provenance.as_ref())?;
    Ok(EmitOutput {
        yaml,
        evidence_json,
    })
}

/// Deterministic HTTP reason phrase for a response status key, used as the
/// default `description` when a draft carries none. Exact codes use their
/// registered phrase; status range keys (`2XX`) and any other three-character
/// code fall back to the phrase for their class.
#[must_use]
pub fn status_reason_phrase(status: &str) -> &'static str {
    match status {
        "200" => "OK",
        "201" => "Created",
        "202" => "Accepted",
        "204" => "No Content",
        "301" => "Moved Permanently",
        "302" => "Found",
        "304" => "Not Modified",
        "400" => "Bad Request",
        "401" => "Unauthorized",
        "403" => "Forbidden",
        "404" => "Not Found",
        "405" => "Method Not Allowed",
        "409" => "Conflict",
        "410" => "Gone",
        "412" => "Precondition Failed",
        "413" => "Content Too Large",
        "415" => "Unsupported Media Type",
        "418" => "I'm a teapot",
        "422" => "Unprocessable Content",
        "429" => "Too Many Requests",
        "500" => "Internal Server Error",
        "501" => "Not Implemented",
        "502" => "Bad Gateway",
        "503" => "Service Unavailable",
        "504" => "Gateway Timeout",
        "default" => "Default response",
        other => status_class_phrase(other).unwrap_or("Response"),
    }
}

/// Class phrase for a three-character status key whose first byte selects the
/// class: a numeric code (`599`, `100`) or a range (`2XX`). Anything else is
/// `None` and callers fall back to the generic `Response` phrase.
pub(super) fn status_class_phrase(status: &str) -> Option<&'static str> {
    let bytes = status.as_bytes();
    if bytes.len() != 3
        || !bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || *byte == b'X')
    {
        return None;
    }
    match bytes[0] {
        b'1' => Some("Informational"),
        b'2' => Some("Successful"),
        b'3' => Some("Redirection"),
        b'4' => Some("Client Error"),
        b'5' => Some("Server Error"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub(super) struct VerifiedAggregate {
    /// Every supplied evidence grade for this pointer, kept individually so
    /// each can be checked for admissibility before merging (filter-first,
    /// mirroring [`crate::core::merge::assemble_spec`]): an inadmissible
    /// entry is never absorbed by an admissible duplicate for the same
    /// pointer.
    pub(super) grades: Vec<Evidence>,
    /// Minimum supplied citation across the entries.
    pub(super) citation: Option<Citation>,
    /// Union of supplied dependencies across the entries.
    pub(super) dependencies: BTreeSet<Dependency>,
}

#[derive(Debug, Clone)]
pub(super) struct RecordedEntry {
    pub(super) evidence: Evidence,
    pub(super) citation: Option<Citation>,
    pub(super) depends_on: Vec<Dependency>,
}

pub(super) fn citation_key(citation: &Citation) -> (&str, u32, u32) {
    (&citation.file, citation.start_line, citation.end_line)
}

pub(super) fn min_citation(a: Option<Citation>, b: Option<Citation>) -> Option<Citation> {
    match (a, b) {
        (None, other) | (other, None) => other,
        (Some(a), Some(b)) => {
            if citation_key(&a) <= citation_key(&b) {
                Some(a)
            } else {
                Some(b)
            }
        }
    }
}

pub(super) fn merge_pointer_evidence(
    evidence: &[PointerEvidence],
) -> BTreeMap<String, VerifiedAggregate> {
    let mut merged: BTreeMap<String, VerifiedAggregate> = BTreeMap::new();
    for entry in evidence {
        let aggregate = merged
            .entry(entry.pointer.clone())
            .or_insert_with(|| VerifiedAggregate {
                grades: Vec::new(),
                citation: None,
                dependencies: BTreeSet::new(),
            });
        aggregate.grades.push(entry.evidence);
        aggregate.citation = min_citation(aggregate.citation.take(), entry.citation.clone());
        aggregate
            .dependencies
            .extend(entry.depends_on.iter().cloned());
    }
    merged
}

pub(super) fn collect_security_schemes(
    routes: &[RouteFragment],
    extra: &[SecurityScheme],
) -> Result<BTreeMap<String, SecurityScheme>, EmitError> {
    let mut schemes: BTreeMap<String, SecurityScheme> = BTreeMap::new();
    let from_routes = routes
        .iter()
        .flat_map(|route| route.all_security())
        .map(SecurityScheme::from_draft);
    for scheme in from_routes.chain(extra.iter().cloned()) {
        if let Some(header_name) = scheme.header_name.as_ref()
            && header_name.trim().is_empty()
        {
            return Err(EmitError::InvalidHeaderName {
                name: scheme.name.clone(),
            });
        }
        if let Some(cookie_name) = scheme.cookie_name.as_ref()
            && cookie_name.trim().is_empty()
        {
            return Err(EmitError::InvalidCookieName {
                name: scheme.name.clone(),
            });
        }
        match schemes.get(&scheme.name) {
            Some(existing) => {
                let conflict = existing.scheme != scheme.scheme
                    || existing.effective_location() != scheme.effective_location()
                    || existing.header_name != scheme.header_name
                    || existing.cookie_name != scheme.cookie_name;
                if conflict {
                    return Err(EmitError::ConflictingSecurityScheme {
                        name: scheme.name.clone(),
                    });
                }
                if citation_key(&scheme.citation) < citation_key(&existing.citation) {
                    schemes.insert(scheme.name.clone(), scheme);
                }
            }
            None => {
                schemes.insert(scheme.name.clone(), scheme);
            }
        }
    }
    for scheme in schemes.values() {
        if !SecurityDraft::SCHEMES.contains(&scheme.scheme.as_str()) {
            return Err(EmitError::InvalidSecurityScheme {
                name: scheme.name.clone(),
                scheme: scheme.scheme.clone(),
            });
        }
    }
    Ok(schemes)
}
