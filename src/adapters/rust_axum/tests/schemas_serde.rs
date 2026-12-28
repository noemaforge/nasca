use super::super::*;
use super::*;
use crate::core::discovery::DiscoverySource;
use crate::core::fragment::SourceKind;

// ------------------------------------------------------------------
// Serde schema discovery.
// ------------------------------------------------------------------

#[test]
fn serde_struct_captures_typed_fields_renames_and_requiredness() {
    let source = r#"use std::collections::HashMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfile {
    pub id: String,
    pub seed: u64,
    pub ratio: f64,
    pub active: bool,
    pub tags: Vec<String>,
    pub scores: [u32; 3],
    pub counts: HashMap<String, u32>,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(default)]
    pub nickname: Option<String>,
    pub parent: Option<Box<AgentProfile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub genome: Genome,
}

#[derive(Debug, Serialize)]
pub struct Genome {
    pub species: String,
}
"#;
    let drafts = scan_source(source);
    let profile = find_draft(&drafts, "AgentProfile");
    assert_eq!(profile.properties.len(), 12);

    let id = find_property(profile, "id");
    assert_eq!(id.schema_type, SchemaType::String);
    assert!(id.required);

    assert_eq!(
        find_property(profile, "seed").schema_type,
        SchemaType::Integer
    );
    assert_eq!(
        find_property(profile, "ratio").schema_type,
        SchemaType::Number
    );
    assert_eq!(
        find_property(profile, "active").schema_type,
        SchemaType::Boolean
    );

    let tags = find_property(profile, "tags");
    assert_eq!(tags.schema_type, SchemaType::Array);
    assert_eq!(tags.item_type, Some(SchemaType::String));

    let scores = find_property(profile, "scores");
    assert_eq!(scores.schema_type, SchemaType::Array);
    assert_eq!(scores.item_type, Some(SchemaType::Integer));

    assert_eq!(
        find_property(profile, "counts").schema_type,
        SchemaType::Object
    );

    // `#[serde(rename)]` replaces the Rust field name.
    let display = find_property(profile, "displayName");
    assert_eq!(display.schema_type, SchemaType::String);
    assert!(
        profile
            .properties
            .iter()
            .all(|property| property.name != "display_name")
    );

    // Option and `#[serde(default)]` are not required.
    assert!(!find_property(profile, "nickname").required);
    // Option also allows null on the wire, unless a skip omits it.
    assert_eq!(find_property(profile, "nickname").nullable, Some(true));
    assert_eq!(find_property(profile, "id").nullable, Some(false));
    // `Option<Box<AgentProfile>>` unwraps to the custom type.
    let parent = find_property(profile, "parent");
    assert!(!parent.required);
    assert_eq!(parent.schema_type, SchemaType::Object);
    assert_eq!(parent.type_name.as_deref(), Some("AgentProfile"));
    // `skip_serializing_if` may omit the property from the wire form.
    assert!(!find_property(profile, "note").required);
    assert_eq!(
        find_property(profile, "note").nullable,
        Some(false),
        "a skipped Option is omitted, not serialized as null"
    );
    // Custom struct types map to object with a `$ref`-like type name.
    let genome = find_property(profile, "genome");
    assert_eq!(genome.schema_type, SchemaType::Object);
    assert_eq!(genome.type_name.as_deref(), Some("Genome"));
}

#[test]
fn serde_rename_all_rules_and_explicit_renames_apply_to_property_names() {
    let source = r#"#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Camel { pub run_id: String, pub http_status_code: u16 }

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Pascal { pub run_id: String }

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct Kebab { pub run_id: String }

#[derive(Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub struct Screaming { pub run_id: String }

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub struct Snake { pub runID: String }

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub struct LowerField { pub run_id: String }

#[derive(Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub struct UpperField { pub run_id: String }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CamelUpperField { pub runID: String }

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub enum HttpPascal { HTTPStatus }

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HttpSnake { HTTPStatus }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HttpCamel { HTTPStatus }

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HttpLower { HTTPStatus }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplicitWins {
    #[serde(rename = "explicit_name")]
    pub run_id: String,
}
"#;
    let drafts = scan_source(source);
    let names = |schema: &str| -> Vec<String> {
        let draft = find_draft(&drafts, schema);
        let values = draft.enum_values.iter().map(|member| match &member.value {
            EnumValue::Text(value) => value.clone(),
            EnumValue::Number(value) => value.to_string(),
        });
        let properties = draft
            .properties
            .iter()
            .map(|property| property.name.clone());
        properties.chain(values).collect()
    };
    assert_eq!(names("Camel"), ["runId", "httpStatusCode"]);
    assert_eq!(names("Pascal"), ["RunId"]);
    assert_eq!(names("Kebab"), ["run-id"]);
    assert_eq!(names("Screaming"), ["RUN_ID"]);
    // serde's field rules assume snake_case input: snake_case and
    // lowercase leave the name untouched, UPPERCASE keeps underscores.
    assert_eq!(names("Snake"), ["runID"]);
    assert_eq!(names("LowerField"), ["run_id"]);
    assert_eq!(names("UpperField"), ["RUN_ID"]);
    assert_eq!(names("CamelUpperField"), ["runID"]);
    // serde's variant rules assume PascalCase input: PascalCase keeps the
    // name, snake_case splits every uppercase character.
    assert_eq!(names("HttpPascal"), ["HTTPStatus"]);
    assert_eq!(names("HttpSnake"), ["h_t_t_p_status"]);
    assert_eq!(names("HttpCamel"), ["hTTPStatus"]);
    assert_eq!(names("HttpLower"), ["httpstatus"]);
    assert_eq!(names("ExplicitWins"), ["explicit_name"]);
}

#[test]
fn adapter_schema_surfaces_property_metadata_for_rename_all_flatten_and_enums() {
    let source = r#"use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    #[serde(rename = "explicitName")]
    pub display_name: String,
    pub tags: Vec<String>,
    #[serde(flatten)]
    pub base: BaseInfo,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseInfo {
    pub base_id: u64,
    pub optional_note: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    InProgress,
    #[serde(rename = "done")]
    Finished,
}
"#;
    let (_dir, repo) = write_repo(&[("src/domain.rs", source)]);
    let discovery = discover(&repo, &[]);
    let summary = find_schema(&discovery, "RunSummary");

    // Spans and metadata are keyed by the effective wire name.
    assert!(summary.property_spans.contains_key("runId"));
    assert!(!summary.property_spans.contains_key("run_id"));
    let run_id = &summary.property_metadata["runId"];
    assert_eq!(
        run_id,
        &AdapterProperty::new("run_id", "runId", SchemaType::String, true).with_nullable(false)
    );
    assert_eq!(run_id.rust_name, "run_id");
    assert_eq!(run_id.wire_name, "runId");
    assert_eq!(run_id.schema_type, SchemaType::String);
    assert!(run_id.required);
    assert_eq!(run_id.item_type, None);
    assert_eq!(run_id.type_name, None);

    // An explicit field rename wins over rename_all but still remembers
    // the Rust declaration identifier.
    assert!(!summary.property_metadata.contains_key("displayName"));
    let explicit = &summary.property_metadata["explicitName"];
    assert_eq!(explicit.rust_name, "display_name");
    assert_eq!(explicit.wire_name, "explicitName");
    assert_eq!(explicit.schema_type, SchemaType::String);
    assert!(explicit.required);

    let tags = &summary.property_metadata["tags"];
    assert_eq!(tags.rust_name, "tags");
    assert_eq!(tags.schema_type, SchemaType::Array);
    assert_eq!(tags.item_type, Some(SchemaType::String));
    assert!(tags.required);

    // Same-file `#[serde(flatten)]` properties are inlined with their own
    // metadata and citations, including the target's rename_all rule.
    assert!(!summary.property_metadata.contains_key("base"));
    let base_id = &summary.property_metadata["baseId"];
    assert_eq!(base_id.rust_name, "base_id");
    assert_eq!(base_id.wire_name, "baseId");
    assert_eq!(base_id.schema_type, SchemaType::Integer);
    assert!(base_id.required);
    assert!(
        summary.property_spans["baseId"]
            .snippet
            .contains("pub base_id: u64")
    );
    let optional_note = &summary.property_metadata["optionalNote"];
    assert_eq!(optional_note.rust_name, "optional_note");
    assert_eq!(optional_note.schema_type, SchemaType::String);
    assert!(!optional_note.required);

    // The variants of an enum are values, not properties.
    let state = find_schema(&discovery, "RunState");
    assert!(state.property_metadata.is_empty() && state.property_spans.is_empty());
    let member = |name: &str| {
        let member = state.enum_values.iter().find(|member| member.name == name);
        member.expect("member").value.to_string()
    };
    assert_eq!(member("InProgress"), "\"in_progress\"");
    assert_eq!(member("Finished"), "\"done\"");
}

#[test]
fn serde_enums_project_unit_tagged_and_untagged_variants() {
    let source = r#"#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Pending,
    Running,
    #[serde(rename = "finished")]
    Done,
    #[serde(skip)]
    Hidden,
}

#[derive(Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "camelCase")]
pub enum TurnOpWire {
    Move { dx: i32, dy: i32 },
    Speak(String),
    End,
}

#[derive(Serialize)]
#[serde(tag = "kind")]
pub enum InternallyTagged {
    Started { at: u64 },
    Stopped,
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum Untagged {
    Text(String),
    Count(u64),
}
"#;
    let drafts = scan_source(source);

    let status = find_draft(&drafts, "RunStatus");
    let values: Vec<String> = status
        .enum_values
        .iter()
        .map(|member| member.value.to_string())
        .collect();
    assert_eq!(values, ["\"pending\"", "\"running\"", "\"finished\""]);
    assert!(status.properties.is_empty());

    let turn = find_draft(&drafts, "TurnOpWire");
    let tag = find_property(turn, "type");
    assert!(tag.required);
    assert_eq!(tag.schema_type, SchemaType::String);
    let payload = find_property(turn, "payload");
    assert!(!payload.required);
    assert_eq!(payload.schema_type, SchemaType::Object);
    // Tagged enums do not invent variant-key properties: the wire shape is
    // `{ type, payload }` and the variant name is a tag value.
    let names: Vec<&str> = turn
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["type", "payload"]);

    let internal = find_draft(&drafts, "InternallyTagged");
    assert!(find_property(internal, "kind").required);
    let at = find_property(internal, "at");
    assert_eq!(at.schema_type, SchemaType::Integer);
    // Variant fields are tag-conditional, so they can never be required.
    assert!(!at.required);
    assert!(!find_property(internal, "at").flattened);
    assert!(
        !internal
            .properties
            .iter()
            .any(|property| property.name == "Started"),
        "internally tagged enums must not invent a variant-key property"
    );

    let untagged = find_draft(&drafts, "Untagged");
    let names: Vec<&str> = untagged
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["Text", "Count"]);
    assert_eq!(
        find_property(untagged, "Text").schema_type,
        SchemaType::String
    );
    assert_eq!(
        find_property(untagged, "Count").schema_type,
        SchemaType::Integer
    );
}

#[test]
fn tagged_enum_variant_fields_are_conditional_and_never_required() {
    let source = r#"#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestionInput {
    Question { prompt: String, options: Vec<String> },
    Answer { prompt: String, response: String },
    Skip,
}
"#;
    let drafts = scan_source(source);
    let question = find_draft(&drafts, "QuestionInput");
    let names: Vec<&str> = question
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    // The tag is the only real discriminator; variant names are tag
    // values, not properties.
    assert_eq!(names, ["kind", "prompt", "options", "response"]);
    assert!(find_property(question, "kind").required);
    assert_eq!(
        find_property(question, "kind").schema_type,
        SchemaType::String
    );
    for name in ["prompt", "options", "response"] {
        let property = find_property(question, name);
        assert!(
            !property.required,
            "{name} belongs to one tag value and must not be required"
        );
        assert!(property.conditional, "{name} must be conditional");
    }
    // A field shared by two variants is projected once.
    assert_eq!(
        question
            .properties
            .iter()
            .filter(|property| property.name == "prompt")
            .count(),
        1
    );
    assert_eq!(
        find_property(question, "options").item_type,
        Some(SchemaType::String)
    );
}

#[test]
fn adjacent_tag_content_unions_variant_payload_refs() {
    let source = r#"#[derive(Serialize)]
pub struct Motion {
    pub dx: i32,
}

#[derive(Serialize)]
#[serde(tag = "type", content = "data")]
pub enum TurnOp {
    Move(Motion),
    End,
}
"#;
    let drafts = scan_source(source);
    let turn = find_draft(&drafts, "TurnOp");
    let names: Vec<&str> = turn
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["type", "data"]);
    assert!(find_property(turn, "type").required);
    let data = find_property(turn, "data");
    assert!(!data.required);
    assert_eq!(data.schema_type, SchemaType::Object);
    // The content shape depends on the tag: every payload type it can be
    // is recorded for reachability.
    assert!(
        data.type_refs.iter().any(|name| name == "Motion"),
        "{:?}",
        data.type_refs
    );
}

#[test]
fn externally_tagged_enum_keeps_variant_keys_for_payloads() {
    let source = r#"#[derive(Serialize)]
pub enum Shape {
    Circle { radius: f64 },
    Named(Label),
    Empty,
}
"#;
    let drafts = scan_source(source);
    let shape = find_draft(&drafts, "Shape");
    let names: Vec<&str> = shape
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["Circle", "Named", "Empty"]);
    assert_eq!(
        find_property(shape, "Circle").schema_type,
        SchemaType::Object
    );
    assert_eq!(
        find_property(shape, "Named").type_name.as_deref(),
        Some("Label")
    );
    assert_eq!(
        find_property(shape, "Empty").schema_type,
        SchemaType::String
    );
}

#[test]
fn internally_tagged_newtype_payload_is_flattened_and_conditional() {
    let source = r#"#[derive(Serialize)]
pub struct Inner {
    pub id: u64,
    pub note: String,
}

#[derive(Serialize)]
#[serde(tag = "kind")]
pub enum Wrapped {
    Payload(Inner),
    Empty,
}
"#;
    let (_dir, repo) = write_repo(&[("src/domain.rs", source)]);
    let discovery = discover(&repo, &[]);
    let wrapped = find_schema(&discovery, "Wrapped");
    assert!(wrapped.property_metadata["kind"].required);
    // serde inlines the payload's fields next to the tag.
    let id = &wrapped.property_metadata["id"];
    assert_eq!(id.schema_type, SchemaType::Integer);
    assert!(
        !id.required,
        "tag-conditional payload field must be optional"
    );
    let note = &wrapped.property_metadata["note"];
    assert_eq!(note.schema_type, SchemaType::String);
    assert!(!note.required);
    assert!(!wrapped.property_metadata.contains_key("Payload"));
}

#[test]
fn optional_newtype_variant_records_nullability() {
    let source = r#"#[derive(Serialize)]
pub enum Reply {
    Missing(Option<String>),
    Present(String),
    Nothing,
}
"#;
    let drafts = scan_source(source);
    let reply = find_draft(&drafts, "Reply");
    assert_eq!(find_property(reply, "Missing").nullable, Some(true));
    assert_eq!(find_property(reply, "Present").nullable, Some(false));
    assert_eq!(find_property(reply, "Nothing").nullable, None);
}

#[test]
fn multiline_derive_and_commented_serde_attributes_are_parsed() {
    let source = r#"#[derive(
    Debug, // derive debug
    Clone,
    /* serde */ Serialize,
)]
#[serde(
    rename_all = "camelCase", // container rule
)]
pub struct MultilineAttrs {
    #[serde(
        rename = "identifier", // explicit
    )]
    pub id: String,
    #[serde(default)] // defaulted
    pub count: u32,
}

#[derive(Debug)]
pub struct NotSerde {
    pub ignored: String,
}
"#;
    let drafts = scan_source(source);
    assert_eq!(drafts.len(), 1);
    let schema = find_draft(&drafts, "MultilineAttrs");
    let names: Vec<&str> = schema
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["identifier", "count"]);
    assert!(!find_property(schema, "count").required);
}

#[test]
fn only_serde_derived_types_are_discovered() {
    let source = r###"#[derive(Debug, Clone)]
pub struct Plain {
    pub id: String,
}

#[derive(Deserialize)]
pub struct Incoming {
    pub id: String,
}

#[derive(serde::Serialize)]
pub struct Outgoing {
    pub id: String,
}

#[derive(Default)]
pub struct Marker;

#[derive(Serialize)]
#[serde(rename = "RenamedContainer")]
pub struct Original {
    pub id: String,
}

// #[derive(Serialize)]
// pub struct Commented;

const SNIPPET: &str = "#[derive(Serialize)] pub struct InString { pub id: String }";
const RAW: &str = r##"#[derive(Serialize)] pub struct InRawString { pub id: String }"##;
"###;
    let drafts = scan_source(source);
    let names: Vec<&str> = drafts.iter().map(|draft| draft.name.as_str()).collect();
    assert_eq!(names, ["Incoming", "Outgoing", "Original"]);
}

#[test]
fn schema_discovery_respects_includes_and_skips_non_source_dirs() {
    let api_source = r#"#[derive(Serialize)]
pub struct Shared {
    pub id: String,
}
"#;
    let web_source = r#"#[derive(Serialize)]
pub struct Shared {
    pub id: String,
}

#[derive(Serialize)]
pub struct WebOnly {
    pub id: String,
}
"#;
    let (_dir, repo) = write_repo(&[
        ("src/api/domain.rs", api_source),
        ("src/web/domain.rs", web_source),
        ("target/generated.rs", api_source),
        ("vendor/crate/domain.rs", api_source),
        ("node_modules/pkg/domain.rs", api_source),
        (".hidden/domain.rs", api_source),
    ]);

    let all = discover(&repo, &[]);
    let names: Vec<&str> = all
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    assert_eq!(names, ["Shared", "WebOnly"]);
    // Duplicate names keep the first deterministic file's claim.
    assert_eq!(
        find_schema(&all, "Shared").declaration_span.file,
        "src/api/domain.rs"
    );

    let api_only = discover(&repo, &[GlobPattern::new("src/api/**")]);
    let names: Vec<&str> = api_only
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect();
    assert_eq!(names, ["Shared"]);

    let none = discover(&repo, &[GlobPattern::new("crates/**/*.rs")]);
    assert!(none.schemas.is_empty());
}

#[test]
fn schema_citations_are_exact_and_within_span_cap() {
    let mut source = String::from(
        "#[derive(\n    Debug,\n    Clone,\n    Serialize,\n)]\npub struct LongStruct {\n",
    );
    for index in 0..40 {
        source.push_str(&format!("    pub field_{index}: String,\n"));
    }
    source.push_str("}\n");
    let (_dir, repo) = write_repo(&[("src/domain.rs", &source)]);
    let discovery = discover(&repo, &[]);
    let schema = find_schema(&discovery, "LongStruct");
    assert_citation_matches(&repo, &schema.declaration_span);
    assert!(schema.declaration_span.snippet.contains("LongStruct"));
    assert_eq!(schema.property_spans.len(), 40);
    for citation in schema.property_spans.values() {
        assert_citation_matches(&repo, citation);
    }
    assert_eq!(schema.discovery_source, DiscoverySource::AdapterStatic);
    assert_eq!(schema.source_kind, SourceKind::DeterministicStatic);
}
