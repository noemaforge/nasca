//! TypeScript type expression parsing and alias resolution.

use super::*;

pub(super) fn strip_outer_parens_ts(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim();
        if !trimmed.starts_with('(') || !trimmed.ends_with(')') {
            return trimmed;
        }
        let bytes = trimmed.as_bytes();
        let mut depth = 0i32;
        let mut closes_at_end = false;
        let mut i = 0;
        while i < bytes.len() {
            if let Some(after) = skip_local_quoted(trimmed, i) {
                i = after;
                continue;
            }
            match bytes[i] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        closes_at_end = i == bytes.len() - 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if !closes_at_end {
            return trimmed;
        }
        text = &trimmed[1..trimmed.len() - 1];
    }
}

pub(super) fn split_top_level_ts(text: &str, separator: u8) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut angle = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        let byte = bytes[i];
        if byte == b'>' && i > 0 && bytes[i - 1] == b'=' {
            i += 1;
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' => angle += 1,
            b'>' if angle > 0 => angle -= 1,
            byte if byte == separator && depth == 0 && angle == 0 => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

pub(super) fn find_ts_generic(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut open = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(after) = skip_local_quoted(text, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'<' if depth == 0 && open.is_none() => {
                open = Some(i);
                depth += 1;
            }
            b'<' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'=' => {}
            b'>' if depth > 0 => {
                depth -= 1;
                if depth == 0
                    && let Some(start) = open
                {
                    if i == bytes.len() - 1 {
                        return Some((text[..start].trim(), &text[start + 1..i]));
                    }
                    return None;
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

pub(super) fn parse_ts_union(parts: &[&str], aliases: &TsAliases) -> TsTypeInfo {
    let mut optional = false;
    let mut nullable = false;
    let mut parsed = Vec::new();
    let mut refs = Vec::new();
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if part == "null" {
            optional = true;
            nullable = true;
            continue;
        }
        if matches!(part, "undefined" | "void") {
            optional = true;
            continue;
        }
        let ty = parse_ts_type(part, aliases);
        for name in &ty.type_refs {
            if !refs.contains(name) {
                refs.push(name.clone());
            }
        }
        parsed.push(ty);
    }
    let mut result = if parsed.is_empty() {
        TsTypeInfo::new(SchemaType::Null)
    } else if parsed.len() == 1 {
        let mut only = parsed.remove(0);
        only.type_refs.clear();
        only
    } else if parsed
        .iter()
        .all(|ty| ty.schema_type == parsed[0].schema_type)
    {
        let mut merged = TsTypeInfo::new(parsed[0].schema_type);
        if parsed[0].item_type.is_some()
            && parsed.iter().all(|t| t.item_type == parsed[0].item_type)
        {
            merged.item_type = parsed[0].item_type;
        }
        merged
    } else {
        TsTypeInfo::new(SchemaType::Object)
    };
    result.optional |= optional;
    result.nullable |= nullable;
    result.with_refs(refs)
}

pub(super) fn parse_ts_type(text: &str, aliases: &TsAliases) -> TsTypeInfo {
    let trimmed = strip_outer_parens_ts(text);
    if trimmed.is_empty() {
        return TsTypeInfo::new(SchemaType::Object);
    }
    if matches!(trimmed, "null" | "undefined") {
        let mut info = TsTypeInfo::new(SchemaType::Null);
        info.optional = true;
        info.nullable = trimmed == "null";
        return info;
    }
    let union_parts = split_top_level_ts(trimmed, b'|');
    if union_parts.len() > 1 {
        return parse_ts_union(&union_parts, aliases);
    }
    let intersection_parts = split_top_level_ts(trimmed, b'&');
    if intersection_parts.len() > 1 {
        let mut refs = Vec::new();
        for part in intersection_parts {
            let ty = parse_ts_type(part, aliases);
            for name in ty.type_refs {
                if !refs.contains(&name) {
                    refs.push(name);
                }
            }
        }
        return TsTypeInfo::new(SchemaType::Object).with_refs(refs);
    }
    if let Some(base) = trimmed.strip_suffix("[]") {
        let inner = parse_ts_type(base, aliases);
        let mut info = TsTypeInfo::new(SchemaType::Array);
        info.item_type = Some(inner.schema_type);
        return info.with_refs(inner.type_refs);
    }
    if let Some((base, args)) = find_ts_generic(trimmed) {
        let last = base.rsplit('.').next().unwrap_or(base).trim();
        let generic_args: Vec<&str> = split_top_level_ts(args, b',')
            .into_iter()
            .map(str::trim)
            .filter(|arg| !arg.is_empty())
            .collect();
        match last {
            "Array" | "ReadonlyArray" | "Set" | "ReadonlySet" | "Iterable" | "IterableIterator" => {
                let mut info = TsTypeInfo::new(SchemaType::Array);
                if let Some(first) = generic_args.first() {
                    let inner = parse_ts_type(first, aliases);
                    info.item_type = Some(inner.schema_type);
                    return info.with_refs(inner.type_refs);
                }
                return info;
            }
            "Promise" | "Readonly" | "Partial" | "Required" | "Awaited" => {
                if let Some(first) = generic_args.first() {
                    return parse_ts_type(first, aliases);
                }
                return TsTypeInfo::new(SchemaType::Object);
            }
            "Record" | "Map" | "ReadonlyMap" | "WeakMap" | "Redis" | "Object" => {
                let mut refs = Vec::new();
                for arg in &generic_args {
                    for name in parse_ts_type(arg, aliases).type_refs {
                        if !refs.contains(&name) {
                            refs.push(name);
                        }
                    }
                }
                return TsTypeInfo::new(SchemaType::Object).with_refs(refs);
            }
            _ => {
                let mut info = TsTypeInfo::named(last.to_owned());
                let mut refs = info.type_refs.clone();
                for arg in &generic_args {
                    for name in parse_ts_type(arg, aliases).type_refs {
                        if !refs.contains(&name) {
                            refs.push(name);
                        }
                    }
                }
                info.type_refs = refs;
                return info;
            }
        }
    }
    match trimmed {
        "string" | "String" | "Date" | "RegExp" | "Buffer" | "Uint8Array" => {
            TsTypeInfo::new(SchemaType::String)
        }
        "number" | "Number" | "bigint" | "BigInt" => TsTypeInfo::new(SchemaType::Number),
        "boolean" | "Boolean" => TsTypeInfo::new(SchemaType::Boolean),
        "true" | "false" => TsTypeInfo::new(SchemaType::Boolean),
        "any" | "unknown" | "object" | "Object" | "never" => TsTypeInfo::new(SchemaType::Object),
        _ if trimmed.starts_with('\'') || trimmed.starts_with('"') || trimmed.starts_with('`') => {
            TsTypeInfo::new(SchemaType::String)
        }
        _ if trimmed
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_digit() || byte == b'-')
            && trimmed
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'_')) =>
        {
            TsTypeInfo::new(SchemaType::Number)
        }
        _ if is_simple_js_ident(trimmed) => match aliases.get(trimmed) {
            Some(alias) => alias.clone(),
            None => TsTypeInfo::named(trimmed),
        },
        _ => TsTypeInfo::new(SchemaType::Object),
    }
}

/// One raw `type Name = <rhs>` declaration (object aliases excluded: they are
/// discovered as schemas by [`scan_ts_schemas`]).
pub(super) struct RawTsAlias {
    pub(super) name: String,
    pub(super) rhs: String,
}

/// Collect non-object TypeScript type aliases from one file.
///
/// Generic aliases are skipped: their right-hand side may reference type
/// parameters that cannot be resolved without substitution.
pub(super) fn collect_ts_alias_decls(lex: &Lexed) -> Vec<RawTsAlias> {
    let masked = &lex.masked;
    let bytes = masked.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_js_ident_start(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_js_ident_byte(bytes[i]) {
            i += 1;
        }
        if &masked[start..i] != "type" || (start > 0 && bytes[start - 1] == b'.') {
            continue;
        }
        let name_start = skip_ws(masked, i);
        if name_start >= bytes.len() || !is_js_ident_start(bytes[name_start]) {
            continue;
        }
        let mut name_end = name_start + 1;
        while name_end < bytes.len() && is_js_ident_byte(bytes[name_end]) {
            name_end += 1;
        }
        let name = masked[name_start..name_end].to_owned();
        let mut pos = skip_ws(masked, name_end);
        if bytes.get(pos) == Some(&b'<') {
            // Generic alias: skip the whole declaration.
            let Some(close) = find_matching_ts_angle_masked(masked, pos) else {
                continue;
            };
            pos = skip_ws(masked, close + 1);
            if bytes.get(pos) != Some(&b'=') {
                continue;
            }
            i = skip_ws(masked, pos + 1);
            continue;
        }
        if bytes.get(pos) != Some(&b'=') {
            continue;
        }
        pos = skip_ws(masked, pos + 1);
        if bytes.get(pos) == Some(&b'{') {
            // Object alias: already discovered as a schema.
            continue;
        }
        let rhs_start = pos;
        let mut depth = 0i32;
        while pos < bytes.len() {
            let byte = bytes[pos];
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'<' => depth += 1,
                b'>' if pos > 0 && bytes[pos - 1] == b'=' => {}
                b'>' if depth > 0 => depth -= 1,
                b';' if depth == 0 => break,
                b'\n' | b'\r' if depth == 0 => {
                    let before = trim_whitespace_slice(&lex.no_comments, rhs_start, pos);
                    let mut next = pos;
                    while next < bytes.len() && bytes[next].is_ascii_whitespace() {
                        next += 1;
                    }
                    let continues = before.ends_with('|')
                        || before.ends_with('&')
                        || before.ends_with(',')
                        || before.ends_with('<')
                        || before.ends_with('(')
                        || before.ends_with('[')
                        || matches!(bytes.get(next), Some(b'|' | b'&'));
                    if !continues {
                        break;
                    }
                }
                _ => {}
            }
            pos += 1;
        }
        let rhs = trim_whitespace_slice(&lex.no_comments, rhs_start, pos);
        if !rhs.is_empty() {
            out.push(RawTsAlias {
                name,
                rhs: rhs.to_owned(),
            });
        }
        i = pos.max(i);
    }
    out
}

/// Resolve raw aliases to their parsed shapes, following alias-to-alias
/// references to a fixed point (bounded by the alias count, so cycles simply
/// keep their last named form and terminate).
pub(super) fn resolve_ts_aliases(raw: &[RawTsAlias]) -> TsAliases {
    // First declaration wins, matching schema dedupe order (files are scanned
    // in sorted order).
    let mut unique: Vec<&RawTsAlias> = Vec::new();
    let mut seen = HashSet::new();
    for alias in raw {
        if seen.insert(alias.name.as_str()) {
            unique.push(alias);
        }
    }
    let mut aliases = TsAliases::new();
    for _ in 0..=unique.len() {
        let mut changed = false;
        for alias in &unique {
            let info = parse_ts_type(&alias.rhs, &aliases);
            if aliases.get(&alias.name) != Some(&info) {
                aliases.insert(alias.name.clone(), info);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // A pure alias cycle (`type F = G; type G = F;`) has no underlying schema:
    // drop the dangling name instead of reporting it as a type_name. Cyclic
    // names are collected before any is cleared, so the result does not depend
    // on map iteration order.
    let names: Vec<String> = aliases.keys().cloned().collect();
    let mut cyclic_names = HashSet::new();
    for name in &names {
        let mut seen = HashSet::new();
        let mut path = Vec::new();
        let mut current = name.clone();
        loop {
            if !seen.insert(current.clone()) {
                cyclic_names.extend(path);
                break;
            }
            path.push(current.clone());
            match aliases
                .get(&current)
                .and_then(|info| info.type_name.clone())
            {
                Some(next) => current = next,
                None => break,
            }
        }
    }
    for name in cyclic_names {
        if let Some(info) = aliases.get_mut(&name) {
            info.type_name = None;
            info.type_refs.clear();
        }
    }
    aliases
}

pub(super) fn resolve_ts_schema_drafts(drafts: &[TsSchemaDraft]) -> Vec<TsSchemaDraft> {
    let mut by_name: HashMap<&str, &TsSchemaDraft> = HashMap::new();
    for draft in drafts {
        by_name.entry(draft.name.as_str()).or_insert(draft);
    }
    fn collect(
        name: &str,
        by_name: &HashMap<&str, &TsSchemaDraft>,
        visiting: &mut HashSet<String>,
        out: &mut Vec<TsPropertyInfo>,
    ) {
        if !visiting.insert(name.to_owned()) {
            return;
        }
        let Some(draft) = by_name.get(name) else {
            visiting.remove(name);
            return;
        };
        for base in &draft.bases {
            collect(base, by_name, visiting, out);
        }
        for prop in &draft.properties {
            if let Some(existing) = out.iter_mut().find(|p| p.name == prop.name) {
                *existing = prop.clone();
            } else {
                out.push(prop.clone());
            }
        }
        visiting.remove(name);
    }
    let mut resolved = Vec::with_capacity(drafts.len());
    for draft in drafts {
        let mut properties = Vec::new();
        let mut visiting = HashSet::new();
        for base in &draft.bases {
            collect(base, &by_name, &mut visiting, &mut properties);
        }
        for prop in &draft.properties {
            if let Some(existing) = properties.iter_mut().find(|p| p.name == prop.name) {
                *existing = prop.clone();
            } else {
                properties.push(prop.clone());
            }
        }
        resolved.push(TsSchemaDraft {
            name: draft.name.clone(),
            bases: Vec::new(),
            citation: draft.citation.clone(),
            properties,
        });
    }
    resolved
}

impl TsSchemaDraft {
    pub(super) fn into_adapter_schema(self) -> AdapterSchema {
        let mut schema =
            AdapterSchema::new(self.name, SourceKind::DeterministicStatic, self.citation);
        for property in self.properties {
            schema
                .property_metadata
                .entry(property.name.clone())
                .or_insert_with(|| property.to_metadata());
            schema
                .property_spans
                .entry(property.name.clone())
                .or_insert(property.citation);
        }
        schema
    }
}
