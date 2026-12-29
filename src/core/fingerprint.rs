//! Versioned structural fingerprint of an assembled OpenAPI 3.1 contract
//! (issue #138).
//!
//! The fingerprint is the single shared definition of what is **structural**
//! versus **prose** for a contract:
//!
//! - **Prose (ignored):** `summary`, `description`, `example`/`examples`,
//!   `externalDocs`, `tags`, `title`, `$schema`, `$id`, and `$comment` — the
//!   exact list is [`PROSE_FIELDS`].
//! - **Structural (compared):** paths, path-item `$ref` targets, methods,
//!   `operationId`, parameter name/in/required/schema, request-body required,
//!   response statuses/headers, content types, security requirements, and
//!   schema boolean/type/format/enum/pattern/bounds/`uniqueItems`/`nullable`/
//!   `default`/`additionalProperties`/`required`/`items`/`properties`/`$ref`/
//!   `const`/`oneOf`/`anyOf`/`allOf`/`not`/`patternProperties`/`prefixItems`/
//!   `discriminator`/`xml` plus retained unsupported keywords and depth-cap
//!   truncation markers — the exact list is [`STRUCTURAL_FIELDS`].
//!
//! Names are structural: a schema rename appears as a remove+add pair, never
//! as a silent rename. `format`, `default`, and `nullable` are structural
//! because they change wire behavior.
//!
//! The document is versioned with `"fingerprint": 1` and ordered
//! deterministically (`BTreeMap`s and sorted vectors) so two runs over the
//! same contract serialize byte-identically. Comparisons across fingerprint
//! versions are detectable; [`changed_fields_between`] names the fields that
//! changed between two versions from [`FINGERPRINT_CHANGELOG`].
//!
//! Core-purity note: this module is a pure decision module with no filesystem,
//! network, or process I/O. It imports only dependency-free helper functions
//! from `crate::io::pointer` (JSON-pointer escaping/spelling) and
//! `crate::io::sha256` (in-memory hashing); neither performs I/O.

mod diff;
mod diff_schema;
mod extract;
mod model;
mod types;

pub use self::diff::diff_fingerprints;
pub use self::extract::fingerprint;
pub(crate) use self::extract::{
    check_path_items, extract_schema, layers, local_target, long_path_item, normalize_media_type,
    path_item_layers, path_item_member, path_item_place, resolve_local_ref, seen_parts,
    too_many_layers,
};
pub use self::model::{
    MODEL_PROSE_FIELD_END, MODEL_PROSE_FIELD_START, MODEL_STRUCTURAL_FIELD_COUNT, ModelContract,
    ModelDelta, ModelFingerprint, ModelLikelyRename, ModelOperation, ModelOperationView,
    ModelSchema, ModelSchemaView, model_canonical_shape, model_diff_fingerprints,
    model_field_value, model_fingerprint, model_is_prose_field, model_is_structural_field,
};
pub use self::types::{
    AdditionalProperties, FINGERPRINT_CHANGELOG, FINGERPRINT_FILENAME, FINGERPRINT_VERSION,
    FingerprintChangelogEntry, FingerprintDelta, FingerprintDeltaClass, FingerprintDocument,
    FingerprintVersionMetadata, LikelyRename, MAX_FINGERPRINT_DEPTH, OperationFingerprint,
    PROSE_FIELDS, ParameterFingerprint, RequestBodyFingerprint, ResponseFingerprint,
    STRUCTURAL_FIELDS, SchemaShape, SecuritySchemeFingerprint, changed_fields_between, to_json,
    version_metadata,
};

#[cfg(test)]
use self::diff::*;
#[cfg(test)]
use serde_json::{Value, json};
#[cfg(test)]
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;
