//! Regression tests for issue #151: Go struct schema field extraction.
//!
//! Three defects found by the full-source sagabreaker ingest:
//!
//! 1. Multi-name field declarations (`Slots, PerMinute int`) only emitted the
//!    first name.
//! 2. Unexported struct fields were emitted as JSON properties even though
//!    `encoding/json` never serializes them without an explicit tag.
//! 3. A field whose type is a nested anonymous struct (or pointer/slice of
//!    one) picked up the first nested field's `json` tag as its own wire name,
//!    hoisting nested names (`input_tokens`, `reason`, `type`) to the parent.

use crate::harness::write_repo;

use nasca::adapters::{AdapterSchema, FrameworkAdapter, GoAdapter};
use nasca::core::fragment::SchemaType;

fn discover_schema(files: &[(&str, &str)], name: &str) -> AdapterSchema {
    let (_dir, repo) = write_repo(files);
    let discovery = GoAdapter.discover(&repo, &[]).expect("discover");
    discovery
        .schemas
        .iter()
        .find(|schema| schema.name == name)
        .cloned()
        .unwrap_or_else(|| {
            let names: Vec<&str> = discovery
                .schemas
                .iter()
                .map(|schema| schema.name.as_str())
                .collect();
            panic!("missing schema {name}; found {names:?}")
        })
}

const MULTI_NAME_SOURCE: &str = r#"package models

type AdmissionConfig struct {
	Provider         string
	Slots, PerMinute int
	RateRetries      int
}

type Usage struct {
	Input, CachedInput, Output, Reasoning, Total int64
}
"#;

#[test]
fn multi_name_fields_emit_every_declared_property() {
    let config = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("models.go", MULTI_NAME_SOURCE),
        ],
        "AdmissionConfig",
    );
    let props = &config.property_metadata;
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    assert_eq!(names, ["PerMinute", "Provider", "RateRetries", "Slots"]);
    for name in ["Slots", "PerMinute"] {
        let property = &props[name];
        assert_eq!(property.rust_name, name);
        assert_eq!(property.wire_name, name);
        assert_eq!(property.schema_type, SchemaType::Integer);
        assert!(property.required);
        assert!(
            config.property_spans.contains_key(name),
            "missing property span for {name}: {:?}",
            config.property_spans
        );
    }

    let usage = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("models.go", MULTI_NAME_SOURCE),
        ],
        "Usage",
    );
    let names: Vec<&str> = usage.property_metadata.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        ["CachedInput", "Input", "Output", "Reasoning", "Total"]
    );
    for property in usage.property_metadata.values() {
        assert_eq!(property.schema_type, SchemaType::Integer);
    }
}

const UNEXPORTED_SOURCE: &str = r#"package analysis

type Admission struct {
	gate   string
	pace   int
	db     string
	client string
	rates  int
	limits int
	split  string
	input  string
	again  int
}

type Tagged struct {
	Secret  string `json:"secret"`
	token   string `json:"token,omitempty"`
	hidden  string
	Visible string `json:"visible"`
}
"#;

#[test]
fn unexported_fields_are_skipped_unless_json_tagged() {
    let admission = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("admission.go", UNEXPORTED_SOURCE),
        ],
        "Admission",
    );
    assert!(
        admission.property_metadata.is_empty(),
        "unexported fields must not become JSON properties: {:?}",
        admission.property_metadata
    );
    assert!(admission.property_spans.is_empty());

    let tagged = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("admission.go", UNEXPORTED_SOURCE),
        ],
        "Tagged",
    );
    let props = &tagged.property_metadata;
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    assert_eq!(names, ["secret", "token", "visible"]);
    assert_eq!(props["secret"].rust_name, "Secret");
    assert!(props["secret"].required);
    assert_eq!(props["token"].rust_name, "token");
    assert!(!props["token"].required);
    assert_eq!(props["visible"].rust_name, "Visible");
}

const NESTED_ANONYMOUS_SOURCE: &str = r#"package savant

type response struct {
	ID         string `json:"id"`
	Model      string `json:"model"`
	Incomplete *struct {
		Reason string `json:"reason"`
	} `json:"incomplete_details"`
	Usage *struct {
		Input        *int64 `json:"input_tokens"`
		Output       *int64 `json:"output_tokens"`
		InputDetails struct {
			Cached *int64 `json:"cached_tokens"`
		} `json:"input_tokens_details"`
	} `json:"usage"`
	Output []struct {
		Type string `json:"type"`
	} `json:"output"`
}
"#;

#[test]
fn nested_anonymous_struct_fields_stay_under_their_field() {
    let schema = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("response.go", NESTED_ANONYMOUS_SOURCE),
        ],
        "response",
    );
    let props = &schema.property_metadata;
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        ["id", "incomplete_details", "model", "output", "usage"],
        "nested anonymous struct fields must not be hoisted to the parent"
    );
    for hoisted in ["input_tokens", "reason", "type", "output_tokens"] {
        assert!(
            !props.contains_key(hoisted),
            "nested field {hoisted} leaked into parent: {props:?}"
        );
    }
    let incomplete = &props["incomplete_details"];
    assert_eq!(incomplete.rust_name, "Incomplete");
    assert_eq!(incomplete.schema_type, SchemaType::Object);
    assert_eq!(incomplete.nullable, Some(true));
    assert!(!incomplete.required);

    let usage = &props["usage"];
    assert_eq!(usage.rust_name, "Usage");
    assert_eq!(usage.schema_type, SchemaType::Object);
    assert_eq!(usage.nullable, Some(true));

    let output = &props["output"];
    assert_eq!(output.rust_name, "Output");
    assert_eq!(output.schema_type, SchemaType::Array);
    assert_eq!(output.item_type, Some(SchemaType::Object));
    assert!(output.required);
}

const EMBEDDED_SOURCE: &str = r#"package models

type Base struct {
	ID string `json:"id"`
}

type User struct {
	Base
	Name string `json:"name"`
}
"#;

#[test]
fn embedded_structs_still_inline() {
    let user = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("models.go", EMBEDDED_SOURCE),
        ],
        "User",
    );
    let names: Vec<&str> = user.property_metadata.keys().map(String::as_str).collect();
    assert_eq!(names, ["id", "name"]);
}

const UNTAGGED_NESTED_SOURCE: &str = r#"package models

type Envelope struct {
	ID    string `json:"id"`
	Usage struct {
		Input *int64 `json:"input_tokens"`
		N     int    `json:"n"`
	}
	Meta *struct {
		Note string `json:"note"`
	}
	Items []struct {
		Name string `json:"name"`
	}
}
"#;

#[test]
fn untagged_nested_anonymous_structs_keep_outer_field_name() {
    let schema = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("envelope.go", UNTAGGED_NESTED_SOURCE),
        ],
        "Envelope",
    );
    let props = &schema.property_metadata;
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    assert_eq!(names, ["Items", "Meta", "Usage", "id"]);
    for inner in ["input_tokens", "n", "note", "name"] {
        assert!(
            !props.contains_key(inner),
            "inner field {inner} leaked onto an untagged outer field: {props:?}"
        );
    }
    let usage = &props["Usage"];
    assert_eq!(usage.rust_name, "Usage");
    assert_eq!(usage.wire_name, "Usage");
    assert_eq!(usage.schema_type, SchemaType::Object);

    let meta = &props["Meta"];
    assert_eq!(meta.rust_name, "Meta");
    assert_eq!(meta.schema_type, SchemaType::Object);
    assert_eq!(meta.nullable, Some(true));

    let items = &props["Items"];
    assert_eq!(items.rust_name, "Items");
    assert_eq!(items.schema_type, SchemaType::Array);
    assert_eq!(items.item_type, Some(SchemaType::Object));
}

const UNTAGGED_INNER_SKIP_SOURCE: &str = r#"package models

type Envelope struct {
	Hidden struct {
		Ignored string `json:"-"`
	}
	Visible string `json:"visible"`
}
"#;

#[test]
fn inner_skip_tag_does_not_drop_untagged_outer_field() {
    let schema = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("envelope.go", UNTAGGED_INNER_SKIP_SOURCE),
        ],
        "Envelope",
    );
    let props = &schema.property_metadata;
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    assert_eq!(names, ["Hidden", "visible"]);
    assert_eq!(props["Hidden"].rust_name, "Hidden");
    assert_eq!(props["Hidden"].schema_type, SchemaType::Object);
    assert!(!props.contains_key("-"));
}

const MULTI_NAME_MIXED_SOURCE: &str = r#"package models

type SharedTag struct {
	A, B string `json:"x"`
}

type Mixed struct {
	Foo, bar int
}
"#;

#[test]
fn shared_tag_on_multi_name_field_is_last_wins() {
    let shared = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("mixed.go", MULTI_NAME_MIXED_SOURCE),
        ],
        "SharedTag",
    );
    let props = &shared.property_metadata;
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    assert_eq!(names, ["x"]);
    assert_eq!(props["x"].rust_name, "B");
    assert_eq!(props["x"].wire_name, "x");
    assert_eq!(props["x"].schema_type, SchemaType::String);
}

#[test]
fn mixed_exported_and_unexported_multi_name_line_emits_exported_only() {
    let mixed = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("mixed.go", MULTI_NAME_MIXED_SOURCE),
        ],
        "Mixed",
    );
    let props = &mixed.property_metadata;
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    assert_eq!(names, ["Foo"]);
    assert_eq!(props["Foo"].rust_name, "Foo");
    assert_eq!(props["Foo"].schema_type, SchemaType::Integer);
}

const NESTED_EDGE_SOURCE: &str = r#"package models

type Edge struct {
	A struct {
		// } not a closing brace
		/* { also not opening */
		B string `json:"b"`
	}
	C struct {
		D int `validate:"{}" json:"d"`
	} `validate:"{}" json:"c"`
	E struct{} `json:"e"`
	F *struct {
		G int `json:"g"`
	} `xml:"f"`
	H [3]struct {
		I string `json:"i"`
	} `json:"h"`
	J [2]string `json:"j"`
}
"#;

#[test]
fn nested_anonymous_edges_cover_arrays_non_json_tags_and_comment_braces() {
    let schema = discover_schema(
        &[
            ("go.mod", "module example.com/app\n"),
            ("edge.go", NESTED_EDGE_SOURCE),
        ],
        "Edge",
    );
    let props = &schema.property_metadata;
    let names: Vec<&str> = props.keys().map(String::as_str).collect();
    assert_eq!(names, ["A", "F", "c", "e", "h", "j"]);
    for leaked in ["b", "d", "g", "i"] {
        assert!(
            !props.contains_key(leaked),
            "nested field {leaked} leaked into parent: {props:?}"
        );
    }
    assert_eq!(props["A"].rust_name, "A");
    assert_eq!(props["A"].schema_type, SchemaType::Object);
    assert_eq!(props["c"].rust_name, "C");
    assert_eq!(props["c"].schema_type, SchemaType::Object);
    assert_eq!(props["e"].rust_name, "E");
    assert_eq!(props["e"].schema_type, SchemaType::Object);
    assert_eq!(props["F"].rust_name, "F");
    assert_eq!(props["F"].schema_type, SchemaType::Object);
    assert_eq!(props["F"].nullable, Some(true));
    assert_eq!(props["h"].rust_name, "H");
    assert_eq!(props["h"].schema_type, SchemaType::Array);
    assert_eq!(props["h"].item_type, Some(SchemaType::Object));
    assert_eq!(props["j"].rust_name, "J");
    assert_eq!(props["j"].schema_type, SchemaType::Array);
    assert_eq!(props["j"].item_type, Some(SchemaType::String));
}
