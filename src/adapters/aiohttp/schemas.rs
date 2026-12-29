//! Phase 1.5 shared schema discovery for `TypedDict` and `@dataclass`
//! definitions, plus the shared Python type/property model used with
//! [`super::vol_schemas`].

use std::collections::{HashMap, HashSet};

use crate::adapters::{AdapterProperty, AdapterSchema};
use crate::core::fragment::{Citation, SchemaType, SourceKind};

use super::citations::clamped_citation;
use super::ha_views::ParsedFile;
use super::lexer::{
    MaskedLine, element_static_value, find_py_generic, find_statement_colon_pos,
    find_top_level_assign, find_top_level_byte, find_top_level_byte_from, keyword_rest,
    last_dotted_component, leading_ident, logical_statement_end, masked_joined_offset,
    matching_py_delim, parse_python_call, split_top_level_py, strip_outer_parens,
    strip_py_comments_preserve_len,
};
use super::vol_schemas::{push_unique_property, replace_or_push_property, scan_vol_schemas};

/// Mapped shape of one Python annotation or voluptuous validator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PyTypeInfo {
    pub(crate) schema_type: SchemaType,
    pub(crate) optional: bool,
    pub(crate) items: Vec<PyTypeInfo>,
    pub(crate) type_name: Option<String>,
    /// Every named type component referenced by the annotation, including
    /// inside nested generics.
    pub(crate) type_refs: Vec<String>,
}

impl PyTypeInfo {
    pub(crate) fn new(schema_type: SchemaType) -> Self {
        Self {
            schema_type,
            optional: false,
            items: Vec::new(),
            type_name: None,
            type_refs: Vec::new(),
        }
    }

    pub(crate) fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    pub(crate) fn with_item(mut self, item: PyTypeInfo) -> Self {
        for name in &item.type_refs {
            if !self.type_refs.contains(name) {
                self.type_refs.push(name.clone());
            }
        }
        self.items.push(item);
        self
    }

    pub(crate) fn named(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        if !self.type_refs.contains(&name) {
            self.type_refs.push(name.clone());
        }
        self.type_name = Some(name);
        self
    }

    pub(crate) fn with_refs(mut self, refs: impl IntoIterator<Item = String>) -> Self {
        for name in refs {
            if !self.type_refs.contains(&name) {
                self.type_refs.push(name);
            }
        }
        self
    }

    pub(crate) fn first_item(&self) -> Option<&PyTypeInfo> {
        self.items.first()
    }
}

/// Result of parsing one Python annotation, including a `Required` /
/// `NotRequired` override when present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedAnnotation {
    pub(crate) ty: PyTypeInfo,
    pub(crate) required_override: Option<bool>,
}

impl ParsedAnnotation {
    fn new(ty: PyTypeInfo) -> Self {
        Self {
            ty,
            required_override: None,
        }
    }
}

/// One raw annotated class field before TypedDict total / dataclass default
/// requiredness is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RawSchemaField {
    name: String,
    ty: PyTypeInfo,
    required_override: Option<bool>,
    has_default: bool,
    citation: Citation,
}

/// Which Python construct produced a schema draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SchemaOrigin {
    TypedDict,
    Dataclass,
    Voluptuous,
}

/// One discovered schema property with typed metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PyPropertyInfo {
    pub(crate) name: String,
    pub(crate) schema_type: SchemaType,
    pub(crate) required: bool,
    /// Whether the annotation itself was `Optional`/`T | None` (surfaced as
    /// [`AdapterProperty::nullable`]; requiredness already accounts for the
    /// containing declaration).
    pub(crate) optional: bool,
    pub(crate) citation: Citation,
    pub(crate) item_type: Option<SchemaType>,
    pub(crate) type_name: Option<String>,
    pub(crate) type_refs: Vec<String>,
}

impl PyPropertyInfo {
    fn from_field(field: &RawSchemaField, required: bool) -> Self {
        Self {
            name: field.name.clone(),
            schema_type: field.ty.schema_type,
            required,
            optional: field.ty.optional,
            citation: field.citation.clone(),
            item_type: field.ty.first_item().map(|item| item.schema_type),
            type_name: field.ty.type_name.clone(),
            type_refs: field.ty.type_refs.clone(),
        }
    }
}

/// One discovered Phase 1.5 schema before conversion to [`AdapterSchema`].
///
/// `origin` and `source_line` are ordering/test diagnostics; production
/// conversion surfaces `name`, `citation`, property spans, and metadata.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PySchemaDraft {
    pub(crate) name: String,
    pub(crate) origin: SchemaOrigin,
    pub(crate) source_line: usize,
    pub(crate) citation: Citation,
    pub(crate) properties: Vec<PyPropertyInfo>,
}

impl PySchemaDraft {
    fn into_adapter_schema(self) -> AdapterSchema {
        let mut schema =
            AdapterSchema::new(self.name, SourceKind::DeterministicStatic, self.citation);
        for property in self.properties {
            let metadata = AdapterProperty {
                rust_name: property.name.clone(),
                wire_name: property.name.clone(),
                schema_type: property.schema_type,
                required: property.required,
                nullable: Some(property.optional),
                item_type: property.item_type,
                type_name: property.type_name,
                type_refs: property.type_refs,
            };
            schema
                .property_metadata
                .entry(property.name.clone())
                .or_insert(metadata);
            schema
                .property_spans
                .entry(property.name)
                .or_insert(property.citation);
        }
        schema
    }
}

/// Parsed class header for a potential TypedDict/dataclass schema.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SchemaClassHeader {
    name: String,
    header_end: usize,
    bases: Vec<String>,
    direct_typed_dict: bool,
    total: bool,
}

/// One scanned class declaration that may become a schema.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SchemaClassDecl {
    name: String,
    header_line: usize,
    decorator_line: Option<usize>,
    citation: Citation,
    bases: Vec<String>,
    direct_typed_dict: bool,
    is_dataclass: bool,
    total: bool,
    fields: Vec<RawSchemaField>,
}

/// Stable identity of one scanned schema class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SchemaClassId {
    file: usize,
    class: usize,
}

type SchemaClassIndex = HashMap<String, Vec<SchemaClassId>>;

fn is_none_type(text: &str) -> bool {
    matches!(last_dotted_component(text.trim()), "None" | "NoneType")
}

fn parse_union_parts(parts: &[&str]) -> ParsedAnnotation {
    let mut has_none = false;
    let mut chosen: Option<ParsedAnnotation> = None;
    let mut refs: Vec<String> = Vec::new();
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if is_none_type(part) {
            has_none = true;
            continue;
        }
        let parsed = parse_annotation(part);
        for name in &parsed.ty.type_refs {
            if !refs.contains(name) {
                refs.push(name.clone());
            }
        }
        if chosen.is_none() {
            chosen = Some(parsed);
        }
    }
    let mut result =
        chosen.unwrap_or_else(|| ParsedAnnotation::new(PyTypeInfo::new(SchemaType::Null)));
    if has_none {
        result.ty = result.ty.optional();
    }
    result.ty = result.ty.with_refs(refs);
    result
}

/// Parse a Python type annotation into internal schema metadata.
pub(crate) fn parse_annotation(text: &str) -> ParsedAnnotation {
    let trimmed = strip_outer_parens(text.trim());
    if trimmed.is_empty() {
        return ParsedAnnotation::new(PyTypeInfo::new(SchemaType::Object));
    }
    // A string forward reference (`"ChildDict"`): parse the quoted expression.
    if let Some((literal, _)) = element_static_value(trimmed) {
        if literal.is_empty() {
            return ParsedAnnotation::new(PyTypeInfo::new(SchemaType::Object));
        }
        return parse_annotation(&literal);
    }
    let pipe_parts = split_top_level_py(trimmed, b'|');
    if pipe_parts.len() > 1 {
        return parse_union_parts(&pipe_parts);
    }
    if let Some((base, args)) = find_py_generic(trimmed) {
        let last = last_dotted_component(base);
        let first_arg = || {
            split_top_level_py(args, b',')
                .into_iter()
                .next()
                .unwrap_or("")
                .trim()
        };
        match last {
            "Optional" => {
                let mut parsed = parse_annotation(first_arg());
                parsed.ty = parsed.ty.optional();
                return parsed;
            }
            "Required" => {
                let mut parsed = parse_annotation(first_arg());
                parsed.required_override = Some(true);
                return parsed;
            }
            "NotRequired" => {
                let mut parsed = parse_annotation(first_arg());
                parsed.required_override = Some(false);
                return parsed;
            }
            "Union" => {
                let parts = split_top_level_py(args, b',');
                return parse_union_parts(&parts);
            }
            "Annotated" | "Final" => {
                return parse_annotation(first_arg());
            }
            "tuple" | "Tuple" => {
                let mut ty = PyTypeInfo::new(SchemaType::Array);
                let mut refs: Vec<String> = Vec::new();
                for arg in split_top_level_py(args, b',') {
                    let arg = arg.trim();
                    if arg.is_empty() || arg == "..." {
                        continue;
                    }
                    let parsed = parse_annotation(arg).ty;
                    for name in &parsed.type_refs {
                        if !refs.contains(name) {
                            refs.push(name.clone());
                        }
                    }
                    if ty.items.is_empty() {
                        ty = ty.with_item(parsed);
                    }
                }
                ty = ty.with_refs(refs);
                return ParsedAnnotation::new(ty);
            }
            "List" | "Sequence" | "MutableSequence" | "Iterable" | "Iterator" | "Collection"
            | "list" | "set" | "Set" | "FrozenSet" | "frozenset" | "deque" | "Deque"
            | "AbstractSet" | "Reversible" => {
                let mut ty = PyTypeInfo::new(SchemaType::Array);
                let arg = first_arg();
                if !arg.is_empty() && arg != "..." {
                    ty = ty.with_item(parse_annotation(arg).ty);
                }
                return ParsedAnnotation::new(ty);
            }
            "Dict" | "dict" | "Mapping" | "MutableMapping" | "DefaultDict" | "OrderedDict"
            | "ChainMap" | "Counter" => {
                let mut refs: Vec<String> = Vec::new();
                for arg in split_top_level_py(args, b',') {
                    let arg = arg.trim();
                    if arg.is_empty() || arg == "..." {
                        continue;
                    }
                    for name in parse_annotation(arg).ty.type_refs {
                        if !refs.contains(&name) {
                            refs.push(name);
                        }
                    }
                }
                return ParsedAnnotation::new(PyTypeInfo::new(SchemaType::Object).with_refs(refs));
            }
            "Any" => {
                return ParsedAnnotation::new(PyTypeInfo::new(SchemaType::Object));
            }
            "ClassVar" | "InitVar" => {
                return parse_annotation(first_arg());
            }
            _ => {
                let mut refs: Vec<String> = vec![last.to_owned()];
                for arg in split_top_level_py(args, b',') {
                    let arg = arg.trim();
                    if arg.is_empty() || arg == "..." {
                        continue;
                    }
                    for name in parse_annotation(arg).ty.type_refs {
                        if !refs.contains(&name) {
                            refs.push(name);
                        }
                    }
                }
                return ParsedAnnotation::new(
                    PyTypeInfo::new(SchemaType::Object)
                        .named(last.to_owned())
                        .with_refs(refs),
                );
            }
        }
    }
    let last = last_dotted_component(trimmed);
    let ty = match last {
        "bool" => PyTypeInfo::new(SchemaType::Boolean),
        "int" => PyTypeInfo::new(SchemaType::Integer),
        "float" => PyTypeInfo::new(SchemaType::Number),
        "str" => PyTypeInfo::new(SchemaType::String),
        "None" | "NoneType" => PyTypeInfo::new(SchemaType::Null),
        "Any" => PyTypeInfo::new(SchemaType::Object),
        "list" | "List" => PyTypeInfo::new(SchemaType::Array),
        "dict" | "Dict" | "object" => PyTypeInfo::new(SchemaType::Object),
        _ => PyTypeInfo::new(SchemaType::Object).named(last.to_owned()),
    };
    ParsedAnnotation::new(ty)
}

fn annotation_wrapper_name(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let head = trimmed.split('[').next()?.trim();
    Some(last_dotted_component(head))
}

fn base_last_component(part: &str) -> String {
    let head = part.split('[').next().unwrap_or(part).trim();
    last_dotted_component(head).to_owned()
}

fn parse_schema_class_header(masked: &[MaskedLine], line_idx: usize) -> Option<SchemaClassHeader> {
    let text = &masked[line_idx].text;
    let trimmed = text.trim_start();
    let rest = keyword_rest(trimmed, "class")?;
    let leading = text.len() - trimmed.len();
    let class_end = trimmed.len() - rest.len();
    let ws = rest.len() - rest.trim_start().len();
    let name_start = class_end + ws;
    let name = leading_ident(&trimmed[name_start..]);
    if name.is_empty() {
        return None;
    }
    let name_start_col = leading + name_start;
    let name_end_col = name_start_col + name.len();
    let (header_end, colon_col) = find_statement_colon_pos(masked, line_idx, name_end_col)?;
    let joined_masked = masked[line_idx..=header_end]
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let start_off = masked_joined_offset(masked, line_idx, line_idx, name_end_col);
    let end_off = masked_joined_offset(masked, line_idx, header_end, colon_col);
    let region = &joined_masked[start_off.min(end_off)..end_off];
    let mut bases = Vec::new();
    let mut total = true;
    if let Some(open_rel) = find_top_level_byte(region, b'(')
        && let Some(close_rel) = matching_py_delim(region, open_rel, b'(', b')')
    {
        let args = &region[open_rel + 1..close_rel];
        for part in split_top_level_py(args, b',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if let Some(eq) = find_top_level_byte(part, b'=') {
                let key = part[..eq].trim();
                let value = part[eq + 1..].trim();
                if key == "total" {
                    total = !value.eq_ignore_ascii_case("false");
                }
            } else {
                let base = base_last_component(part);
                if !base.is_empty() {
                    bases.push(base);
                }
            }
        }
    }
    let direct_typed_dict = bases.iter().any(|base| base == "TypedDict");
    Some(SchemaClassHeader {
        name: name.to_owned(),
        header_end,
        bases,
        direct_typed_dict,
        total,
    })
}

fn dataclass_default_counts(default_text: &str) -> bool {
    let trimmed = default_text.trim();
    if let Some((callee, args)) = parse_python_call(trimmed)
        && last_dotted_component(callee) == "field"
    {
        return split_top_level_py(args, b',').iter().any(|arg| {
            let arg = arg.trim();
            find_top_level_byte(arg, b'=').is_some_and(|eq| {
                let key = arg[..eq].trim();
                key == "default" || key == "default_factory"
            })
        });
    }
    true
}

fn parse_schema_fields(
    lines: &[String],
    masked: &[MaskedLine],
    rel: &str,
    body_start: usize,
    body_end: usize,
    body_indent: usize,
) -> Vec<RawSchemaField> {
    let mut fields = Vec::new();
    let mut line_idx = body_start;
    while line_idx < body_end {
        let line = &masked[line_idx];
        if !line.statement || line.indent != body_indent {
            line_idx += 1;
            continue;
        }
        let text = &line.text;
        let trimmed = text.trim_start();
        if trimmed.starts_with('@')
            || keyword_rest(trimmed, "def").is_some()
            || keyword_rest(trimmed, "async").is_some()
            || keyword_rest(trimmed, "class").is_some()
        {
            line_idx += 1;
            continue;
        }
        let leading = text.len() - trimmed.len();
        let name = leading_ident(trimmed);
        if name.is_empty() {
            line_idx += 1;
            continue;
        }
        let end = logical_statement_end(masked, line_idx).min(body_end.saturating_sub(1));
        let joined_masked = masked[line_idx..=end]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let name_end = leading + name.len();
        let Some(colon) = find_top_level_byte_from(&joined_masked, name_end, b':') else {
            line_idx = end + 1;
            continue;
        };
        if !joined_masked[name_end..colon].trim().is_empty() {
            line_idx = end + 1;
            continue;
        }
        let joined_orig = lines[line_idx..=end].join("\n");
        let clean_orig = strip_py_comments_preserve_len(&joined_orig);
        let eq = find_top_level_assign(&joined_masked, colon + 1);
        let ann_end = eq.unwrap_or(joined_masked.len());
        let annotation = clean_orig[colon + 1..ann_end].trim();
        if annotation.is_empty() {
            line_idx = end + 1;
            continue;
        }
        if matches!(
            annotation_wrapper_name(annotation),
            Some("ClassVar" | "InitVar")
        ) {
            line_idx = end + 1;
            continue;
        }
        let has_default = eq.is_some_and(|eq| {
            let default_text = clean_orig[eq + 1..].trim();
            dataclass_default_counts(default_text)
        });
        let parsed = parse_annotation(annotation);
        let citation = clamped_citation(lines, rel, line_idx, end, line_idx);
        fields.push(RawSchemaField {
            name: name.to_owned(),
            ty: parsed.ty,
            required_override: parsed.required_override,
            has_default,
            citation,
        });
        line_idx = end + 1;
    }
    fields
}

fn decorator_is_dataclass(line: &str) -> bool {
    let trimmed = line.trim_start();
    let Some(rest) = trimmed.strip_prefix('@') else {
        return false;
    };
    let rest = rest.trim_start();
    let end = rest
        .find(|ch: char| {
            !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' || ch.is_whitespace())
        })
        .unwrap_or(rest.len());
    let path = rest[..end].trim();
    last_dotted_component(path) == "dataclass"
}

fn scan_schema_classes(lines: &[String], masked: &[MaskedLine], rel: &str) -> Vec<SchemaClassDecl> {
    let mut out = Vec::new();
    let mut pending_decorator_line: Option<usize> = None;
    let mut pending_is_dataclass = false;
    let mut line_idx = 0usize;
    while line_idx < masked.len() {
        if !masked[line_idx].statement {
            line_idx += 1;
            continue;
        }
        let trimmed = masked[line_idx].text.trim_start();
        if trimmed.starts_with('@') {
            let end = logical_statement_end(masked, line_idx);
            if pending_decorator_line.is_none() {
                pending_decorator_line = Some(line_idx);
            }
            if decorator_is_dataclass(&masked[line_idx].text) {
                pending_is_dataclass = true;
            }
            line_idx = end + 1;
            continue;
        }
        if keyword_rest(trimmed, "class").is_some() {
            let Some(header) = parse_schema_class_header(masked, line_idx) else {
                pending_decorator_line = None;
                pending_is_dataclass = false;
                line_idx += 1;
                continue;
            };
            let class_indent = masked[line_idx].indent;
            let body_start = header.header_end + 1;
            let body_end = masked[body_start..]
                .iter()
                .position(|line| line.statement && line.indent <= class_indent)
                .map_or(masked.len(), |offset| body_start + offset);
            let body_indent = masked[body_start..body_end]
                .iter()
                .find(|line| line.statement && line.indent > class_indent)
                .map(|line| line.indent);
            let fields = body_indent.map_or_else(Vec::new, |body_indent| {
                parse_schema_fields(lines, masked, rel, body_start, body_end, body_indent)
            });
            let citation = clamped_citation(
                lines,
                rel,
                pending_decorator_line.unwrap_or(line_idx),
                header.header_end,
                line_idx,
            );
            out.push(SchemaClassDecl {
                name: header.name,
                header_line: line_idx,
                decorator_line: pending_decorator_line,
                citation,
                bases: header.bases,
                direct_typed_dict: header.direct_typed_dict,
                is_dataclass: pending_is_dataclass,
                total: header.total,
                fields,
            });
            pending_decorator_line = None;
            pending_is_dataclass = false;
            line_idx = header.header_end + 1;
            continue;
        }
        pending_decorator_line = None;
        pending_is_dataclass = false;
        line_idx += 1;
    }
    out
}

fn schema_class_index(files: &[Vec<SchemaClassDecl>]) -> SchemaClassIndex {
    let mut index: SchemaClassIndex = HashMap::new();
    for (file_idx, classes) in files.iter().enumerate() {
        for (class_idx, class) in classes.iter().enumerate() {
            index
                .entry(class.name.clone())
                .or_default()
                .push(SchemaClassId {
                    file: file_idx,
                    class: class_idx,
                });
        }
    }
    index
}

fn lookup_schema_class(
    index: &SchemaClassIndex,
    from_file: usize,
    name: &str,
) -> Option<SchemaClassId> {
    let candidates = index.get(name)?;
    candidates
        .iter()
        .find(|id| id.file == from_file)
        .copied()
        .or_else(|| candidates.first().copied())
}

fn resolve_schema_origin(
    id: SchemaClassId,
    files: &[Vec<SchemaClassDecl>],
    index: &SchemaClassIndex,
    memo: &mut [Vec<Option<Option<SchemaOrigin>>>],
    visiting: &mut HashSet<SchemaClassId>,
) -> Option<SchemaOrigin> {
    if let Some(cached) = memo[id.file][id.class] {
        return cached;
    }
    if !visiting.insert(id) {
        return None;
    }
    let decl = &files[id.file][id.class];
    let origin = if decl.is_dataclass {
        Some(SchemaOrigin::Dataclass)
    } else if decl.direct_typed_dict {
        Some(SchemaOrigin::TypedDict)
    } else {
        let mut found = None;
        for base in &decl.bases {
            if let Some(base_id) = lookup_schema_class(index, id.file, base)
                && resolve_schema_origin(base_id, files, index, memo, visiting)
                    == Some(SchemaOrigin::TypedDict)
            {
                found = Some(SchemaOrigin::TypedDict);
                break;
            }
        }
        found
    };
    visiting.remove(&id);
    memo[id.file][id.class] = Some(origin);
    origin
}

fn collect_schema_properties(
    id: SchemaClassId,
    files: &[Vec<SchemaClassDecl>],
    index: &SchemaClassIndex,
    origins: &[Vec<Option<SchemaOrigin>>],
    memo: &mut [Vec<Option<Vec<PyPropertyInfo>>>],
    visiting: &mut HashSet<SchemaClassId>,
) -> Vec<PyPropertyInfo> {
    if let Some(cached) = &memo[id.file][id.class] {
        return cached.clone();
    }
    if !visiting.insert(id) {
        return Vec::new();
    }
    let decl = &files[id.file][id.class];
    let origin = origins[id.file][id.class];
    let mut properties = Vec::new();
    for base in &decl.bases {
        let Some(base_id) = lookup_schema_class(index, id.file, base) else {
            continue;
        };
        if origins[base_id.file][base_id.class] != origin {
            continue;
        }
        for property in collect_schema_properties(base_id, files, index, origins, memo, visiting) {
            push_unique_property(&mut properties, property);
        }
    }
    for field in &decl.fields {
        let required = match origin {
            Some(SchemaOrigin::TypedDict) => field.required_override.unwrap_or(decl.total),
            Some(SchemaOrigin::Dataclass) => !field.has_default,
            Some(SchemaOrigin::Voluptuous) | None => field.required_override.unwrap_or(true),
        };
        replace_or_push_property(&mut properties, PyPropertyInfo::from_field(field, required));
    }
    visiting.remove(&id);
    memo[id.file][id.class] = Some(properties.clone());
    properties
}

pub(crate) fn collect_schema_drafts(files: &[ParsedFile]) -> Vec<PySchemaDraft> {
    let class_decls: Vec<Vec<SchemaClassDecl>> = files
        .iter()
        .map(|file| scan_schema_classes(&file.lines, &file.masked, &file.rel))
        .collect();
    let index = schema_class_index(&class_decls);
    let mut origin_memo: Vec<Vec<Option<Option<SchemaOrigin>>>> = class_decls
        .iter()
        .map(|classes| vec![None; classes.len()])
        .collect();
    let mut origins: Vec<Vec<Option<SchemaOrigin>>> = class_decls
        .iter()
        .map(|classes| vec![None; classes.len()])
        .collect();
    for (file_idx, _) in class_decls.iter().enumerate() {
        for (class_idx, origin_slot) in origins[file_idx].iter_mut().enumerate() {
            let id = SchemaClassId {
                file: file_idx,
                class: class_idx,
            };
            let origin = resolve_schema_origin(
                id,
                &class_decls,
                &index,
                &mut origin_memo,
                &mut HashSet::new(),
            );
            *origin_slot = origin;
        }
    }
    let mut property_memo: Vec<Vec<Option<Vec<PyPropertyInfo>>>> = class_decls
        .iter()
        .map(|classes| vec![None; classes.len()])
        .collect();
    let mut seen_names = HashSet::new();
    let mut drafts_out = Vec::new();
    for (file_idx, file) in files.iter().enumerate() {
        let mut drafts: Vec<PySchemaDraft> = Vec::new();
        for (class_idx, decl) in class_decls[file_idx].iter().enumerate() {
            let Some(origin) = origins[file_idx][class_idx] else {
                continue;
            };
            let id = SchemaClassId {
                file: file_idx,
                class: class_idx,
            };
            let properties = collect_schema_properties(
                id,
                &class_decls,
                &index,
                &origins,
                &mut property_memo,
                &mut HashSet::new(),
            );
            drafts.push(PySchemaDraft {
                name: decl.name.clone(),
                origin,
                source_line: decl.header_line,
                citation: decl.citation.clone(),
                properties,
            });
        }
        drafts.extend(scan_vol_schemas(file));
        drafts.sort_by_key(|draft| draft.source_line);
        for draft in drafts {
            if seen_names.insert(draft.name.clone()) {
                drafts_out.push(draft);
            }
        }
    }
    drafts_out
}

pub(crate) fn discover_schemas(files: &[ParsedFile]) -> Vec<AdapterSchema> {
    let mut schemas: Vec<AdapterSchema> = collect_schema_drafts(files)
        .into_iter()
        .map(PySchemaDraft::into_adapter_schema)
        .collect();
    schemas.sort_by(|left, right| left.name.cmp(&right.name));
    schemas
}
