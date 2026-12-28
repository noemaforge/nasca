use super::super::*;
use super::*;

#[test]
fn tuple_and_unit_structs_are_discovered() {
    let source = r#"#[derive(Serialize)]
pub struct NewtypeId(pub String);

#[derive(Serialize)]
pub struct Pair(u32, String);

#[derive(Serialize)]
pub struct Marker;

#[derive(Serialize)]
#[serde(transparent)]
pub struct TransparentWrapper {
    pub inner: Inner,
}

#[derive(Serialize)]
#[serde(transparent)]
pub struct TransparentScalar {
    pub value: u64,
}

#[derive(Serialize)]
pub struct Inner {
    pub value: u32,
}
"#;
    let mut drafts = scan_source(source);

    // A newtype projects the inner type transparently: there is no
    // synthetic `0` object property, the shape is the inner scalar.
    let newtype = find_draft(&drafts, "NewtypeId");
    assert!(newtype.properties.is_empty());
    assert_eq!(
        newtype.shape,
        SchemaShape::Scalar(TypeInfo::new(SchemaType::String))
    );

    // Multi-field tuples are arrays and keep every element type.
    let pair = find_draft(&drafts, "Pair");
    let names: Vec<&str> = pair
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["0", "1"]);
    let SchemaShape::Array(types) = &pair.shape else {
        panic!("multi-field tuple must be an array: {:?}", pair.shape);
    };
    assert_eq!(types.len(), 2);
    assert_eq!(types[0].schema_type, SchemaType::Integer);
    assert_eq!(types[1].schema_type, SchemaType::String);

    assert!(find_draft(&drafts, "Marker").properties.is_empty());

    // #[serde(transparent)] follows the single field: a named inner type
    // is expanded in the flatten resolution pass, a scalar yields no
    // object properties.
    let wrapper = find_draft(&drafts, "TransparentWrapper");
    assert_eq!(wrapper.shape, SchemaShape::Reference("Inner".to_owned()));
    let scalar = find_draft(&drafts, "TransparentScalar");
    assert!(scalar.properties.is_empty());
    assert!(matches!(scalar.shape, SchemaShape::Scalar(_)));

    resolve_flattened(&mut drafts);
    let wrapper = find_draft(&drafts, "TransparentWrapper");
    let names: Vec<&str> = wrapper
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["value"]);
}

#[test]
fn raw_identifiers_are_unwrapped() {
    let source = r#"#[derive(Serialize)]
pub struct RawIdent {
    pub r#type: String,
    #[serde(rename = "match")]
    pub r#match: bool,
}
"#;
    let drafts = scan_source(source);
    let schema = find_draft(&drafts, "RawIdent");
    let names: Vec<&str> = schema
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["type", "match"]);
    assert_eq!(
        find_property(schema, "type").schema_type,
        SchemaType::String
    );
    assert_eq!(
        find_property(schema, "match").schema_type,
        SchemaType::Boolean
    );
}

#[test]
fn type_mapping_handles_references_wrappers_and_collections() {
    for (text, expected, item) in [
        ("&'a str", SchemaType::String, None),
        ("Option<&'a str>", SchemaType::String, None),
        (
            "Vec<Option<u64>>",
            SchemaType::Array,
            Some(SchemaType::Integer),
        ),
        ("[u8; 32]", SchemaType::Array, Some(SchemaType::Integer)),
        ("Box<HashMap<String, Value>>", SchemaType::Object, None),
        (
            "(u32, String)",
            SchemaType::Array,
            Some(SchemaType::Integer),
        ),
        ("fn(u32) -> Result<u8, E>", SchemaType::Object, None),
        ("serde_json::Value", SchemaType::Object, None),
        ("PhantomData<u8>", SchemaType::Null, None),
        ("Cow<'a, str>", SchemaType::String, None),
        ("Cow<'a, HashMap<String, u8>>", SchemaType::Object, None),
        ("DateTime<Utc>", SchemaType::String, None),
        ("chrono::NaiveDateTime", SchemaType::String, None),
        ("std::time::Duration", SchemaType::Object, None),
    ] {
        let ty = parse_type(text);
        assert_eq!(ty.schema_type, expected, "{text}");
        assert_eq!(ty.first_item().map(|item| item.schema_type), item, "{text}");
    }
    assert!(parse_type("Option<u8>").optional);
    assert!(!parse_type("u8").optional);
    // Tuple element types are all retained in the internal model even
    // though the shared-schema contract records only the first one.
    let tuple = parse_type("(u8, String, bool)");
    assert_eq!(tuple.items.len(), 3);
    assert_eq!(tuple.items[0].schema_type, SchemaType::Integer);
    assert_eq!(tuple.items[1].schema_type, SchemaType::String);
    assert_eq!(tuple.items[2].schema_type, SchemaType::Boolean);
}

#[test]
fn serde_default_skip_and_flatten_attributes_are_honored() {
    let source = r#"#[derive(Serialize)]
#[serde(default)]
pub struct Defaulted {
    pub id: String,
    #[serde(skip)]
    pub hidden: String,
    #[serde(flatten)]
    pub extra: Extra,
    #[serde(flatten)]
    pub raw: serde_json::Value,
    #[serde(flatten)]
    pub map: HashMap<String, u8>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Serialize)]
pub struct Extra {
    pub value: u32,
}
"#;
    let mut drafts = scan_source(source);
    resolve_flattened(&mut drafts);
    let defaulted = find_draft(&drafts, "Defaulted");
    let names: Vec<&str> = defaulted
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    // `extra` is a discovered serde schema, so its `value` property is
    // inlined with its own span. `serde_json::Value` and `HashMap` are
    // external shapes with no named fields to inline: they are dropped.
    assert_eq!(names, ["id", "note", "value"]);
    assert!(!find_property(defaulted, "id").required);
    assert!(!find_property(defaulted, "note").required);
    assert_eq!(
        find_property(defaulted, "value").citation.file,
        "src/domain.rs"
    );
}

#[test]
fn nested_flatten_expands_transitively_and_stops_at_cycles() {
    let source = r#"#[derive(Serialize)]
pub struct Root {
    pub id: String,
    #[serde(flatten)]
    pub a: A,
}

#[derive(Serialize)]
pub struct A {
    pub a: u8,
    #[serde(flatten)]
    pub b: B,
}

#[derive(Serialize)]
pub struct B {
    pub b: u8,
    #[serde(flatten)]
    pub back: Root,
}
"#;
    let mut drafts = scan_source(source);
    resolve_flattened(&mut drafts);
    let root = find_draft(&drafts, "Root");
    let names: Vec<&str> = root
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["id", "a", "b"]);
}

#[test]
fn flatten_cycles_do_not_poison_memoized_resolutions() {
    let source = r#"#[derive(Serialize)]
pub struct A {
    #[serde(flatten)]
    pub b: B,
    #[serde(flatten)]
    pub c: C,
}

#[derive(Serialize)]
pub struct B {
    #[serde(flatten)]
    pub a: A,
}

#[derive(Serialize)]
pub struct C {
    pub c: u8,
}
"#;
    let mut drafts = scan_source(source);
    resolve_flattened(&mut drafts);
    // B is first resolved while A is on the visiting stack; that
    // cycle-truncated result must not be memoized, because B can still
    // reach C through A.
    let b = find_draft(&drafts, "B");
    assert!(
        b.properties.iter().any(|property| property.name == "c"),
        "B must keep C's properties through the cycle: {:?}",
        b.properties
    );
    let a = find_draft(&drafts, "A");
    assert!(a.properties.iter().any(|property| property.name == "c"));
}

#[test]
fn macro_invocation_templates_do_not_create_phantom_schemas() {
    let source = r#"#[derive(Serialize)]
pub struct Real {
    pub id: String,
}

quote! {
    #[derive(Serialize)]
    pub struct PhantomFromQuote {
        pub id: String,
    }
}

json!({
    "derive": "Serialize",
    "struct": "PhantomFromJson",
});

macro_rules! template {
    () => {
        #[derive(Serialize)]
        pub struct PhantomFromTemplate;
    };
}
"#;
    let drafts = scan_source(source);
    let names: Vec<&str> = drafts.iter().map(|draft| draft.name.as_str()).collect();
    assert_eq!(names, ["Real"]);
}

#[test]
fn long_attribute_blocks_keep_the_field_identifier_in_span() {
    let mut source = String::from("#[derive(Serialize)]\npub struct ManyAttrs {\n");
    for index in 0..18 {
        source.push_str(&format!("    #[serde(alias = \"alias_{index}\")]\n"));
    }
    source.push_str("    pub id: String,\n}\n");
    let (_dir, repo) = write_repo(&[("src/domain.rs", &source)]);
    let discovery = discover(&repo, &[]);
    let schema = find_schema(&discovery, "ManyAttrs");
    let citation = &schema.property_spans["id"];
    assert_citation_matches(&repo, citation);
    assert!(citation.snippet.contains("pub id: String"), "{citation:?}");
    // The attribute block cannot fit under the 16-line cap, so the
    // window starts later but still contains the field line.
    assert!(citation.start_line > 1, "{citation:?}");
}

#[test]
fn directional_serde_rename_forms_pick_serialize() {
    let source = r#"#[derive(Serialize)]
pub struct Directional {
    #[serde(rename(serialize = "ser_name", deserialize = "de_name"))]
    pub value: String,
    #[serde(rename(deserialize = "only_de"))]
    pub other: String,
}

#[derive(Serialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "snake_case"))]
pub struct DirectionalAll {
    pub run_id: String,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all_fields(serialize = "camelCase", deserialize = "snake_case"))]
pub enum DirectionalFields {
    Variant { run_id: String },
}
"#;
    let drafts = scan_source(source);
    let directional = find_draft(&drafts, "Directional");
    let names: Vec<&str> = directional
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    // `serialize` wins when both directions are present; a
    // deserialize-only spelling is still used.
    assert_eq!(names, ["ser_name", "only_de"]);
    let all = find_draft(&drafts, "DirectionalAll");
    assert_eq!(all.properties[0].name, "runId");
    let fields = find_draft(&drafts, "DirectionalFields");
    assert_eq!(
        find_property(fields, "runId").schema_type,
        SchemaType::String
    );
}

#[test]
fn cfg_attr_derive_and_multiline_field_types_are_discovered() {
    let source = r#"#[cfg_attr(feature = "schema", derive(Serialize))]
pub struct Conditional {
    pub id: String,
}

#[derive(Serialize)]
pub struct MultilineField {
    pub payload: Option<
        HashMap<
            String,
            Vec<u8>,
        >,
    >,
}
"#;
    let drafts = scan_source(source);
    let names: Vec<&str> = drafts.iter().map(|draft| draft.name.as_str()).collect();
    assert_eq!(names, ["Conditional", "MultilineField"]);
    let multiline = find_draft(&drafts, "MultilineField");
    let payload = find_property(multiline, "payload");
    assert_eq!(payload.schema_type, SchemaType::Object);
    assert!(payload.citation.end_line > payload.citation.start_line);
}

#[test]
fn cfg_attr_wrapped_serde_options_are_parsed() {
    let source = r#"#[derive(Serialize)]
#[cfg_attr(feature = "schema", serde(rename_all = "camelCase"))]
pub struct CfgSerde {
    #[cfg_attr(feature = "schema", serde(rename = "identifier", default))]
    pub id: String,
    #[cfg_attr(
        feature = "schema",
        serde(skip_serializing_if = "String::is_empty"),
    )]
    pub note: String,
}
"#;
    let drafts = scan_source(source);
    let schema = find_draft(&drafts, "CfgSerde");
    let names: Vec<&str> = schema
        .properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(names, ["identifier", "note"]);
    assert!(!find_property(schema, "identifier").required);
    assert!(!find_property(schema, "note").required);
}

#[test]
fn item_defining_macros_are_scanned_transparently() {
    let source = r#"cfg_if! {
    if #[cfg(feature = "sim")] {
        #[derive(Serialize)]
        pub struct FromCfgIf {
            pub id: String,
        }
    } else {
        #[derive(Serialize)]
        pub struct ElseCfgIf {
            pub other: u8,
        }
    }
}

pin_project! {
    #[derive(Serialize)]
    pub struct Pinned {
        #[pin]
        pub inner: String,
    }
}

quote! {
    #[derive(Serialize)]
    pub struct Phantom { pub id: String }
}
"#;
    let drafts = scan_source(source);
    let names: Vec<&str> = drafts.iter().map(|draft| draft.name.as_str()).collect();
    assert_eq!(names, ["FromCfgIf", "ElseCfgIf", "Pinned"]);
}
