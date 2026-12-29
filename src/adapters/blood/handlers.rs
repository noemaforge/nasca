//! Handler resolution and schema seed extraction.

use super::*;

pub(super) struct ResolvedHandler {
    pub(super) citation: Citation,
    pub(super) seeds: Vec<String>,
    pub(super) seed_unknown: bool,
    pub(super) nearby_schema_spans: BTreeMap<String, Citation>,
}

pub(super) fn resolve_handler(
    files: &[ParsedFile],
    fns: &[FnDecl],
    dispatches: &[DispatchTarget],
    schema_spans: &HashMap<String, Citation>,
    known_schemas: &HashSet<String>,
    route: &RawRoute,
) -> ResolvedHandler {
    let file = &files[route.file_idx];
    let matched_fn: Option<&FnDecl> = match &route.handler_target {
        HandlerTarget::ServiceMethod {
            service,
            method_name,
            fallback,
        } => {
            let found = find_service_layer_fn(files, fns, route.file_idx, service, method_name);
            if let Some(decl) = found {
                Some(decl)
            } else {
                let stripped =
                    strip_comments_in(&fallback.snippet, AnchorLanguage::Other(Family::Blood));
                let ret = stripped
                    .split("->")
                    .nth(1)
                    .map(|after| slice_return_type(after.trim_start()))
                    .unwrap_or("");
                let mut seeds = Vec::new();
                for type_ref in map_blood_type(ret).type_refs {
                    if known_schemas.contains(&type_ref) {
                        seeds.push(type_ref);
                    }
                }
                seeds.sort();
                seeds.dedup();
                let nearby_schema_spans = collect_nearby(&seeds, schema_spans);
                let seed_unknown = seeds.is_empty();
                return ResolvedHandler {
                    citation: fallback.clone(),
                    seeds,
                    seed_unknown,
                    nearby_schema_spans,
                };
            }
        }
        HandlerTarget::FunctionName { name } => find_fn_by_name(files, fns, route.file_idx, name),
        HandlerTarget::EnumVariant { enum_name, variant } => {
            match find_dispatch(files, dispatches, route.file_idx, enum_name, variant) {
                Some(target) => {
                    let mut found = None;
                    for callee in &target.callees {
                        if let Some(decl) = find_fn_by_name(files, fns, target.file_idx, callee) {
                            found = Some(decl);
                            break;
                        }
                    }
                    if found.is_none() {
                        // Match arm exists (e.g., SSE `.Events` / `.Snapshot`) but calls no local handler fn.
                        let arm_file = &files[target.file_idx];
                        let (mut seeds, opaque) = extract_seeds_from_slice(
                            &arm_file.code[target.arm_start..target.arm_end],
                            known_schemas,
                        );
                        seeds.sort();
                        seeds.dedup();
                        let nearby = collect_nearby(&seeds, schema_spans);
                        let seed_unknown = seeds.is_empty() && (opaque || !target.is_delegation);
                        return ResolvedHandler {
                            citation: arm_file.citation(target.arm_line, target.arm_end_line),
                            seeds,
                            seed_unknown,
                            nearby_schema_spans: nearby,
                        };
                    }
                    found
                }
                None => None,
            }
        }
        HandlerTarget::Inline { start, end } => {
            let (mut seeds, opaque) =
                extract_seeds_from_slice(&file.code[*start..*end], known_schemas);
            seeds.sort();
            seeds.dedup();
            let nearby = collect_nearby(&seeds, schema_spans);
            let seed_unknown = opaque && seeds.is_empty();
            return ResolvedHandler {
                citation: route.operation_citation.clone(),
                seeds,
                seed_unknown,
                nearby_schema_spans: nearby,
            };
        }
    };

    let Some(decl) = matched_fn else {
        return ResolvedHandler {
            citation: route.operation_citation.clone(),
            seeds: Vec::new(),
            seed_unknown: true,
            nearby_schema_spans: BTreeMap::new(),
        };
    };

    let hfile = &files[decl.file_idx];
    let citation = hfile.citation(decl.decl_start_line, decl.decl_end_line);
    let mut seeds = Vec::new();
    let mut opaque = false;

    let (sig_seeds, sig_opaque) =
        extract_seeds_from_slice(&hfile.code[decl.sig_start..decl.sig_end], known_schemas);
    seeds.extend(sig_seeds);
    opaque |= sig_opaque;

    if let (Some(open), Some(close)) = (decl.body_open, decl.body_close) {
        let (body_seeds, body_opaque) =
            extract_seeds_from_slice(&hfile.code[open + 1..close], known_schemas);
        seeds.extend(body_seeds);
        opaque |= body_opaque;
    } else {
        opaque = true;
    }

    seeds.sort();
    seeds.dedup();
    let nearby_schema_spans = collect_nearby(&seeds, schema_spans);
    let seed_unknown = opaque && seeds.is_empty();
    ResolvedHandler {
        citation,
        seeds,
        seed_unknown,
        nearby_schema_spans,
    }
}

pub(super) fn find_service_layer_fn<'a>(
    files: &[ParsedFile],
    fns: &'a [FnDecl],
    origin_file: usize,
    service: &str,
    method_name: &str,
) -> Option<&'a FnDecl> {
    let origin_ns = files[origin_file].namespace.as_deref();
    // Same file first.
    if let Some(decl) = fns.iter().find(|d| {
        d.file_idx == origin_file
            && d.layer_service.as_deref() == Some(service)
            && d.name == method_name
    }) {
        return Some(decl);
    }
    // Same namespace next.
    if let Some(ns) = origin_ns
        && let Some(decl) = fns.iter().find(|d| {
            files[d.file_idx].namespace.as_deref() == Some(ns)
                && d.layer_service.as_deref() == Some(service)
                && d.name == method_name
        })
    {
        return Some(decl);
    }
    // Anywhere in repo.
    fns.iter()
        .find(|d| d.layer_service.as_deref() == Some(service) && d.name == method_name)
}

pub(super) fn find_fn_by_name<'a>(
    files: &[ParsedFile],
    fns: &'a [FnDecl],
    origin_file: usize,
    name: &str,
) -> Option<&'a FnDecl> {
    let origin_ns = files[origin_file].namespace.as_deref();
    if let Some(decl) = fns
        .iter()
        .find(|d| d.file_idx == origin_file && d.layer_service.is_none() && d.name == name)
    {
        return Some(decl);
    }
    if let Some(ns) = origin_ns
        && let Some(decl) = fns.iter().find(|d| {
            files[d.file_idx].namespace.as_deref() == Some(ns)
                && d.layer_service.is_none()
                && d.name == name
        })
    {
        return Some(decl);
    }
    fns.iter()
        .find(|d| d.layer_service.is_none() && d.name == name)
}

pub(super) fn find_dispatch<'a>(
    files: &[ParsedFile],
    dispatches: &'a [DispatchTarget],
    origin_file: usize,
    enum_name: &str,
    variant: &str,
) -> Option<&'a DispatchTarget> {
    let origin_ns = files[origin_file].namespace.as_deref();
    // Prefer non-delegating arm in same file.
    if let Some(target) = dispatches.iter().find(|d| {
        d.file_idx == origin_file
            && d.enum_name == enum_name
            && d.variant == variant
            && !d.is_delegation
    }) {
        return Some(target);
    }
    // Prefer non-delegating arm in same namespace.
    if let Some(ns) = origin_ns
        && let Some(target) = dispatches.iter().find(|d| {
            files[d.file_idx].namespace.as_deref() == Some(ns)
                && d.enum_name == enum_name
                && d.variant == variant
                && !d.is_delegation
        })
    {
        return Some(target);
    }
    // Fallback to any matching arm (including delegation).
    dispatches
        .iter()
        .find(|d| d.file_idx == origin_file && d.enum_name == enum_name && d.variant == variant)
        .or_else(|| {
            dispatches
                .iter()
                .find(|d| d.enum_name == enum_name && d.variant == variant)
        })
}

pub(super) fn collect_nearby(
    seeds: &[String],
    schema_spans: &HashMap<String, Citation>,
) -> BTreeMap<String, Citation> {
    let mut nearby = BTreeMap::new();
    for seed in seeds {
        if let Some(span) = schema_spans.get(seed) {
            nearby.insert(seed.clone(), span.clone());
        }
    }
    nearby
}

pub(super) fn extract_seeds_from_slice(
    code: &str,
    known_schemas: &HashSet<String>,
) -> (Vec<String>, bool) {
    let mut seeds = Vec::new();
    let mut opaque = false;
    let bytes = code.as_bytes();

    // 1. Struct literal constructions `TypeName { ... }` matching known `@derive(std.Json)` structs.
    //    Also catch explicit generic type arguments `decode<TypeName>(`, `encode_json<TypeName>(`,
    //    `json_line<TypeName>(`, and `Vec<TypeName>`.
    let mut pos = 0usize;
    while pos < bytes.len() {
        if is_ident_start(bytes[pos]) && is_word_boundary_before(code, pos) {
            let Some((ident, end)) = read_ident(code, pos) else {
                pos += 1;
                continue;
            };
            let after = skip_ws(code, end);
            // Struct literal `TypeName {` (skipping control keywords).
            if bytes.get(after) == Some(&b'{')
                && known_schemas.contains(ident)
                && !matches!(
                    ident,
                    "if" | "else"
                        | "while"
                        | "for"
                        | "match"
                        | "loop"
                        | "try"
                        | "catch"
                        | "fn"
                        | "struct"
                        | "enum"
                        | "layer"
                        | "service"
                        | "needs"
                        | "fails"
                        | "provide"
                        | "scope"
                        | "all"
                        | "fork"
                        | "move"
                        | "let"
                        | "return"
                )
            {
                seeds.push(ident.to_owned());
            }
            // Explicit generic argument `<T>` on decode/encode/json_line/Vec.
            if bytes.get(after) == Some(&b'<')
                && matches!(
                    ident,
                    "decode" | "encode" | "encode_json" | "json_line" | "Vec"
                )
                && let Some(close) = find_matching(code, after, b'<', b'>')
            {
                let inner = code[after + 1..close].trim();
                for type_ref in map_blood_type(inner).type_refs {
                    if known_schemas.contains(&type_ref) {
                        seeds.push(type_ref);
                    }
                }
            }
            // Opaque JSON call without direct inline type info.
            if bytes.get(after) == Some(&b'(')
                && (matches!(ident, "json_line" | "encode_json")
                    || (matches!(ident, "decode" | "encode")
                        && code[..pos].trim_end().ends_with("std.json.")))
            {
                opaque = true;
            }
            pos = end;
            continue;
        }
        pos += 1;
    }

    // 2. Named return types matching known schemas (`-> TypeName` / `-> Vec<TypeName>`).
    let mut arrow_off = 0usize;
    while let Some(rel) = code[arrow_off..].find("->") {
        let after = skip_ws(code, arrow_off + rel + 2);
        let ty = slice_return_type(&code[after..]);
        for type_ref in map_blood_type(ty).type_refs {
            if known_schemas.contains(&type_ref) {
                seeds.push(type_ref);
            }
        }
        arrow_off = arrow_off + rel + 2;
    }

    (seeds, opaque)
}

/// Slice a Blood return type starting right after `->`, stopping before
/// top-level delimiters (`{`, `\n`, `,`, `)`, `;`) or an inline `fails` /
/// `needs` effect clause at a word boundary without truncating multi-argument
/// generics/tuples (`Map<str, PieceView>`, `(PieceView, u64)`) or type names
/// such as `FailsReport` or `NeedsReview`.
pub(super) fn slice_return_type(code: &str) -> &str {
    let bytes = code.as_bytes();
    let mut angle = 0usize;
    let mut bracket = 0usize;
    let mut paren = 0usize;
    let mut pos = 0usize;
    while pos < bytes.len() {
        match bytes[pos] {
            b'<' => angle += 1,
            b'>' if pos == 0 || bytes[pos - 1] != b'=' => angle = angle.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'(' => paren += 1,
            b')' => {
                if paren == 0 && angle == 0 && bracket == 0 {
                    return code[..pos].trim();
                }
                paren = paren.saturating_sub(1);
            }
            b'{' | b'\n' | b',' | b';' if angle == 0 && bracket == 0 && paren == 0 => {
                return code[..pos].trim();
            }
            _ if angle == 0
                && bracket == 0
                && paren == 0
                && pos > 0
                && bytes[pos - 1].is_ascii_whitespace() =>
            {
                for kw in ["fails", "needs"] {
                    let end = pos + kw.len();
                    if code[pos..].starts_with(kw)
                        && (end == code.len()
                            || bytes[end].is_ascii_whitespace()
                            || bytes[end] == b'{')
                    {
                        return code[..pos].trim();
                    }
                }
            }
            _ => {}
        }
        pos += 1;
    }
    code.trim()
}
