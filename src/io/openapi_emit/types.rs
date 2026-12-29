//! Emitter input/output types and error taxonomy.

use super::*;

/// One verified evidence entry keyed by its canonical JSON Pointer.
///
/// Callers supply entries from the citation gate (or probe upgrades) and the
/// emitter joins them with the fragment-derived evidence. Entries for pointers
/// that are not emitted are ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerEvidence {
    /// Canonical RFC 6901 pointer spelling (see [`crate::io::pointer`]).
    pub pointer: String,
    /// Verified evidence grade at this pointer.
    pub evidence: Evidence,
    /// Verified citation provenance, when the element carries one.
    pub citation: Option<Citation>,
    /// Source dependencies beyond the citation that the claim relies on
    /// (issue #103), sorted and deduplicated.
    pub depends_on: Vec<Dependency>,
}

impl PointerEvidence {
    /// Construct a pointer evidence entry without citation provenance.
    #[must_use]
    pub fn new(pointer: impl Into<String>, evidence: Evidence) -> Self {
        Self {
            pointer: pointer.into(),
            evidence,
            citation: None,
            depends_on: Vec::new(),
        }
    }

    /// Attach verified citation provenance.
    #[must_use]
    pub fn with_citation(mut self, citation: Citation) -> Self {
        self.citation = Some(citation);
        self
    }

    /// Attach the element's declared dependency set.
    #[must_use]
    pub fn with_dependencies(mut self, depends_on: impl IntoIterator<Item = Dependency>) -> Self {
        self.depends_on = depends_on.into_iter().collect();
        self.depends_on.sort();
        self.depends_on.dedup();
        self
    }
}

impl From<&VerifiedElement> for PointerEvidence {
    fn from(element: &VerifiedElement) -> Self {
        Self {
            pointer: element.pointer.clone(),
            evidence: element.evidence,
            citation: element.citation.clone(),
            depends_on: Vec::new(),
        }
    }
}

/// A verified security scheme lifted into `components.securitySchemes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityScheme {
    /// Component key (`components.securitySchemes.<name>`).
    pub name: String,
    /// Contract spelling: `bearer`, `api_key`, `basic`, `digest`, `oauth2`,
    /// or `openIdConnect`.
    pub scheme: String,
    /// Optional `api_key` credential location (`in` in OpenAPI: `header`,
    /// `cookie`, or `query`). Defaults to `header` (or `cookie` when
    /// `cookie_name` is set and `location` is omitted).
    pub location: Option<ApiKeyLocation>,
    /// Optional `apiKey` header name override. When absent, `api_key` schemes
    /// in headers emit [`Self::name`] as the OpenAPI `name` (header name).
    pub header_name: Option<String>,
    /// Optional `apiKey` cookie name override. When absent, `api_key` schemes
    /// in cookies emit [`Self::name`] as the OpenAPI `name` (cookie name).
    pub cookie_name: Option<String>,
    /// Verified auth guard/middleware citation.
    pub citation: Citation,
}

impl SecurityScheme {
    /// Construct a security scheme from its component name, contract spelling,
    /// and citation (no location/header/cookie override).
    #[must_use]
    pub fn new(name: impl Into<String>, scheme: impl Into<String>, citation: Citation) -> Self {
        Self {
            name: name.into(),
            scheme: scheme.into(),
            location: None,
            header_name: None,
            cookie_name: None,
            citation,
        }
    }

    /// Set the `api_key` location (`in`).
    #[must_use]
    pub const fn with_location(mut self, location: ApiKeyLocation) -> Self {
        self.location = Some(location);
        self
    }

    /// Override the `apiKey` header name emitted for this scheme.
    #[must_use]
    pub fn with_header_name(mut self, header_name: impl Into<String>) -> Self {
        self.header_name = Some(header_name.into());
        self
    }

    /// Override the `apiKey` cookie name emitted for this scheme.
    #[must_use]
    pub fn with_cookie_name(mut self, cookie_name: impl Into<String>) -> Self {
        self.cookie_name = Some(cookie_name.into());
        self
    }

    /// Effective `api_key` location (`in`).
    #[must_use]
    pub const fn effective_location(&self) -> ApiKeyLocation {
        match self.location {
            Some(location) => location,
            None if self.cookie_name.is_some() => ApiKeyLocation::Cookie,
            None => ApiKeyLocation::Header,
        }
    }

    /// Lift a verified route [`SecurityDraft`].
    #[must_use]
    pub fn from_draft(draft: &SecurityDraft) -> Self {
        Self {
            name: draft.name.clone(),
            scheme: draft.scheme.clone(),
            location: draft.location,
            header_name: draft.header_name.clone(),
            cookie_name: draft.cookie_name.clone(),
            citation: draft.citation.clone(),
        }
    }
}

/// Provenance recorded at the top level of `evidence.json`.
///
/// `commit` is the git SHA of the working tree that was verified/assembled
/// (empty outside a git repository), `nasca_version` is the crate version,
/// and `generated_at` is the fixed-width UTC timestamp of the assembly run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EvidenceProvenance {
    /// Git commit SHA at assembly time (empty when unavailable).
    pub commit: String,
    /// Nasca version that assembled the sidecar.
    pub nasca_version: String,
    /// Assembly timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub generated_at: String,
}

/// Input to [`emit`]: verified fragments, verified pointer evidence, and
/// emission options.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EmitInput<'a> {
    /// Verified shared schema fragments (`components.schemas`).
    pub schemas: &'a [SchemaFragment],
    /// Verified route fragments (`paths`).
    pub routes: &'a [RouteFragment],
    /// Verified pointer evidence entries from the citation gate / probes.
    pub evidence: &'a [PointerEvidence],
    /// Extra security schemes to lift alongside route-declared requirements.
    pub security_schemes: &'a [SecurityScheme],
    /// OpenAPI `servers[].url` entries (empty omits the `servers` block).
    pub servers: Vec<String>,
    /// OpenAPI `info.title` (defaults to `"Nasca API"`).
    pub title: Option<String>,
    /// OpenAPI `info.version` (defaults to `"0.1.0"`).
    pub version: Option<String>,
    /// Attach `x-evidence` extensions to the emitted YAML.
    pub inline_evidence: bool,
    /// Canonical pointers whose schema type should be emitted as a JSON Schema
    /// 2020-12 nullable type array (`["<type>", "null"]`).
    pub nullable_pointers: BTreeSet<String>,
    /// Top-level provenance for `evidence.json` (omitted when `None`).
    pub provenance: Option<EvidenceProvenance>,
    /// Captured examples that were let through (issue #148).
    pub examples: &'a [Example],
}

impl<'a> EmitInput<'a> {
    /// Construct emitter input from verified schemas, routes, and pointer
    /// evidence with default options.
    #[must_use]
    pub fn new(
        schemas: &'a [SchemaFragment],
        routes: &'a [RouteFragment],
        evidence: &'a [PointerEvidence],
    ) -> Self {
        Self {
            schemas,
            routes,
            evidence,
            ..Self::default()
        }
    }

    /// Supply extra security schemes to lift.
    #[must_use]
    pub fn with_security_schemes(mut self, security_schemes: &'a [SecurityScheme]) -> Self {
        self.security_schemes = security_schemes;
        self
    }

    /// Supply OpenAPI `servers[].url` entries (relative URLs and non-HTTP(S)
    /// schemes are rejected at emission time).
    #[must_use]
    pub fn with_servers<I, S>(mut self, servers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.servers = servers.into_iter().map(Into::into).collect();
        self
    }

    /// Set `info.title`.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Set `info.version`.
    #[must_use]
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    /// Enable or disable inline `x-evidence` extensions.
    #[must_use]
    pub fn with_inline_evidence(mut self, inline_evidence: bool) -> Self {
        self.inline_evidence = inline_evidence;
        self
    }

    /// Mark canonical pointers as nullable (emitted as JSON Schema 2020-12
    /// type arrays).
    #[must_use]
    pub fn with_nullable_pointers<I, S>(mut self, pointers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.nullable_pointers = pointers.into_iter().map(Into::into).collect();
        self
    }

    /// Set top-level `evidence.json` provenance.
    #[must_use]
    pub fn with_provenance(mut self, provenance: EvidenceProvenance) -> Self {
        self.provenance = Some(provenance);
        self
    }

    /// Show captured examples under the responses they are for.
    #[must_use]
    pub fn with_examples(mut self, examples: &'a [Example]) -> Self {
        self.examples = examples;
        self
    }
}

/// Rendered OpenAPI YAML and its JSON Pointer–indexed evidence sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmitOutput {
    /// OpenAPI 3.1.0 YAML with a trailing newline.
    pub yaml: String,
    /// Pretty-printed `evidence.json` document with a trailing newline.
    pub evidence_json: String,
}

/// Failure of OpenAPI emission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmitError {
    /// A fragment failed contract validation.
    Fragment(FragmentError),
    /// A route `schema_ref` names a schema not present in `components.schemas`.
    DanglingRef {
        /// Canonical pointer of the referencing element.
        pointer: String,
        /// Missing schema name.
        target: String,
    },
    /// Two schema fragments declare the same component name.
    DuplicateSchema {
        /// Duplicated schema name.
        name: String,
    },
    /// Two route fragments declare the same method and path.
    DuplicateOperation {
        /// HTTP method.
        method: String,
        /// Route path.
        path: String,
    },
    /// Two emitted elements claimed the same canonical pointer.
    DuplicatePointer {
        /// Colliding canonical pointer.
        pointer: String,
    },
    /// Evidence is inadmissible for the element (structural `inferred` or
    /// `observed:0`).
    InadmissibleEvidence {
        /// Canonical pointer of the element.
        pointer: String,
        /// Rejected evidence grade.
        evidence: Evidence,
    },
    /// A recorded `evidence.json` entry violated a structural invariant of
    /// the published sidecar schema (for example a citation whose
    /// `end_line` precedes its `start_line`).
    InvalidSidecarEntry {
        /// Canonical pointer of the offending entry.
        pointer: String,
        /// Human-readable reason.
        reason: String,
    },
    /// One scheme name was declared with two different scheme spellings.
    ConflictingSecurityScheme {
        /// Conflicting component name.
        name: String,
    },
    /// A security scheme spelling is outside the contract vocabulary.
    InvalidSecurityScheme {
        /// Component name.
        name: String,
        /// Rejected scheme spelling.
        scheme: String,
    },
    /// An `api_key` security scheme carried a blank header name.
    InvalidHeaderName {
        /// Component name.
        name: String,
    },
    /// An `api_key` security scheme carried a blank cookie name.
    InvalidCookieName {
        /// Component name.
        name: String,
    },
    /// A `servers[].url` entry is not an absolute HTTP(S) URL.
    InvalidServerUrl {
        /// Rejected URL text.
        url: String,
        /// Human-readable reason.
        reason: String,
    },
    /// A route path still uses framework path syntax or a form OpenAPI cannot
    /// express (wildcard/catch-all, optional segment).
    UnsupportedPathTemplate {
        /// Canonical pointer of the operation.
        pointer: String,
        /// The unexpressible path.
        path: String,
        /// The reported forms with their reasons.
        forms: Vec<String>,
    },
    /// A route path was not normalized before emission (`:id`,
    /// `{id:\d+}`, ...).
    UnnormalizedPath {
        /// Canonical pointer of the operation.
        pointer: String,
        /// The path as supplied.
        path: String,
        /// The OpenAPI template it normalizes to.
        normalized: String,
    },
    /// A path template variable has no matching `in: path` parameter, or an
    /// `in: path` parameter is undeclared or duplicated.
    PathParameterMismatch {
        /// Canonical pointer of the operation.
        pointer: String,
        /// The normalized path template.
        path: String,
        /// Template variables with no matching parameter.
        missing: Vec<String>,
        /// `in: path` parameter names the template does not declare.
        undeclared: Vec<String>,
        /// `in: path` parameter names declared more than once.
        duplicate: Vec<String>,
    },
}

impl fmt::Display for EmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fragment(err) => write!(f, "invalid fragment: {err}"),
            Self::DanglingRef { pointer, target } => {
                write!(f, "dangling $ref target {target:?} at {pointer}")
            }
            Self::DuplicateSchema { name } => write!(f, "duplicate schema fragment {name:?}"),
            Self::DuplicateOperation { method, path } => {
                write!(f, "duplicate route operation {method} {path}")
            }
            Self::DuplicatePointer { pointer } => {
                write!(f, "duplicate emitted element pointer {pointer:?}")
            }
            Self::InadmissibleEvidence { pointer, evidence } => write!(
                f,
                "inadmissible evidence {} at {pointer}",
                evidence.as_str()
            ),
            Self::InvalidSidecarEntry { pointer, reason } => {
                write!(f, "invalid evidence.json entry at {pointer:?}: {reason}")
            }
            Self::ConflictingSecurityScheme { name } => {
                write!(f, "conflicting security schemes for {name:?}")
            }
            Self::InvalidSecurityScheme { name, scheme } => {
                write!(f, "invalid security scheme {scheme:?} for {name:?}")
            }
            Self::InvalidHeaderName { name } => {
                write!(f, "blank api_key header name for security scheme {name:?}")
            }
            Self::InvalidCookieName { name } => {
                write!(f, "blank api_key cookie name for security scheme {name:?}")
            }
            Self::InvalidServerUrl { url, reason } => {
                write!(f, "invalid server URL {url:?}: {reason}")
            }
            Self::UnsupportedPathTemplate {
                pointer,
                path,
                forms,
            } => write!(
                f,
                "unsupported path template {path:?} at {pointer}: {}",
                forms.join(", ")
            ),
            Self::UnnormalizedPath {
                pointer,
                path,
                normalized,
            } => write!(
                f,
                "path {path:?} at {pointer} is not normalized; emit {normalized:?}"
            ),
            Self::PathParameterMismatch {
                pointer,
                path,
                missing,
                undeclared,
                duplicate,
            } => {
                write!(f, "path parameter mismatch for {path:?} at {pointer}")?;
                if !missing.is_empty() {
                    write!(f, "; missing: {}", missing.join(", "))?;
                }
                if !undeclared.is_empty() {
                    write!(f, "; undeclared: {}", undeclared.join(", "))?;
                }
                if !duplicate.is_empty() {
                    write!(f, "; duplicate: {}", duplicate.join(", "))?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for EmitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fragment(err) => Some(err),
            _ => None,
        }
    }
}

impl From<FragmentError> for EmitError {
    fn from(err: FragmentError) -> Self {
        Self::Fragment(err)
    }
}
