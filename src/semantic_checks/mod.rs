//! Report-only semantic consistency checks beyond #89 type mismatches
//! (issue #101).
//!
//! The citation gate proves that an anchor token exists; it cannot prove the
//! claim built on it is right. #89 added the first mechanical comparison
//! (drafted schema property type/requiredness against adapter metadata).
//! This module adds four more checks, each producing a
//! [`SemanticFinding`]:
//!
//! - [`nullability`]: `Option<T>` / `Optional[...]` / `T | null` drafted as
//!   non-nullable, or a draft claiming `null` the source does not allow.
//! - [`rename`]: a drafted property name that ignores the effective serde
//!   wire name recorded in adapter metadata (or a wire name with no citable
//!   source token at all).
//! - [`status`]: documented response status codes that the handler's explicit
//!   return markers do not support, explicit handler statuses the draft does
//!   not document, range/default keys hiding an exact code, and statuses
//!   declared with no schema and no content note.
//! - [`swap`]: a request body that references a response schema (or a
//!   response that references the request schema), and refs whose
//!   `Serialize`/`Deserialize` derives place them on the wrong side.
//!
//! Findings are report-only: nothing is dropped or rewritten, no Lean model or
//! oracle changes, and the citation gate decisions are untouched. They surface
//! in [`crate::app::SubmitResult::semantic_findings`],
//! [`crate::app::Report::semantic_findings`], and as hygiene findings that
//! requeue the affected canonical task (one requeue per task, the same
//! grouping #89 uses).
//!
//! Every check is deterministic (sorted maps, no hashing order) and
//! conservative: it only reports when the evidence is explicit, and skips
//! when a source cannot be read or a type is unknown.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::core::fragment::{PropertyDraft, RouteFragment, SchemaFragment};
use crate::io::citation_reader::{AnchorLanguage, is_go_path, is_javascript_path, is_rust_path};
use crate::io::pointer::{append_token, route_fragment_pointer, schema_pointer};

pub mod nullability;
pub mod rename;
pub mod status;
pub mod swap;

pub use nullability::derive_nullability_findings;
pub use rename::derive_rename_findings;
pub use status::{StatusEvidence, derive_status_findings, handler_body, handler_status_evidence};
pub use swap::{DeriveShape, derive_shape, derive_swap_findings};

/// Hygiene finding code: the drafted nullability disagrees with the source.
pub const FINDING_NULLABILITY_MISMATCH: &str = "nullability-mismatch";
/// Hygiene finding code: the drafted property name ignores the source's
/// effective wire name.
pub const FINDING_RENAME_MISMATCH: &str = "rename-mismatch";
/// Hygiene finding code: documented response statuses disagree with the
/// handler's explicit return markers.
pub const FINDING_STATUS_CODE_MISMATCH: &str = "status-code-mismatch";
/// Hygiene finding code: request and response schemas look swapped.
pub const FINDING_REQUEST_RESPONSE_SWAP: &str = "request-response-swap";

/// Maximum finding examples retained in [`SemanticFindingReport::examples`].
pub const MAX_SEMANTIC_FINDING_EXAMPLES: usize = 50;

/// Which semantic check produced a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SemanticCheckKind {
    /// Drafted nullability disagrees with the adapter metadata.
    NullabilityMismatch,
    /// Drafted property name disagrees with the effective wire name.
    RenameMismatch,
    /// Documented statuses disagree with handler return markers.
    StatusCodeMismatch,
    /// Request and response schemas appear exchanged.
    RequestResponseSwap,
}

impl SemanticCheckKind {
    /// Stable kebab-case finding code (also the hygiene finding kind).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NullabilityMismatch => FINDING_NULLABILITY_MISMATCH,
            Self::RenameMismatch => FINDING_RENAME_MISMATCH,
            Self::StatusCodeMismatch => FINDING_STATUS_CODE_MISMATCH,
            Self::RequestResponseSwap => FINDING_REQUEST_RESPONSE_SWAP,
        }
    }

    /// Every check kind, in stable order.
    pub const ALL: [Self; 4] = [
        Self::NullabilityMismatch,
        Self::RenameMismatch,
        Self::StatusCodeMismatch,
        Self::RequestResponseSwap,
    ];
}

/// How certain a finding is, following the confidence split proposed in
/// issue #101.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    /// Mechanical certainty from metadata or an explicit source marker.
    Error,
    /// Interpretation was needed; a human should confirm.
    Review,
}

impl Confidence {
    /// Stable lowercase spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Review => "review",
        }
    }
}

/// One report-only semantic inconsistency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticFinding {
    /// Which check produced the finding.
    pub kind: SemanticCheckKind,
    /// Certainty of the finding.
    pub confidence: Confidence,
    /// Owning canonical task id (`schema:<name>` or `route:<METHOD> <path>`).
    pub task_id: String,
    /// Canonical target key (schema name or `METHOD /path`).
    pub target_key: String,
    /// Canonical RFC 6901 pointer of the affected element.
    pub pointer: String,
    /// Element kind spelling (`requestField`, `responseField`, `statusCode`).
    pub element_kind: String,
    /// Human-readable explanation.
    pub detail: String,
    /// What the source supports, when expressible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    /// What the draft says instead, when expressible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<String>,
}

impl SemanticFinding {
    /// Stable dedup identity `"{kind}|{task_id}|{pointer}"`, matching the
    /// hygiene finding convention.
    #[must_use]
    pub fn dedup_key(&self) -> String {
        format!("{}|{}|{}", self.kind.as_str(), self.task_id, self.pointer)
    }

    /// Deterministic ordering key (kind, task, pointer, detail).
    fn sort_key(&self) -> (&'static str, &str, &str, &str) {
        (
            self.kind.as_str(),
            self.task_id.as_str(),
            self.pointer.as_str(),
            self.detail.as_str(),
        )
    }

    fn new(
        kind: SemanticCheckKind,
        confidence: Confidence,
        task_id: &str,
        target_key: &str,
        pointer: String,
        element_kind: &str,
        detail: String,
    ) -> Self {
        Self {
            kind,
            confidence,
            task_id: task_id.to_owned(),
            target_key: target_key.to_owned(),
            pointer,
            element_kind: element_kind.to_owned(),
            detail,
            expected: None,
            observed: None,
        }
    }
}

/// Comment-stripping language for a cited file path.
///
/// `.rs` is Rust, `.go` is Go, JavaScript/TypeScript extensions are
/// JavaScript, and everything else (Python included) uses the Python rules.
/// Shared by the checks that read cited snippets.
pub(crate) fn language_for_file(file: &str) -> AnchorLanguage {
    let path = std::path::Path::new(file);
    if is_rust_path(path) {
        AnchorLanguage::Rust
    } else if is_go_path(path) {
        AnchorLanguage::Go
    } else if is_javascript_path(path) {
        AnchorLanguage::JavaScript
    } else {
        AnchorLanguage::Python
    }
}

/// Sort findings deterministically and drop exact duplicates by
/// [`SemanticFinding::dedup_key`] (first witness wins).
pub fn normalize_semantic_findings(findings: &mut Vec<SemanticFinding>) {
    findings.sort_by(|left, right| left.sort_key().cmp(&right.sort_key()));
    let mut seen = BTreeSet::new();
    findings.retain(|finding| seen.insert(finding.dedup_key()));
}

/// Read-only semantic-finding section of [`crate::app::Report`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SemanticFindingReport {
    /// Total findings across stored verified fragments.
    pub total: usize,
    /// Finding counts keyed by check kind (kebab-case code).
    pub by_kind: BTreeMap<String, usize>,
    /// Finding counts keyed by owning canonical task id.
    pub by_task: BTreeMap<String, usize>,
    /// Bounded, deterministically ordered finding examples.
    #[serde(default)]
    pub examples: Vec<SemanticFinding>,
}

impl SemanticFindingReport {
    /// Build a deterministic report from derived findings.
    #[must_use]
    pub fn from_findings(mut findings: Vec<SemanticFinding>) -> Self {
        normalize_semantic_findings(&mut findings);
        let mut by_kind = BTreeMap::new();
        let mut by_task = BTreeMap::new();
        for finding in &findings {
            *by_kind.entry(finding.kind.as_str().to_owned()).or_default() += 1;
            *by_task.entry(finding.task_id.clone()).or_default() += 1;
        }
        let total = findings.len();
        findings.truncate(MAX_SEMANTIC_FINDING_EXAMPLES);
        Self {
            total,
            by_kind,
            by_task,
            examples: findings,
        }
    }
}

/// Schema/route inputs of all semantic checks for one verified fragment.
#[derive(Debug, Clone, Copy)]
pub enum FragmentCheckInput<'a> {
    /// Schema fragment with its canonical task's adapter property metadata.
    Schema {
        /// The verified schema fragment.
        schema: &'a SchemaFragment,
        /// Adapter metadata keyed by effective wire name.
        property_metadata: &'a BTreeMap<String, crate::adapters::AdapterProperty>,
    },
    /// Route fragment with handler evidence and referenced-schema derives.
    Route {
        /// The verified route fragment.
        route: &'a RouteFragment,
        /// Status evidence read from the handler source, when readable.
        status_evidence: Option<&'a StatusEvidence>,
        /// Derive shapes of referenced schemas, keyed by schema name.
        derives: &'a BTreeMap<String, DeriveShape>,
    },
}

/// Run every semantic check that applies to one fragment.
#[must_use]
pub fn check_fragment(input: FragmentCheckInput<'_>) -> Vec<SemanticFinding> {
    let mut findings = match input {
        FragmentCheckInput::Schema {
            schema,
            property_metadata,
        } => {
            let mut findings = derive_nullability_findings(schema, property_metadata);
            findings.extend(derive_rename_findings(schema, property_metadata));
            findings
        }
        FragmentCheckInput::Route {
            route,
            status_evidence,
            derives,
        } => {
            let mut findings = status_evidence
                .map(|evidence| derive_status_findings(route, evidence))
                .unwrap_or_default();
            findings.extend(derive_swap_findings(route, derives));
            findings
        }
    };
    normalize_semantic_findings(&mut findings);
    findings
}

/// Canonical pointers of every drafted property/field/header whose
/// [`PropertyDraft::nullable`] is set, so assembly can emit JSON Schema
/// 2020-12 type arrays.
#[must_use]
pub fn collect_nullable_pointers(
    schemas: &[SchemaFragment],
    routes: &[RouteFragment],
) -> BTreeSet<String> {
    let mut pointers = BTreeSet::new();
    for schema in schemas {
        collect_property_nullables(
            &schema_pointer(&schema.name),
            &schema.properties,
            &mut pointers,
        );
    }
    for route in routes {
        let base = route_fragment_pointer(route);
        if let Some(body) = &route.request_body {
            let pointer = append_token(&base, "requestBody");
            collect_property_nullables(&pointer, &body.properties, &mut pointers);
        }
        for (status, response) in &route.responses {
            let pointer = append_token(&append_token(&base, "responses"), status);
            collect_property_nullables(&pointer, &response.properties, &mut pointers);
            let headers = append_token(&pointer, "headers");
            for (name, header) in &response.headers {
                collect_single_nullables(&append_token(&headers, name), header, &mut pointers);
            }
        }
    }
    pointers
}

fn collect_property_nullables(
    pointer: &str,
    properties: &BTreeMap<String, PropertyDraft>,
    pointers: &mut BTreeSet<String>,
) {
    let props_pointer = append_token(pointer, "properties");
    for (name, property) in properties {
        collect_single_nullables(&append_token(&props_pointer, name), property, pointers);
    }
}

fn collect_single_nullables(
    pointer: &str,
    property: &PropertyDraft,
    pointers: &mut BTreeSet<String>,
) {
    if property.nullable {
        pointers.insert(pointer.to_owned());
    }
    collect_property_nullables(pointer, &property.properties, pointers);
    if let Some(items) = &property.items {
        collect_single_nullables(&append_token(pointer, "items"), items, pointers);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fragment::{Citation, SchemaType};

    fn citation() -> Citation {
        Citation {
            file: "src/lib.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "pub seed: u64,".to_owned(),
        }
    }

    fn property(nullable: bool) -> PropertyDraft {
        PropertyDraft {
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: true,
            nullable,
            citation: citation(),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        }
    }

    fn finding(kind: SemanticCheckKind, pointer: &str) -> SemanticFinding {
        SemanticFinding::new(
            kind,
            Confidence::Error,
            "schema:S",
            "S",
            pointer.to_owned(),
            "requestField",
            "detail".to_owned(),
        )
    }

    #[test]
    fn kind_codes_are_kebab_case_and_roundtrip() {
        for kind in SemanticCheckKind::ALL {
            let code = kind.as_str();
            assert!(code.chars().all(|ch| ch.is_ascii_lowercase() || ch == '-'));
            let json = serde_json::to_string(&kind).expect("serialize kind");
            assert_eq!(json, format!("\"{code}\""));
            let decoded: SemanticCheckKind = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(decoded, kind);
        }
    }

    #[test]
    fn report_groups_by_kind_and_task_and_bounds_examples() {
        let findings: Vec<SemanticFinding> = (0..MAX_SEMANTIC_FINDING_EXAMPLES + 3)
            .map(|index| {
                finding(
                    if index % 2 == 0 {
                        SemanticCheckKind::RenameMismatch
                    } else {
                        SemanticCheckKind::NullabilityMismatch
                    },
                    &format!("/components/schemas/S/properties/p{index:03}"),
                )
            })
            .collect();
        let report = SemanticFindingReport::from_findings(findings);
        assert_eq!(report.total, MAX_SEMANTIC_FINDING_EXAMPLES + 3);
        assert_eq!(report.examples.len(), MAX_SEMANTIC_FINDING_EXAMPLES);
        assert_eq!(
            report.by_kind.get(FINDING_RENAME_MISMATCH).copied(),
            Some(27)
        );
        assert_eq!(
            report.by_kind.get(FINDING_NULLABILITY_MISMATCH).copied(),
            Some(26)
        );
        assert_eq!(report.by_task.get("schema:S").copied(), Some(53));
    }

    #[test]
    fn normalization_is_deterministic_and_deduplicates() {
        let mut first = vec![
            finding(SemanticCheckKind::StatusCodeMismatch, "/b"),
            finding(SemanticCheckKind::NullabilityMismatch, "/a"),
            finding(SemanticCheckKind::StatusCodeMismatch, "/b"),
        ];
        let mut second = first.clone();
        normalize_semantic_findings(&mut first);
        normalize_semantic_findings(&mut second);
        assert_eq!(first, second);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].kind, SemanticCheckKind::NullabilityMismatch);
    }

    #[test]
    fn nullable_pointers_cover_schema_nested_and_items() {
        let schema = SchemaFragment {
            task_id: "schema:S".to_owned(),
            name: "S".to_owned(),
            source_kind: crate::core::citation::SourceKind::DeterministicStatic,
            citation: citation(),
            description: None,
            properties: BTreeMap::from([
                ("plain".to_owned(), property(false)),
                (
                    "maybe".to_owned(),
                    PropertyDraft {
                        properties: BTreeMap::from([("inner".to_owned(), property(true))]),
                        ..property(true)
                    },
                ),
                (
                    "list".to_owned(),
                    PropertyDraft {
                        schema_type: SchemaType::Array,
                        format: None,
                        schema_ref: None,
                        items: Some(Box::new(property(true))),
                        ..property(false)
                    },
                ),
            ]),
        };
        let pointers = collect_nullable_pointers(&[schema], &[]);
        assert!(pointers.contains("/components/schemas/S/properties/maybe"));
        assert!(pointers.contains("/components/schemas/S/properties/maybe/properties/inner"));
        assert!(pointers.contains("/components/schemas/S/properties/list/items"));
        assert!(!pointers.contains("/components/schemas/S/properties/plain"));
    }
}
