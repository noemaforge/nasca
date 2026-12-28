//! End-to-end tests for issue #103: evidence dependencies beyond the directly
//! cited span.
//!
//! A citation proves a snippet at `file:line`, but a claim can also rest on
//! source outside that span (a referenced type definition, a handler helper, a
//! shared DTO, a `$ref` target). These tests submit fragments whose task
//! payload metadata names such dependencies, then change, move, or keep the
//! dependency source and check that re-verification/assembly requeues exactly
//! when the dependency no longer verifies.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use nasca::adapters::AdapterProperty;
use nasca::app::{
    App, FragmentEvidence, KeptElementRecord, SchemaIndexEntry, SchemaTaskInput, build_schema_task,
};
use nasca::core::fragment::{Citation, DraftFragment, PropertyDraft, SchemaFragment, SchemaType};
use nasca::io::store::TaskKind;

pub(super) fn citation(file: &str, start: u32, end: u32, snippet: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: start,
        end_line: end,
        snippet: snippet.to_owned(),
    }
}

pub(super) fn write_file(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, contents).expect("write fixture");
}

pub(super) const IDS_SOURCE: &str = "pub struct RunId {\n    pub value: String,\n}\n";
pub(super) const DOMAIN_SOURCE: &str =
    "pub struct RunSummary {\n    pub id: RunId,\n    pub seed: u64,\n}\n";

pub(super) fn run_id_citation() -> Citation {
    // Header-only on purpose: a field-only change must still be noticed
    // through the member span below (review L10).
    citation("src/ids.rs", 1, 1, "pub struct RunId {")
}

pub(super) fn run_id_value_citation() -> Citation {
    citation("src/ids.rs", 2, 2, "    pub value: String,")
}

pub(super) fn summary_citation() -> Citation {
    citation("src/domain.rs", 1, 1, "pub struct RunSummary {")
}

pub(super) fn id_property_citation() -> Citation {
    citation("src/domain.rs", 2, 2, "    pub id: RunId,")
}

pub(super) fn seed_property_citation() -> Citation {
    citation("src/domain.rs", 3, 3, "    pub seed: u64,")
}

pub(super) fn summary_fragment() -> SchemaFragment {
    SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: nasca::core::fragment::SourceKind::DeterministicStatic,
        citation: summary_citation(),
        description: None,
        properties: BTreeMap::from([
            (
                "id".to_owned(),
                PropertyDraft {
                    constraints: nasca::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Object,
                    format: None,
                    schema_ref: None,
                    required: true,
                    citation: id_property_citation(),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            ),
            (
                "seed".to_owned(),
                PropertyDraft {
                    constraints: nasca::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Integer,
                    format: None,
                    schema_ref: None,
                    required: true,
                    citation: seed_property_citation(),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            ),
        ]),
    }
}

/// Enqueue and submit the `RunSummary` schema whose `id` property references
/// `RunId`, returning the submission result.
pub(super) fn submit_summary_with_type_dependency(app: &mut App) -> nasca::app::SubmitResult {
    let index = vec![
        SchemaIndexEntry::new("RunId")
            .with_task_id("schema:RunId")
            .with_citation(run_id_citation())
            .with_property_citation("value", run_id_value_citation()),
    ];
    let input = SchemaTaskInput::new(
        "RunSummary",
        nasca::core::fragment::SourceKind::DeterministicStatic,
        summary_citation(),
    )
    .with_property_span("id", id_property_citation())
    .with_property_span("seed", seed_property_citation())
    .with_property_metadata(
        "id",
        AdapterProperty::new("id", "id", SchemaType::Object, true)
            .with_type_name(Some("RunId".to_owned()))
            .with_type_refs(["RunId".to_owned()]),
    )
    .with_property_metadata(
        "seed",
        AdapterProperty::new("seed", "seed", SchemaType::Integer, true),
    );
    let task = build_schema_task(&input, &index).expect("build schema task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue schema task");
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    app.submit_fragment(&batch.claim_id, &DraftFragment::Schema(summary_fragment()))
        .expect("submit schema")
}

pub(super) fn kept<'a>(evidence: &'a FragmentEvidence, pointer: &str) -> &'a KeptElementRecord {
    evidence
        .kept
        .iter()
        .find(|record| record.pointer == pointer)
        .unwrap_or_else(|| panic!("missing kept element {pointer}: {evidence:?}"))
}

pub(super) fn stored_evidence(app: &App, task_id: &str) -> FragmentEvidence {
    let row = app
        .store()
        .expect("store")
        .get_verified_fragment(task_id)
        .expect("get fragment")
        .unwrap_or_else(|| panic!("missing verified fragment {task_id}"));
    serde_json::from_str(&row.evidence_json).expect("parse evidence")
}
