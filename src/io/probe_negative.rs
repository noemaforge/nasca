//! Invalid requests for negative probe steps (issue #149).
//!
//! What to send comes from [`crate::core::probe::fuzz`], which mirrors
//! `formal/NascaProofs/Probe.lean`. This module reads the rules from a drafted
//! route and puts each invalid value into a request that is otherwise as the
//! plan generator writes it.

use std::collections::{BTreeMap, BTreeSet};

use regex::bytes::RegexBuilder;
use serde_json::{Number, Value as JsonValue};
use url::form_urlencoded;

use crate::core::fragment::{
    Bound, Constraints, EnumValue, ParameterLocation, PropertyDraft, RouteFragment, SchemaFragment,
};
use crate::core::path_template::{ConstraintKind, normalize_path_template};
use crate::core::probe::{Field, Mutation, Place, Rule, Sent, fuzz, fuzz_pattern};
use crate::io::probe_runner::NegativeSpec;

/// Headers that OpenAPI does not describe as parameters, or that the runner
/// sets itself.
const RESERVED_HEADERS: [&str; 5] = [
    "accept",
    "authorization",
    "content-length",
    "content-type",
    "host",
];

/// The valid request that an invalid one is made from.
pub(crate) struct BaseRequest<'a> {
    pub(crate) route: &'a RouteFragment,
    /// Path with a `{{variable}}` for each path parameter.
    pub(crate) path: &'a str,
    /// Index of the path segment of each path parameter.
    pub(crate) segments: BTreeMap<&'a str, usize>,
    pub(crate) json: Option<&'a JsonValue>,
}

/// A request that breaks one rule.
pub(crate) struct InvalidRequest {
    pub(crate) negative: NegativeSpec,
    pub(crate) path: String,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) json: Option<JsonValue>,
}

/// The invalid requests for one operation.
#[derive(Default)]
pub(crate) struct InvalidRequests {
    pub(crate) requests: Vec<InvalidRequest>,
    /// Stated rules without a request, as `rule of place "name"`.
    pub(crate) uncovered: Vec<String>,
}

/// Make the invalid requests for one operation, in the order of its parameters
/// and then of its body fields.
pub(crate) fn invalid_requests(
    seed: u64,
    base: &BaseRequest<'_>,
    schemas: &BTreeMap<String, SchemaFragment>,
) -> InvalidRequests {
    let mut out = InvalidRequests::default();
    let route = base.route;
    let template = normalize_path_template(&route.path);
    let mut index = 0;
    for parameter in &route.parameters {
        let place = match parameter.location {
            ParameterLocation::Path => Place::Path,
            ParameterLocation::Query => Place::Query,
            ParameterLocation::Header => Place::Header,
            ParameterLocation::Cookie => {
                out.uncovered
                    .push(format!("cookie parameter {:?}", parameter.name));
                continue;
            }
        };
        let reserved = RESERVED_HEADERS.contains(&parameter.name.to_ascii_lowercase().as_str());
        if place == Place::Header && reserved {
            continue;
        }
        let in_source = || {
            (template.constraint_kinds.get(&parameter.name) == Some(&ConstraintKind::Regex))
                .then(|| template.constraints.get(&parameter.name))
                .flatten()
        };
        let pattern = parameter.pattern.as_ref().or_else(|| match place {
            Place::Path => in_source(),
            _ => None,
        });
        let field = field(
            place,
            parameter.schema_type.to_prim_type(),
            parameter.required,
            &parameter.constraints,
        );
        out.add(
            seed,
            index,
            &field,
            &parameter.name,
            &parameter.constraints,
            pattern.map(String::as_str),
            base,
        );
        index += 1;
    }
    if base.json.is_some() {
        for (name, property) in body_properties(route, schemas) {
            let field = field(
                Place::Body,
                property.schema_type.to_prim_type(),
                property.required,
                &property.constraints,
            );
            let pattern = property
                .pattern
                .as_deref()
                .map(|cited| cited.value.as_str());
            out.add(
                seed,
                index,
                &field,
                name,
                &property.constraints,
                pattern,
                base,
            );
            index += 1;
        }
    }
    out
}

/// The top-level fields of a JSON body.
fn body_properties<'a>(
    route: &'a RouteFragment,
    schemas: &'a BTreeMap<String, SchemaFragment>,
) -> impl Iterator<Item = (&'a String, &'a PropertyDraft)> {
    route
        .request_body
        .as_ref()
        .filter(|body| is_json(&body.content_type))
        .and_then(|body| match &body.schema_ref {
            Some(name) => schemas.get(name).map(|schema| &schema.properties),
            None => Some(&body.properties),
        })
        .into_iter()
        .flatten()
}

fn is_json(content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    essence == "application/json" || essence.ends_with("+json")
}

/// The rules that the generator can read. A bound or a list of values with a
/// fraction is left out, and reported as uncovered.
fn field(
    place: Place,
    ty: crate::core::probe::PrimType,
    required: bool,
    constraints: &Constraints,
) -> Field {
    let bound = |bound| constraints.bound(bound).map(|cited| &cited.value);
    let int = |name| bound(name).and_then(Number::as_i64);
    let count = |name| bound(name).and_then(Number::as_u64);
    let mut enum_texts = Vec::new();
    let mut enum_ints = Vec::new();
    for value in &constraints.values {
        match &value.value {
            EnumValue::Text(text) => enum_texts.push(text.clone()),
            EnumValue::Number(number) => enum_ints.extend(number.as_i64()),
        }
    }
    if enum_texts.len() + enum_ints.len() != constraints.values.len() {
        // A value outside a part of the list can still be on the list.
        enum_texts.clear();
        enum_ints.clear();
    }
    Field {
        place,
        ty,
        required,
        enum_texts,
        enum_ints,
        minimum: int(Bound::Minimum),
        exclusive_minimum: int(Bound::ExclusiveMinimum),
        maximum: int(Bound::Maximum),
        exclusive_maximum: int(Bound::ExclusiveMaximum),
        min_length: count(Bound::MinLength),
        max_length: count(Bound::MaxLength),
        min_items: count(Bound::MinItems),
    }
}

/// Rules that the constraints and the pattern state.
fn stated(constraints: &Constraints, pattern: Option<&str>) -> BTreeSet<&'static str> {
    constraints
        .bounds()
        .map(|(bound, _)| match bound {
            Bound::Minimum | Bound::ExclusiveMinimum => Rule::Minimum.as_str(),
            Bound::Maximum | Bound::ExclusiveMaximum => Rule::Maximum.as_str(),
            other => other.keyword(),
        })
        .chain((!constraints.values.is_empty()).then_some(Rule::Enum.as_str()))
        .chain(pattern.map(|_| Rule::Pattern.as_str()))
        .collect()
}

/// A text that the pattern does not accept. The candidates are ASCII, so
/// matching bytes gives `\d` and `\w` their ECMA-262 meaning. A pattern that
/// the engine cannot read gives nothing.
fn pattern_mutation(seed: u64, index: u64, pattern: &str) -> Option<Mutation> {
    let regex = RegexBuilder::new(pattern).unicode(false).build().ok()?;
    fuzz_pattern(seed, index, |text| regex.is_match(text.as_bytes()))
}

impl InvalidRequests {
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        seed: u64,
        index: u64,
        field: &Field,
        name: &str,
        constraints: &Constraints,
        pattern: Option<&str>,
        base: &BaseRequest<'_>,
    ) {
        let mut missing = stated(constraints, pattern);
        let mutations = fuzz(seed, index, field)
            .into_iter()
            .chain(pattern.and_then(|pattern| pattern_mutation(seed, index, pattern)));
        for mutation in mutations {
            let negative = NegativeSpec {
                operation: base.route.path.clone(),
                place: field.place,
                field: name.to_owned(),
                rule: mutation.rule,
            };
            if let Some(request) = base.with(negative, &mutation.sent) {
                missing.remove(mutation.rule.as_str());
                self.requests.push(request);
            }
        }
        self.uncovered
            .extend(missing.into_iter().map(|rule| match field.place {
                Place::Path => format!("{rule} of path parameter {name:?}"),
                Place::Query => format!("{rule} of query parameter {name:?}"),
                Place::Header => format!("{rule} of header {name:?}"),
                Place::Body => format!("{rule} of body field {name:?}"),
            }));
    }
}

/// How a value is written outside a JSON body.
fn wire(sent: &Sent) -> Option<String> {
    match sent {
        Sent::Text(text) => Some(text.clone()),
        Sent::Int(value) => Some(value.to_string()),
        Sent::Omitted | Sent::Bool(_) | Sent::EmptyArray | Sent::EmptyObject => None,
    }
}

impl BaseRequest<'_> {
    /// This request with one field replaced or left out; none when the value
    /// cannot be written.
    fn with(&self, negative: NegativeSpec, sent: &Sent) -> Option<InvalidRequest> {
        let mut path = self.path.to_owned();
        let mut headers = BTreeMap::new();
        let mut json = self.json.cloned();
        let omitted = *sent == Sent::Omitted;
        match negative.place {
            Place::Path => {
                let index = *self.segments.get(negative.field.as_str())?;
                let mut segments: Vec<&str> = path.split('/').collect();
                let value = wire(sent)?;
                *segments.get_mut(index)? = &value;
                path = segments.join("/");
            }
            // The base request has no query and no headers.
            Place::Query | Place::Header if omitted => {}
            Place::Query => {
                let query = form_urlencoded::Serializer::new(String::new())
                    .append_pair(&negative.field, &wire(sent)?)
                    .finish();
                path = format!("{path}?{query}");
            }
            Place::Header => {
                headers.insert(negative.field.clone(), wire(sent)?);
            }
            Place::Body => {
                let body = json.as_mut()?.as_object_mut()?;
                let value = match sent {
                    Sent::Omitted => None,
                    Sent::Text(text) => Some(JsonValue::from(text.as_str())),
                    Sent::Int(value) => Some(JsonValue::from(*value)),
                    Sent::Bool(value) => Some(JsonValue::from(*value)),
                    Sent::EmptyArray => Some(JsonValue::Array(Vec::new())),
                    Sent::EmptyObject => Some(JsonValue::Object(serde_json::Map::new())),
                };
                match value {
                    Some(value) => body.insert(negative.field.clone(), value),
                    None => body.remove(&negative.field),
                };
            }
        }
        Some(InvalidRequest {
            negative,
            path,
            headers,
            json,
        })
    }
}
