//! Generate a `nasca.probe.toml` skeleton from the assembled spec data.
//!
//! # Source of truth
//!
//! Plan generation derives its operations and component schemas from the
//! re-verified, kept-pointer-pruned verified fragments directly (the same data
//! [`crate::app::App::assemble`] emits), not from a re-parse of the assembled
//! `openapi.yaml`: there is no second interpretation of the contract to drift
//! from the emitter. (The crate does carry `serde_yaml_ng` at runtime for
//! `nasca changes --spec`, which parses an externally supplied OpenAPI
//! document; plan generation still uses the effective fragment data.)
//!
//! # Generation heuristics
//!
//! - `base_url` defaults to `http://127.0.0.1:8080` and is validated against
//!   the localhost-only safety lock.
//! - `[auth]` is emitted from the lexicographically first verified security
//!   scheme: `bearer` → `Authorization: Bearer ${NASCA_PROBE_TOKEN}`;
//!   `api_key` → `<header_name or scheme name>: ${NASCA_PROBE_TOKEN}`;
//!   `basic`/`digest`/`oauth2`/`openIdConnect` map to `Authorization`.
//! - A `GET` is a ready step when it has no required non-path parameters,
//!   uses the ordinary HTTP transport, has no unsupported placeholder form
//!   (catch-all/wildcard), and every path placeholder is either absent or
//!   chained from an earlier ready `GET` whose response schema has an id-like
//!   field (`id`, `uuid`, `key`, or `*_id`).
//! - Path placeholders are any non-empty segment shaped `{...}`, `<...>`, or
//!   `:...`. The raw inner name (before a constraint/converter separator) is
//!   used to match declared path parameters; the step variable name is the
//!   sanitized identifier, with deterministic `_2`, `_3`, ... suffixes when
//!   distinct placeholder identities collide (for example `{a-b}` and
//!   `{a_b}`, or resource-derived `user_id` and `{user_id}` sharing a
//!   provider). Constrained forms such as `{id:[0-9]+}` and `<int:id>` extract
//!   the parameter name; catch-all/wildcard forms such as `{*rest}` are
//!   recognized as placeholders and force the step commented with an
//!   `unsupported path placeholder` TODO.
//! - Response identity save hints look only at the primary documented 2xx
//!   response (exact 2xx code or `2XX`), never `4xx`/`5xx`/`default`: a
//!   top-level id-like field saves `$.<field>`; otherwise an object field
//!   named `items`, `data`, `results` (or any array field whose item schema
//!   has an id-like field) saves `$.<array>[0].<field>`. Routes without a
//!   2xx/2XX response get no response-derived save hints.
//! - `expect_status` uses the exact documented 2xx codes (sorted, deduped);
//!   a `2XX` range expands to `[200]`; when no exact 2xx response exists the
//!   fallback is `[200]`. Non-2xx exact codes and `default` are never
//!   included in `expect_status`.
//! - Non-`GET` operations (state-changing), `GET`s with required non-path
//!   parameters, unsupported placeholders, or unchained path parameters, and
//!   non-HTTP transports are emitted commented out with TODO comments. Request
//!   bodies for non-`GET` operations are rendered from the cited request
//!   schema with placeholder values by type (`""`, `0`, `false`, `[]`, nested
//!   objects / `{}`).
//! - Steps are ordered deterministically by path then method rank, with chain
//!   providers always before their dependents; names are stable method+path
//!   slugs and duplicate operations are collapsed.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::adapters::canonical_route_path;
use crate::core::discovery::{Method, Transport};
use crate::core::fragment::{
    ParameterLocation, PropertyDraft, RequestBodyDraft, ResponseDraft, RouteFragment,
    SchemaFragment, SchemaType, SecurityDraft,
};
use crate::core::path_template::{ConstraintKind, normalize_path_template};
use crate::core::probe::Place;
use crate::io::pointer::is_static_fallback_route;
use crate::io::probe_negative::{BaseRequest, invalid_requests};
use crate::io::probe_runner::{
    BaseUrlPolicy, NegativeSpec, PROBE_PLAN_VERSION, ProbeError, ProbePlan, validate_base_url,
};

mod generate;
mod plan;
mod prepare;
mod types;

pub use generate::{
    generate_probe_plan, generate_probe_plan_with_base_url, generate_probe_plan_with_negatives,
};
use plan::*;
use prepare::*;
use types::*;
pub use types::{
    DEFAULT_PROBE_BASE_URL, DEFAULT_PROBE_PLAN_FILENAME, GeneratedProbePlan, GeneratedProbeStep,
    KnownRoute, NegativePlan,
};

#[cfg(test)]
mod tests;
