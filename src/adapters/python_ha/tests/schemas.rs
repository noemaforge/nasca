use super::super::*;
use super::*;
use crate::core::discovery::DiscoverySource;
use crate::core::fragment::SourceKind;
use std::path::Path;

// -----------------------------------------------------------------------
// T3.9: schema discovery and status markers
// -----------------------------------------------------------------------

fn find_schema<'a>(discovery: &'a AdapterDiscovery, name: &str) -> &'a AdapterSchema {
    discovery
        .schemas
        .iter()
        .find(|schema| schema.name == name)
        .unwrap_or_else(|| {
            let found: Vec<&str> = discovery
                .schemas
                .iter()
                .map(|schema| schema.name.as_str())
                .collect();
            panic!("missing schema {name}; found {found:?}")
        })
}

fn schema_names(discovery: &AdapterDiscovery) -> Vec<&str> {
    discovery
        .schemas
        .iter()
        .map(|schema| schema.name.as_str())
        .collect()
}

fn drafts_from_source(source: &str) -> Vec<PySchemaDraft> {
    let parsed = parse_file("fixture.py", source);
    collect_schema_drafts(&[parsed])
}

fn find_draft<'a>(drafts: &'a [PySchemaDraft], name: &str) -> &'a PySchemaDraft {
    drafts
        .iter()
        .find(|draft| draft.name == name)
        .unwrap_or_else(|| panic!("missing draft {name}"))
}

fn find_property<'a>(draft: &'a PySchemaDraft, name: &str) -> &'a PyPropertyInfo {
    draft
        .properties
        .iter()
        .find(|property| property.name == name)
        .unwrap_or_else(|| {
            let found: Vec<&str> = draft
                .properties
                .iter()
                .map(|property| property.name.as_str())
                .collect();
            panic!("missing property {name} on {}; found {found:?}", draft.name)
        })
}

fn assert_schema_citations(repo: &Path, discovery: &AdapterDiscovery) {
    for schema in &discovery.schemas {
        assert_eq!(schema.discovery_source, DiscoverySource::AdapterStatic);
        assert_eq!(schema.source_kind, SourceKind::DeterministicStatic);
        assert_citation_matches(repo, &schema.declaration_span);
        assert!(
            schema.declaration_span.snippet.contains(&schema.name),
            "declaration citation must contain schema name {}: {:?}",
            schema.name,
            schema.declaration_span
        );
        for (name, citation) in &schema.property_spans {
            assert_citation_matches(repo, citation);
            assert!(
                citation.snippet.contains(name),
                "property citation must contain property {name:?}: {citation:?}"
            );
        }
    }
}

#[test]
fn typed_dict_total_inheritance_and_annotation_types() {
    let source = r#"from typing import Any, Dict, Generic, List, NotRequired, Optional, Required, TypeVar, TypedDict

T = TypeVar("T")


class BaseDict(TypedDict):
    id: str
    count: int


class ChildDict(BaseDict, total=False):
    name: str
    tags: List[str]
    aliases: list[str]
    sequence: Sequence[int]
    metadata: Dict[str, Any]
    mapping: dict[str, int]
    parent: Optional[BaseDict]
    pep604: str | None


class StrictChild(ChildDict):
    required_name: str


class ExplicitTotal(TypedDict, total=True):
    enabled: bool
    ratio: float
    payload: Any


class GenericDict(TypedDict, Generic[T], total=False):
    value: T


class PatchDict(TypedDict, total=False):
    id: Required[int]
    label: NotRequired[str]
"#;
    let drafts = drafts_from_source(source);
    let base = find_draft(&drafts, "BaseDict");
    assert_eq!(base.origin, SchemaOrigin::TypedDict);
    assert!(find_property(base, "id").required);
    assert_eq!(find_property(base, "id").schema_type, SchemaType::String);
    assert!(find_property(base, "count").required);
    assert_eq!(
        find_property(base, "count").schema_type,
        SchemaType::Integer
    );

    let child = find_draft(&drafts, "ChildDict");
    // Inherited fields retain the base class's requiredness.
    assert!(find_property(child, "id").required);
    assert!(find_property(child, "count").required);
    // Own total=False fields are optional keys.
    let name = find_property(child, "name");
    assert_eq!(name.schema_type, SchemaType::String);
    assert!(!name.required);
    let tags = find_property(child, "tags");
    assert_eq!(tags.schema_type, SchemaType::Array);
    assert_eq!(tags.item_type, Some(SchemaType::String));
    assert!(!tags.required);
    let aliases = find_property(child, "aliases");
    assert_eq!(aliases.schema_type, SchemaType::Array);
    assert_eq!(aliases.item_type, Some(SchemaType::String));
    let sequence = find_property(child, "sequence");
    assert_eq!(sequence.schema_type, SchemaType::Array);
    assert_eq!(sequence.item_type, Some(SchemaType::Integer));
    let metadata = find_property(child, "metadata");
    assert_eq!(metadata.schema_type, SchemaType::Object);
    assert_eq!(metadata.type_name, None);
    let mapping = find_property(child, "mapping");
    assert_eq!(mapping.schema_type, SchemaType::Object);
    let parent = find_property(child, "parent");
    assert_eq!(parent.schema_type, SchemaType::Object);
    assert_eq!(parent.type_name.as_deref(), Some("BaseDict"));
    assert!(parent.optional);
    assert!(!parent.required, "Optional does not override total=False");
    let pep604 = find_property(child, "pep604");
    assert_eq!(pep604.schema_type, SchemaType::String);
    assert!(pep604.optional);

    let strict = find_draft(&drafts, "StrictChild");
    assert!(find_property(strict, "required_name").required);
    assert!(
        !find_property(strict, "name").required,
        "inherited total=False field stays optional"
    );
    assert!(find_property(strict, "id").required);

    let explicit = find_draft(&drafts, "ExplicitTotal");
    assert_eq!(
        find_property(explicit, "enabled").schema_type,
        SchemaType::Boolean
    );
    assert_eq!(
        find_property(explicit, "ratio").schema_type,
        SchemaType::Number
    );
    let payload = find_property(explicit, "payload");
    assert_eq!(payload.schema_type, SchemaType::Object);
    assert_eq!(payload.type_name, None);
    assert!(payload.required);

    let generic = find_draft(&drafts, "GenericDict");
    let value = find_property(generic, "value");
    assert_eq!(value.schema_type, SchemaType::Object);
    assert_eq!(value.type_name.as_deref(), Some("T"));
    assert!(!value.required);

    let patch = find_draft(&drafts, "PatchDict");
    assert!(find_property(patch, "id").required);
    assert_eq!(find_property(patch, "id").schema_type, SchemaType::Integer);
    assert!(!find_property(patch, "label").required);
    assert_eq!(
        find_property(patch, "label").schema_type,
        SchemaType::String
    );

    let (_dir, repo) = write_repo(&[("components/schemas.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        schema_names(&discovery),
        [
            "BaseDict",
            "ChildDict",
            "ExplicitTotal",
            "GenericDict",
            "PatchDict",
            "StrictChild",
        ]
    );
    let child_schema = find_schema(&discovery, "ChildDict");
    assert!(
        child_schema.property_spans["tags"]
            .snippet
            .contains("List[str]")
    );
    assert_schema_citations(&repo, &discovery);
}

#[test]
fn schema_property_metadata_is_populated_for_typed_dict_dataclass_and_vol_schema() {
    let source = r#"from dataclasses import dataclass
from typing import NotRequired, Optional, TypedDict
import voluptuous as vol


class Thing(TypedDict):
    id: str
    tags: list[str]
    note: NotRequired[str]


class Patch(TypedDict, total=False):
    nickname: Optional[str]


@dataclass
class Config:
    host: str
    port: int = 8123
    timeout: Optional[float] = None


ENTITY_SCHEMA = vol.Schema({
    vol.Required("entity_id"): str,
    vol.Optional("count"): int,
    vol.Optional("items"): [str],
})
"#;
    let (_dir, repo) = write_repo(&[("components/schemas.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        schema_names(&discovery),
        ["Config", "ENTITY_SCHEMA", "Patch", "Thing"]
    );

    let thing = find_schema(&discovery, "Thing");
    let id = &thing.property_metadata["id"];
    assert_eq!(
        id,
        &AdapterProperty::new("id", "id", SchemaType::String, true).with_nullable(false)
    );
    assert_eq!(id.rust_name, "id");
    assert_eq!(id.wire_name, "id");
    let tags = &thing.property_metadata["tags"];
    assert_eq!(tags.rust_name, "tags");
    assert_eq!(tags.wire_name, "tags");
    assert_eq!(tags.schema_type, SchemaType::Array);
    assert_eq!(tags.item_type, Some(SchemaType::String));
    assert!(tags.required);
    let note = &thing.property_metadata["note"];
    assert_eq!(note.rust_name, "note");
    assert_eq!(note.schema_type, SchemaType::String);
    assert!(!note.required);

    let patch = find_schema(&discovery, "Patch");
    let nickname = &patch.property_metadata["nickname"];
    assert_eq!(nickname.rust_name, "nickname");
    assert_eq!(nickname.wire_name, "nickname");
    assert_eq!(nickname.schema_type, SchemaType::String);
    assert!(!nickname.required);
    assert_eq!(nickname.nullable, Some(true), "Optional[...] allows None");

    let config = find_schema(&discovery, "Config");
    let host = &config.property_metadata["host"];
    assert_eq!(host.rust_name, "host");
    assert_eq!(host.schema_type, SchemaType::String);
    assert!(host.required);
    assert_eq!(host.nullable, Some(false), "a plain str is not Optional");
    let port = &config.property_metadata["port"];
    assert_eq!(port.rust_name, "port");
    assert_eq!(port.schema_type, SchemaType::Integer);
    assert!(!port.required);
    let timeout = &config.property_metadata["timeout"];
    assert_eq!(timeout.rust_name, "timeout");
    assert_eq!(timeout.schema_type, SchemaType::Number);
    assert!(!timeout.required);
    assert_eq!(timeout.nullable, Some(true), "Optional[float] allows None");

    let vol_schema = find_schema(&discovery, "ENTITY_SCHEMA");
    let entity_id = &vol_schema.property_metadata["entity_id"];
    assert_eq!(entity_id.rust_name, "entity_id");
    assert_eq!(entity_id.schema_type, SchemaType::String);
    assert!(entity_id.required);
    let count = &vol_schema.property_metadata["count"];
    assert_eq!(count.rust_name, "count");
    assert_eq!(count.schema_type, SchemaType::Integer);
    assert!(!count.required);
    let items = &vol_schema.property_metadata["items"];
    assert_eq!(items.rust_name, "items");
    assert_eq!(items.schema_type, SchemaType::Array);
    assert_eq!(items.item_type, Some(SchemaType::String));
    assert!(!items.required);
}

#[test]
fn typed_dict_inheritance_across_files() {
    let base = r#"from typing import TypedDict


class BaseSchema(TypedDict):
    id: str
"#;
    let child = r#"from typing import TypedDict

from .base import BaseSchema


class ChildSchema(BaseSchema):
    extra: int
"#;
    let (_dir, repo) = write_repo(&[("components/base.py", base), ("components/child.py", child)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(schema_names(&discovery), ["BaseSchema", "ChildSchema"]);
    let schema = find_schema(&discovery, "ChildSchema");
    assert_eq!(schema.property_spans.len(), 2);
    assert_eq!(
        schema.property_spans["id"].file, "components/base.py",
        "inherited property cites the declaring file"
    );
    assert_eq!(schema.property_spans["extra"].file, "components/child.py");
    assert_schema_citations(&repo, &discovery);
}

#[test]
fn dataclass_defaults_default_factory_and_decorator_spellings() {
    let source = r#"from dataclasses import dataclass, field
import dataclasses
from typing import ClassVar, Optional


@dataclass
class Config:
    """Docstring mentioning @dataclass and class Fake:"""

    host: str
    port: int = 8123
    timeout: Optional[float] = None
    tags: list[str] = field(default_factory=list)
    extra: dict[str, int] = field(default_factory=dict)
    required_field: int = field()
    explicit_default: str = field(default="x")
    class_var: ClassVar[str] = "not-a-field"


@dataclasses.dataclass(frozen=True)
class FrozenConfig:
    value: int
"#;
    let drafts = drafts_from_source(source);
    let config = find_draft(&drafts, "Config");
    assert_eq!(config.origin, SchemaOrigin::Dataclass);
    let host = find_property(config, "host");
    assert_eq!(host.schema_type, SchemaType::String);
    assert!(host.required);
    let port = find_property(config, "port");
    assert_eq!(port.schema_type, SchemaType::Integer);
    assert!(!port.required);
    let timeout = find_property(config, "timeout");
    assert_eq!(timeout.schema_type, SchemaType::Number);
    assert!(timeout.optional);
    assert!(!timeout.required);
    let tags = find_property(config, "tags");
    assert_eq!(tags.schema_type, SchemaType::Array);
    assert_eq!(tags.item_type, Some(SchemaType::String));
    assert!(!tags.required);
    let extra = find_property(config, "extra");
    assert_eq!(extra.schema_type, SchemaType::Object);
    assert!(!extra.required);
    assert!(find_property(config, "required_field").required);
    assert!(!find_property(config, "explicit_default").required);
    assert!(
        config
            .properties
            .iter()
            .all(|property| property.name != "class_var"),
        "ClassVar is not a dataclass field"
    );

    let frozen = find_draft(&drafts, "FrozenConfig");
    assert!(find_property(frozen, "value").required);
    assert_eq!(
        find_property(frozen, "value").schema_type,
        SchemaType::Integer
    );

    let (_dir, repo) = write_repo(&[("components/config.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(schema_names(&discovery), ["Config", "FrozenConfig"]);
    let schema = find_schema(&discovery, "Config");
    assert!(schema.declaration_span.snippet.contains("@dataclass"));
    assert!(
        schema.property_spans["port"]
            .snippet
            .contains("port: int = 8123")
    );
    assert_schema_citations(&repo, &discovery);
}

#[test]
fn vol_schema_assignment_and_function_helpers_map_validators() {
    let source = r#"import voluptuous as vol
from homeassistant.helpers import config_validation as cv

BASE_SCHEMA = vol.Schema({
    vol.Required("entity_id"): cv.entity_id,
    vol.Optional("name", default="x"): str,
    "count": int,
    vol.Required("ratio"): vol.All(vol.Coerce(float), vol.Range(min=0)),
    vol.Optional("enabled"): bool,
    vol.Optional("items"): [str],
    vol.Optional("nested"): vol.Schema({"inner": int}),
    vol.Optional("mode"): vol.In(["a", "b"]),
})


def make_schema(value):
    return vol.Schema({
        vol.Required("value"): vol.Coerce(float),
        vol.Optional("label"): str,
    })
"#;
    let drafts = drafts_from_source(source);
    let base = find_draft(&drafts, "BASE_SCHEMA");
    assert_eq!(base.origin, SchemaOrigin::Voluptuous);
    let entity = find_property(base, "entity_id");
    assert_eq!(entity.schema_type, SchemaType::String);
    assert!(entity.required);
    let name = find_property(base, "name");
    assert_eq!(name.schema_type, SchemaType::String);
    assert!(!name.required);
    let count = find_property(base, "count");
    assert_eq!(count.schema_type, SchemaType::Integer);
    assert!(count.required);
    let ratio = find_property(base, "ratio");
    assert_eq!(ratio.schema_type, SchemaType::Number);
    assert!(ratio.required);
    let enabled = find_property(base, "enabled");
    assert_eq!(enabled.schema_type, SchemaType::Boolean);
    assert!(!enabled.required);
    let items = find_property(base, "items");
    assert_eq!(items.schema_type, SchemaType::Array);
    assert_eq!(items.item_type, Some(SchemaType::String));
    let nested = find_property(base, "nested");
    assert_eq!(nested.schema_type, SchemaType::Object);
    let mode = find_property(base, "mode");
    assert_eq!(mode.schema_type, SchemaType::String);

    let helper = find_draft(&drafts, "make_schema");
    assert_eq!(helper.origin, SchemaOrigin::Voluptuous);
    let value = find_property(helper, "value");
    assert_eq!(value.schema_type, SchemaType::Number);
    assert!(value.required);
    let label = find_property(helper, "label");
    assert_eq!(label.schema_type, SchemaType::String);
    assert!(!label.required);

    let (_dir, repo) = write_repo(&[("components/schema.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(schema_names(&discovery), ["BASE_SCHEMA", "make_schema"]);
    let schema = find_schema(&discovery, "BASE_SCHEMA");
    assert!(schema.declaration_span.snippet.contains("BASE_SCHEMA"));
    assert!(
        schema.property_spans["ratio"]
            .snippet
            .contains("vol.Coerce(float)")
    );
    let helper_schema = find_schema(&discovery, "make_schema");
    assert!(
        helper_schema
            .declaration_span
            .snippet
            .contains("make_schema")
    );
    assert_schema_citations(&repo, &discovery);
}

#[test]
fn multiline_schema_classes_fields_and_ignored_docstrings() {
    let source = r#"from typing import (
    List,
    Optional,
    TypedDict,
)

"""
class FakeTypedDict(TypedDict):
    ghost: str

@dataclass
class FakeData:
    ghost: int

FAKE_SCHEMA = vol.Schema({"ghost": str})
"""

# class Commented(TypedDict):
#     nope: int


class MultiDict(
    TypedDict,
    total=False,
):
    """Docstring with fake field: int."""

    field_one: Optional[
        List[
            str
        ]
    ]
    field_two: dict[
        str,
        int,
    ]
"#;
    let drafts = drafts_from_source(source);
    assert_eq!(drafts.len(), 1, "{drafts:?}");
    let multi = find_draft(&drafts, "MultiDict");
    assert_eq!(multi.properties.len(), 2);
    let field_one = find_property(multi, "field_one");
    assert_eq!(field_one.schema_type, SchemaType::Array);
    assert_eq!(field_one.item_type, Some(SchemaType::String));
    assert!(field_one.optional);
    assert!(!field_one.required);
    let field_two = find_property(multi, "field_two");
    assert_eq!(field_two.schema_type, SchemaType::Object);
    assert!(!field_two.required);

    let (_dir, repo) = write_repo(&[("components/multiline.py", source)]);
    let discovery = discover(&repo, &[]);
    let schema = find_schema(&discovery, "MultiDict");
    assert!(schema.declaration_span.snippet.contains("MultiDict"));
    assert!(
        schema.property_spans["field_one"]
            .snippet
            .contains("field_one")
    );
    assert!(
        schema.property_spans["field_one"]
            .snippet
            .contains("Optional[")
    );
    assert!(schema.property_spans["field_two"].snippet.contains("dict["));
    assert_schema_citations(&repo, &discovery);
}

#[test]
fn schema_discovery_respects_includes_skips_dirs_dedupes_and_sorts() {
    let api_source = r#"from typing import TypedDict
import voluptuous as vol


class Shared(TypedDict):
    id: str


API_SCHEMA = vol.Schema({"query": str})
"#;
    let history_source = r#"from dataclasses import dataclass


@dataclass
class HistoryEntry:
    timestamp: str
"#;
    let light_source = r#"from typing import TypedDict
import voluptuous as vol


class Shared(TypedDict):
    light_id: int


class LightOnly(TypedDict):
    brightness: int


LIGHT_SCHEMA = vol.Schema({"color": str})
"#;
    let skipped = r#"from typing import TypedDict


class Skipped(TypedDict):
    value: str
"#;
    let (_dir, repo) = write_repo(&[
        ("homeassistant/components/api/schema.py", api_source),
        ("homeassistant/components/history/schema.py", history_source),
        ("homeassistant/components/light/schema.py", light_source),
        ("homeassistant/components/api/.hidden/schema.py", skipped),
        (
            "homeassistant/components/api/__pycache__/schema.py",
            skipped,
        ),
        (
            "homeassistant/components/api/node_modules/schema.py",
            skipped,
        ),
        ("homeassistant/components/api/vendor/schema.py", skipped),
        ("homeassistant/components/api/target/schema.py", skipped),
        (".venv/lib/schema.py", skipped),
    ]);

    let includes = [GlobPattern::new(
        "homeassistant/components/{api,history}/**",
    )];
    let scoped = discover(&repo, &includes);
    assert_eq!(
        schema_names(&scoped),
        ["API_SCHEMA", "HistoryEntry", "Shared"]
    );
    assert_eq!(
        find_schema(&scoped, "Shared").declaration_span.file,
        "homeassistant/components/api/schema.py"
    );
    assert_schema_citations(&repo, &scoped);

    let all = discover(&repo, &[]);
    assert_eq!(
        schema_names(&all),
        [
            "API_SCHEMA",
            "HistoryEntry",
            "LIGHT_SCHEMA",
            "LightOnly",
            "Shared"
        ]
    );
    assert!(
        all.schemas.iter().all(|schema| schema.name != "Skipped"),
        "hidden/vendor/cache/venv dirs are skipped"
    );
    // Duplicate names keep the first deterministic file's claim.
    assert_eq!(
        find_schema(&all, "Shared").declaration_span.file,
        "homeassistant/components/api/schema.py"
    );
    assert!(
        find_schema(&all, "Shared")
            .property_spans
            .contains_key("id")
    );
    assert!(
        !find_schema(&all, "Shared")
            .property_spans
            .contains_key("light_id")
    );
    assert_schema_citations(&repo, &all);
}

#[test]
fn schema_citations_clamp_long_fields_entries_and_decorators() {
    let mut source = String::from("from dataclasses import dataclass, field\n\n");
    for n in 0..20 {
        source.push_str(&format!("# filler decorator line {n}\n"));
    }
    for n in 0..20 {
        source.push_str(&format!("@decorator_{n}\n"));
    }
    source.push_str("@dataclass\nclass LongSchema:\n    short: int\n    long_field: dict[\n");
    for n in 0..20 {
        source.push_str(&format!("        # annotation filler {n}\n"));
    }
    source.push_str(
        "        str,\n        int,\n    ] = field(\n        default_factory=dict,\n    )\n\n",
    );
    source.push_str("LONG_SCHEMA = vol.Schema({\n    vol.Required(\"long_key\"): vol.All(\n");
    for n in 0..20 {
        source.push_str(&format!("        # validator filler {n}\n"));
    }
    source.push_str("        vol.Coerce(float),\n        vol.Range(min=0),\n    ),\n})\n");
    let (_dir, repo) = write_repo(&[("components/long.py", &source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(schema_names(&discovery), ["LONG_SCHEMA", "LongSchema"]);

    let long_schema = find_schema(&discovery, "LongSchema");
    assert_citation_matches(&repo, &long_schema.declaration_span);
    assert!(long_schema.declaration_span.snippet.contains("LongSchema"));
    let long_field = &long_schema.property_spans["long_field"];
    assert_citation_matches(&repo, long_field);
    assert!(long_field.snippet.contains("long_field"));
    assert!(
        long_field.end_line - long_field.start_line <= MAX_SPAN_LINE_DIFF,
        "property span clamped to cap: {long_field:?}"
    );

    let long_vol = find_schema(&discovery, "LONG_SCHEMA");
    assert_citation_matches(&repo, &long_vol.declaration_span);
    assert!(long_vol.declaration_span.snippet.contains("LONG_SCHEMA"));
    let long_key = &long_vol.property_spans["long_key"];
    assert_citation_matches(&repo, long_key);
    assert!(long_key.snippet.contains("long_key"));
    assert!(
        long_key.end_line - long_key.start_line <= MAX_SPAN_LINE_DIFF,
        "vol property span clamped to cap: {long_key:?}"
    );
    assert_schema_citations(&repo, &discovery);
}

#[test]
fn tab_and_crlf_schema_sources_produce_matching_citations() {
    let source = "from typing import TypedDict\r\nfrom dataclasses import dataclass\r\n\r\n\r\nclass TabDict(TypedDict):\r\n\tfield_one: str\r\n\tfield_two: int\r\n\r\n\r\n@dataclass\r\nclass CrlfData:\r\n\tvalue: float = 1.0\r\n";
    let (_dir, repo) = write_repo(&[("components/tabs.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(schema_names(&discovery), ["CrlfData", "TabDict"]);
    let tab = find_schema(&discovery, "TabDict");
    assert!(tab.property_spans.contains_key("field_one"));
    assert!(tab.property_spans.contains_key("field_two"));
    let crlf = find_schema(&discovery, "CrlfData");
    assert!(crlf.property_spans.contains_key("value"));
    assert_schema_citations(&repo, &discovery);
}

#[test]
fn plain_classes_and_plain_dicts_are_not_schemas() {
    let source = r#"class NotATypedDict:
    x: str
    y: int

class SomethingTypedDictLike:
    value: str

DATA = {"a": 1}
CONFIG = {"name": "x"}
"#;
    let (_dir, repo) = write_repo(&[("homeassistant/components/demo/schema.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(
        discovery.schemas.is_empty(),
        "{:?}",
        schema_names(&discovery)
    );
}

#[test]
fn probatio_schema_helpers_are_discovered_like_vol_schema() {
    let source = r#"import probatio


BASE = probatio.Schema({
    probatio.Required("entity_id"): str,
    probatio.Optional("count"): probatio.Coerce(int),
    probatio.Optional("items"): [str],
})

WRAPPED = probatio.Schema(
    probatio.All(
        {
            probatio.Required("start"): str,
            probatio.Optional("end"): str,
        },
        lambda value: value,
    ),
    extra=probatio.ALLOW_EXTRA,
)

ALIAS = probatio.Schema(BASE)


def make_schema():
    return probatio.Schema({
        probatio.Required("value"): probatio.Coerce(float),
        probatio.Optional("label"): str,
    })
"#;
    let (_dir, repo) = write_repo(&[("components/schema.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(
        schema_names(&discovery),
        ["ALIAS", "BASE", "WRAPPED", "make_schema"]
    );
    let base = find_schema(&discovery, "BASE");
    let entity_id = &base.property_metadata["entity_id"];
    assert_eq!(entity_id.schema_type, SchemaType::String);
    assert!(entity_id.required);
    let count = &base.property_metadata["count"];
    assert_eq!(count.schema_type, SchemaType::Integer);
    assert!(!count.required);
    let items = &base.property_metadata["items"];
    assert_eq!(items.schema_type, SchemaType::Array);
    assert_eq!(items.item_type, Some(SchemaType::String));
    let wrapped = find_schema(&discovery, "WRAPPED");
    assert!(wrapped.property_metadata["start"].required);
    assert!(!wrapped.property_metadata["end"].required);
    let helper = find_schema(&discovery, "make_schema");
    assert_eq!(
        helper.property_metadata["value"].schema_type,
        SchemaType::Number
    );
    assert_schema_citations(&repo, &discovery);
}
