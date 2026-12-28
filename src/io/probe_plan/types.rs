//! Probe-plan public types, negative-plan types, and overlapping-route matching.

use super::*;

/// Default probe plan `base_url` (localhost safety lock unchanged).
pub const DEFAULT_PROBE_BASE_URL: &str = "http://127.0.0.1:8080";

/// Default probe plan filename, relative to the repository root.
pub const DEFAULT_PROBE_PLAN_FILENAME: &str = "nasca.probe.toml";

/// One structured probe step retained for per-operation port briefs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratedProbeStep {
    /// Stable step name.
    pub name: String,
    /// Canonical HTTP method.
    pub method: String,
    /// Original operation path before placeholder substitution.
    pub operation_path: String,
    /// Request path with chained `{{variable}}` placeholders.
    pub path: String,
    /// Placeholder JSON request body, when the operation has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<JsonValue>,
    /// Accepted success statuses.
    pub expect_status: Vec<u16>,
    /// Response JSON-path save hints.
    pub save: BTreeMap<String, String>,
    /// Whether the step is active (uncommented) in the generated plan.
    pub active: bool,
    /// Review/TODO comments attached to the step.
    pub comments: Vec<String>,
    /// Exact TOML fragment for this step, including comments.
    pub toml: String,
    /// The broken rule, on a negative step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative: Option<NegativeSpec>,
}

/// Result of generating a probe plan skeleton.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedProbePlan {
    /// Rendered TOML document (trailing newline).
    pub toml: String,
    /// Validated base URL written into the plan.
    pub base_url: String,
    /// Total emitted steps (ready + commented).
    pub steps: usize,
    /// Structured steps in execution order, including commented steps.
    pub probe_steps: Vec<GeneratedProbeStep>,
    /// Steps emitted uncommented.
    pub ready_steps: usize,
    /// Steps emitted commented out.
    pub commented_steps: usize,
    /// Whether an `[auth]` block was emitted.
    pub auth_configured: bool,
    /// Negative steps among [`Self::steps`].
    pub negative_steps: usize,
}

#[derive(Debug, Clone)]
pub(super) struct Placeholder {
    pub(super) segment_index: usize,
    pub(super) param_name: String,
    pub(super) var_name: String,
    /// Original segment text when this placeholder form is unsupported
    /// (for example catch-all/wildcard `{*rest}`).
    pub(super) unsupported: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct IdCandidate {
    pub(super) field: String,
    pub(super) path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct PlaceholderIdentity {
    pub(super) base_var: String,
    pub(super) param_name: String,
    pub(super) provider_idx: Option<usize>,
    pub(super) candidate_path: Option<String>,
}

pub(super) struct PendingOp<'a> {
    pub(super) route: &'a RouteFragment,
    pub(super) path_canonical: String,
    pub(super) placeholders: Vec<Placeholder>,
    pub(super) resource: Option<String>,
    pub(super) required_non_path: Vec<String>,
    pub(super) unmatched_declared_path: Vec<String>,
    pub(super) response_ids: Vec<IdCandidate>,
    pub(super) expect_status: Vec<u16>,
}

#[derive(Debug, Clone)]
pub(super) struct AuthBlock {
    pub(super) header: String,
    pub(super) value: String,
}

#[derive(Debug, Clone)]
pub(super) struct RenderedStep {
    pub(super) active: bool,
    pub(super) name: String,
    pub(super) method: String,
    pub(super) path: String,
    pub(super) json: Option<JsonValue>,
    pub(super) expect_status: Vec<u16>,
    pub(super) save: BTreeMap<String, String>,
    pub(super) comments: Vec<String>,
    pub(super) operation_path: String,
    pub(super) headers: BTreeMap<String, String>,
    pub(super) negative: Option<NegativeSpec>,
}

/// What negative steps are generated from.
#[derive(Debug, Clone, Default)]
pub struct NegativePlan {
    /// Seed of the invalid values.
    pub seed: u64,
    /// Every discovered route as the source spells it, in the contract or not.
    /// A route that takes an invalid path value answers in place of the
    /// operation, so such a step is not ready to run.
    pub known_routes: Vec<KnownRoute>,
}

/// A route that the server has.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct KnownRoute {
    /// Method, or another name for a route that takes several.
    pub method: String,
    /// Path as the source spells it.
    pub path: String,
    /// Discovery could not describe the route, such as a catch-all or a mounted
    /// router. Its path is only known up to the first segment with a parameter.
    pub excluded: bool,
}

/// Converters that take one path segment. Any other can take several.
pub(super) const SEGMENT_CONVERTERS: [&str; 8] = [
    "decimal", "float", "int", "slug", "str", "string", "uint", "uuid",
];

/// Whether a path parameter with this constraint can take a `/`. When in doubt,
/// it can.
pub(super) fn can_span_segments(kind: Option<ConstraintKind>, constraint: &str) -> bool {
    if kind != Some(ConstraintKind::Regex) {
        return !SEGMENT_CONVERTERS.contains(&constraint);
    }
    let mut chars = constraint.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if !escape_is_slash_free(chars.next()) => return true,
            '.' | '/' => return true,
            '[' if class_can_have_slash(&mut chars) => return true,
            _ => {}
        }
    }
    false
}

/// Whether the escape `\x` stands for something other than a `/`.
pub(super) fn escape_is_slash_free(escaped: Option<char>) -> bool {
    escaped.is_some_and(|ch| match ch {
        'd' | 'w' | 's' | 'b' | 'B' | 'n' | 'r' | 't' => true,
        _ => ch.is_ascii_punctuation() && ch != '/',
    })
}

/// Read a character class after its `[`, and tell whether it can have a `/`.
pub(super) fn class_can_have_slash(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    let negated = chars.next_if_eq(&'^').is_some();
    let mut has_slash = false;
    let mut unclear = false;
    let mut previous = None;
    while let Some(ch) = chars.next() {
        match ch {
            ']' => return unclear || has_slash != negated,
            '\\' => {
                let escaped = chars.next();
                has_slash |= escaped == Some('/');
                unclear |= escaped != Some('/') && !escape_is_slash_free(escaped);
                // `\w-/` is no range: the dash and the slash are literal.
                previous = escaped.filter(|ch| !ch.is_ascii_alphabetic());
            }
            // A range: its ends are the characters around the dash.
            '-' if previous.is_some() && chars.peek().is_some_and(|next| *next != ']') => {
                let end = chars.next();
                unclear |= end == Some('\\');
                has_slash |= previous <= Some('/') && Some('/') <= end;
                previous = None;
            }
            '[' => unclear = true,
            _ => {
                has_slash |= ch == '/';
                previous = Some(ch);
            }
        }
    }
    true
}

/// Whether a route can answer a request for `sent`, in which `{{variable}}`
/// stands for any segment. When in doubt, it can.
pub(super) fn route_takes(route: &KnownRoute, sent: &str) -> bool {
    let template = normalize_path_template(&route.path);
    // From the first part that can take several segments on, anything fits.
    let open_end = template
        .unsupported
        .iter()
        .filter(|issue| issue.form != "{$}")
        .filter_map(|issue| template.path.find(&issue.form))
        .chain(
            template
                .constraints
                .iter()
                .filter(|(name, constraint)| {
                    can_span_segments(template.constraint_kind(name), constraint)
                })
                .filter_map(|(name, _)| template.path.find(&format!("{{{name}}}"))),
        )
        .chain(template.path.find('{').filter(|_| route.excluded))
        .min();
    let present = |segment: &&str| !segment.is_empty();
    let sent: Vec<&str> = sent.split('/').filter(present).collect();
    let fixed = open_end.map_or(template.path.as_str(), |end| {
        let start = template.path[..end].rfind('/').unwrap_or(0);
        &template.path[..start]
    });
    let fixed: Vec<&str> = fixed.split('/').filter(present).collect();
    let length_fits = if open_end.is_some() {
        sent.len() >= fixed.len()
    } else {
        sent.len() == fixed.len()
    };
    length_fits
        && fixed.iter().zip(&sent).all(|(own, sent)| {
            own == sent || sent.contains("{{") || (own.contains('{') && *own != "{$}")
        })
}

pub(super) const STANDARD_METHODS: [&str; 9] = [
    "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT",
];

/// The route that can answer the invalid path in place of the operation.
pub(super) fn overlapping_route(
    op: &PendingOp<'_>,
    sent: &str,
    known: &BTreeSet<KnownRoute>,
) -> Option<String> {
    let own = normalize_path_template(&op.route.path).path;
    let (same, others): (Vec<&KnownRoute>, Vec<&KnownRoute>) = known
        .iter()
        // An unknown method name can stand for all methods.
        .filter(|route| {
            route.method == op.route.method.as_str()
                || !STANDARD_METHODS.contains(&route.method.as_str())
        })
        .partition(|route| normalize_path_template(&route.path).path == own);
    // A route that was excluded and then registered by hand is in the list twice.
    let same: Vec<&KnownRoute> = same
        .iter()
        .copied()
        .filter(|route| {
            !route.excluded
                || !same
                    .iter()
                    .any(|other| !other.excluded && other.path == route.path)
        })
        .collect();
    // One of the routes with the operation's own path is the operation. Others
    // differ in their constraints, as `/a/{id:[0-9]+}` and `/a/{id:[a-z]+}` do.
    let sibling = if same.len() > 1 { same.last() } else { None };
    sibling
        .or_else(|| others.iter().find(|route| route_takes(route, sent)))
        .map(|route| format!("{} {}", route.method, route.path))
}
