//! Portable verification of an assembled `openapi.yaml` + `evidence.json`
//! pair without the original workspace (issue #110).
//!
//! `nasca verify --spec openapi.yaml --evidence evidence.json --repo .`
//! re-checks everything that can be established from the two emitted files and
//! the source checkout alone: no `.nasca/state.db` is opened or required.
//!
//! # What is rechecked
//!
//! - **Sidecar structure**: the evidence document is validated against the
//!   invariants of `schemas/evidence-v1.schema.json` (required fields, format
//!   major version, `$schema` URL, pointer spelling, evidence grade grammar,
//!   citation shape and the two invariants JSON Schema cannot express:
//!   `end_line >= start_line` and the 16-line span cap). The published schema
//!   is enforced in full by the test suite (`jsonschema` is a dev-dependency
//!   only), so this is a structural mirror, not a second implementation of the
//!   schema.
//! - **Spec-to-evidence consistency**: every element the emitted OpenAPI
//!   document can express (operations, parameters, request bodies, responses,
//!   headers, inline fields, schema declarations and their property/item
//!   trees, security requirements and schemes, and the static fallback
//!   extension) must have an evidence entry, and every evidence pointer must
//!   name a real element of the document.
//! - **Citations against the working tree**: for each cited element the file
//!   must be repo-confined, the line range must exist, the span must stay
//!   within the cap, and the rule-5 anchor for the element kind derived from
//!   the pointer must match the cited span. Anchor tables come from the
//!   adapters that detect the checkout, exactly as at submission time.
//!   Because the sidecar records wire names, identifier anchors are retried
//!   under the common serde `rename_all` spellings, and an operation path may
//!   match a mounted router's non-root suffix.
//! - **Provenance**: the sidecar's recorded commit is compared with the
//!   checkout's `HEAD`.
//!
//! # What is not rechecked
//!
//! `evidence.json` intentionally omits citation snippets (only `file`,
//! `start_line`, and `end_line` are recorded), so snippet equality cannot be
//! proven. Portable verification establishes that the cited range exists and
//! that the element anchor is present in it - not that the span text is
//! unchanged since the citation was recorded. Runtime `observed:N` grades
//! cannot be reproduced without a new probe; they are reported (with their
//! recorded counts) and demoted to the citation-backed grade for this gate.
//! Claims that need stored facts absent from the sidecar (draft text, task
//! payloads, probe transcripts) are out of scope.

mod anchors;
mod evidence;
mod spec_walk;
mod types;
mod verify;

pub(crate) use evidence::{SidecarProblems, load_sidecar, sidecar_problems};
pub(crate) use types::contract_elements;
pub use types::{
    ContractEvidence, EvidenceCitation, EvidenceElement, StandaloneError, StandaloneObservedReset,
    StandaloneOptions, StandaloneProvenance, StandaloneReport, StandaloneStale,
};
pub use verify::{contract_evidence, run};

#[cfg(test)]
use crate::core::evidence::Evidence;
#[cfg(test)]
use crate::io::citation_reader::AnchorTarget;
#[cfg(test)]
use crate::io::openapi_emit::EVIDENCE_SCHEMA_URL;
#[cfg(test)]
use anchors::{element_from_pointer, serde_rename_spellings};
#[cfg(test)]
use evidence::{parse_grade, valid_evidence_pointer, validate_citation, validate_evidence};
#[cfg(test)]
use spec_walk::{SpecWalk, walk_spec};

/// HTTP method keys recognized in an OpenAPI path item (lowercase YAML keys).
const HTTP_METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

#[cfg(test)]
mod tests;
