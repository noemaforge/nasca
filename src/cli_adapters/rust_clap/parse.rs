//! Clap derive attribute and builder-API parsing helpers.

use super::*;

// ---------------------------------------------------------------------------
// Derive item scanning
// ---------------------------------------------------------------------------

pub(super) fn scan_derive_items(
    file: &RustFileData,
    structs: &mut BTreeMap<String, DeriveStruct>,
    subcommand_enums: &mut BTreeMap<String, DeriveEnum>,
    value_enums: &mut BTreeMap<String, DeriveEnum>,
) {
    let masked = &file.lexed.masked;
    let bytes = masked.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            let attr_block_start = i;
            let mut attrs = Vec::new();
            let mut cur = i;
            while cur < bytes.len() {
                cur = skip_ws(masked, cur);
                if bytes.get(cur) == Some(&b'#')
                    && let Some((false, end)) = parse_attr_bounds(masked, cur)
                {
                    attrs.push((cur, end));
                    cur = end;
                    continue;
                }
                break;
            }
            if attrs.is_empty() {
                i += 1;
                continue;
            }
            let mut is_parser = false;
            let mut is_args = false;
            let mut is_subcommand = false;
            let mut is_value_enum = false;
            let mut command_attrs = Vec::new();
            for &(a_start, a_end) in &attrs {
                let inner = masked[a_start + 2..a_end - 1].trim();
                if let Some(rest) = strip_attr_call(inner, "derive") {
                    for item in split_top_level(rest, b',') {
                        let last = item.trim().rsplit("::").next().unwrap_or("").trim();
                        match last {
                            "Parser" => is_parser = true,
                            "Args" => is_args = true,
                            "Subcommand" => is_subcommand = true,
                            "ValueEnum" => is_value_enum = true,
                            _ => {}
                        }
                    }
                } else if let Some(rest) = strip_attr_call_range(inner, "command") {
                    let base =
                        a_start + 2 + (masked[a_start + 2..a_end - 1].find("command").unwrap_or(0));
                    let open = masked[base..a_end]
                        .find('(')
                        .map(|p| base + p + 1)
                        .unwrap_or(base);
                    let close = open + rest.len();
                    command_attrs.push((open, close));
                }
            }
            if !(is_parser || is_args || is_subcommand || is_value_enum) {
                i = cur;
                continue;
            }
            let after_vis = skip_visibility_and_modifiers(masked, cur);
            let Some((kw, kw_end)) = read_ident(masked, after_vis) else {
                i = cur;
                continue;
            };
            let Some((item_name, name_end)) = read_ident(masked, skip_ws(masked, kw_end)) else {
                i = cur;
                continue;
            };
            let Some(brace_open) = find_item_body_brace(masked, name_end) else {
                i = cur;
                continue;
            };
            let Some(brace_close) = find_matching_delim(masked, brace_open, b'{', b'}') else {
                i = cur;
                continue;
            };
            let start_line = file.lines.line_index(after_vis);
            let doc = doc_comment_above(&file.lines, file.lines.line_index(attr_block_start));
            let decl_citation = file.lines.citation(&file.rel, start_line, start_line);
            let cmd_meta = parse_command_attrs(file, &command_attrs);

            if kw == "struct" && (is_parser || is_args) {
                let fields = parse_struct_fields(file, brace_open + 1, brace_close);
                structs.entry(item_name.to_owned()).or_insert(DeriveStruct {
                    name: item_name.to_owned(),
                    is_parser,
                    command_name: cmd_meta.name,
                    about: cmd_meta.about.or(doc),
                    aliases: cmd_meta.aliases,
                    citation: decl_citation,
                    fields,
                });
            } else if kw == "enum" && (is_subcommand || is_value_enum) {
                let variants = parse_enum_variants(file, brace_open + 1, brace_close);
                let en = DeriveEnum {
                    name: item_name.to_owned(),
                    is_subcommand,
                    is_value_enum,
                    variants,
                };
                if is_subcommand {
                    subcommand_enums
                        .entry(item_name.to_owned())
                        .or_insert(DeriveEnum {
                            name: en.name.clone(),
                            is_subcommand: en.is_subcommand,
                            is_value_enum: en.is_value_enum,
                            variants: en.variants,
                        });
                } else if is_value_enum {
                    value_enums.entry(item_name.to_owned()).or_insert(en);
                }
            }
            i = brace_close + 1;
            continue;
        }
        i += 1;
    }
}

#[derive(Default)]
struct CommandAttrMeta {
    name: Option<String>,
    about: Option<String>,
    aliases: Vec<String>,
    is_subcommand: bool,
    is_flatten: bool,
}

fn parse_command_attrs(file: &RustFileData, ranges: &[(usize, usize)]) -> CommandAttrMeta {
    let mut meta = CommandAttrMeta::default();
    for &(start, end) in ranges {
        for (key, val_range) in split_attr_entries(&file.lexed.masked, start, end) {
            match key.as_str() {
                "subcommand" => meta.is_subcommand = true,
                "flatten" => meta.is_flatten = true,
                "name" => {
                    if let Some((s, _)) =
                        val_range.and_then(|(vs, _)| file.lexed.string_content_at(&file.source, vs))
                    {
                        meta.name = Some(s);
                    }
                }
                "about" | "long_about" => {
                    if let Some((s, _)) =
                        val_range.and_then(|(vs, _)| file.lexed.string_content_at(&file.source, vs))
                        && (key == "about" || meta.about.is_none())
                    {
                        meta.about = Some(s);
                    }
                }
                "alias" | "visible_alias" => {
                    if let Some((s, _)) =
                        val_range.and_then(|(vs, _)| file.lexed.string_content_at(&file.source, vs))
                    {
                        meta.aliases.push(s);
                    }
                }
                "aliases" | "visible_aliases" => {
                    if let Some((vs, ve)) = val_range {
                        meta.aliases.extend(extract_string_array(file, vs, ve));
                    }
                }
                _ => {}
            }
        }
    }
    meta
}

fn parse_struct_fields(
    file: &RustFileData,
    body_start: usize,
    body_end: usize,
) -> Vec<DeriveField> {
    let mut fields = Vec::new();
    for (seg_start, seg_end) in
        split_top_level_ranges(&file.lexed.masked, body_start, body_end, b',')
    {
        if let Some(field) = parse_one_field(file, seg_start, seg_end) {
            fields.push(field);
        }
    }
    fields
}

fn parse_one_field(file: &RustFileData, start: usize, end: usize) -> Option<DeriveField> {
    let masked = &file.lexed.masked;
    let mut cur = skip_ws(masked, start);
    if cur >= end {
        return None;
    }
    let mut command_attrs = Vec::new();
    let mut arg_attrs = Vec::new();
    let mut first_attr_pos: Option<usize> = None;
    while cur < end {
        cur = skip_ws(masked, cur);
        if masked.as_bytes().get(cur) == Some(&b'#')
            && let Some((false, attr_end)) = parse_attr_bounds(masked, cur)
        {
            if first_attr_pos.is_none() {
                first_attr_pos = Some(cur);
            }
            let inner_start = cur + 2;
            let inner_end = attr_end - 1;
            let inner = masked[inner_start..inner_end].trim();
            if inner.starts_with("command")
                && let Some(p) = masked[inner_start..inner_end].find('(')
                && let Some(close) = find_matching_delim(masked, inner_start + p, b'(', b')')
            {
                command_attrs.push((inner_start + p + 1, close));
            } else if inner.starts_with("arg")
                && let Some(p) = masked[inner_start..inner_end].find('(')
                && let Some(close) = find_matching_delim(masked, inner_start + p, b'(', b')')
            {
                arg_attrs.push((inner_start + p + 1, close));
            }
            cur = attr_end;
            continue;
        }
        break;
    }
    let field_pos = skip_visibility_and_modifiers(masked, cur);
    let (ident, ident_end) = read_ident(masked, field_pos)?;
    let colon_pos = skip_ws(masked, ident_end);
    if masked.as_bytes().get(colon_pos) != Some(&b':') {
        return None;
    }
    let ty = file.source[colon_pos + 1..end].trim().to_owned();
    let cmd_meta = parse_command_attrs(file, &command_attrs);
    let field_line = file.lines.line_index(field_pos);
    let attr_start_line = first_attr_pos.map_or(field_line, |p| file.lines.line_index(p));
    let doc = doc_comment_above(&file.lines, attr_start_line);

    let mut field = DeriveField {
        ident: ident.to_owned(),
        ty,
        is_subcommand: cmd_meta.is_subcommand,
        is_flatten: cmd_meta.is_flatten,
        skip: false,
        short: None,
        long: None,
        aliases: Vec::new(),
        env_var: None,
        default: None,
        required: None,
        global: false,
        conflicts_with: Vec::new(),
        value_enum: false,
        value_name: None,
        help: doc,
        citation: clamp_field_citation(&file.lines, &file.rel, attr_start_line, field_line),
    };

    for &(a_start, a_end) in &arg_attrs {
        for (key, val_range) in split_attr_entries(masked, a_start, a_end) {
            match key.as_str() {
                "skip" => field.skip = true,
                "global" => {
                    field.global = val_range
                        .map(|(vs, ve)| file.source[vs..ve].trim() != "false")
                        .unwrap_or(true);
                }
                "value_enum" => field.value_enum = true,
                "short" => {
                    if let Some((vs, _)) = val_range {
                        if let Some((ch, _)) = file.lexed.char_literal_at(&file.source, vs) {
                            field.short = Some(ch.to_string());
                        } else if let Some((s, _)) = file.lexed.string_content_at(&file.source, vs)
                        {
                            field.short = Some(s);
                        }
                    } else if let Some(ch) = field
                        .ident
                        .strip_prefix("r#")
                        .unwrap_or(&field.ident)
                        .chars()
                        .next()
                    {
                        field.short = Some(ch.to_string());
                    }
                }
                "long" => {
                    if let Some((vs, _)) = val_range {
                        if let Some((s, _)) = file.lexed.string_content_at(&file.source, vs) {
                            field.long = Some(s);
                        }
                    } else {
                        field.long = Some(to_kebab_case(&field.ident));
                    }
                }
                "alias" | "visible_alias" => {
                    if let Some((s, _)) =
                        val_range.and_then(|(vs, _)| file.lexed.string_content_at(&file.source, vs))
                    {
                        field.aliases.push(s);
                    }
                }
                "aliases" | "visible_aliases" => {
                    if let Some((vs, ve)) = val_range {
                        field.aliases.extend(extract_string_array(file, vs, ve));
                    }
                }
                "env" => {
                    if let Some((s, _)) =
                        val_range.and_then(|(vs, _)| file.lexed.string_content_at(&file.source, vs))
                    {
                        field.env_var = Some(s);
                    }
                }
                "default_value" => {
                    if let Some((s, _)) =
                        val_range.and_then(|(vs, _)| file.lexed.string_content_at(&file.source, vs))
                    {
                        let vt = rust_type_to_cli_type(
                            &unwrap_option_vec_box(&field.ty).0,
                            field.value_enum,
                            &BTreeMap::new(),
                        );
                        field.default = Some(parse_json_default(&s, &vt));
                    }
                }
                "default_value_t" => {
                    if let Some((vs, ve)) = val_range {
                        let raw = file.source[vs..ve].trim();
                        let vt = rust_type_to_cli_type(
                            &unwrap_option_vec_box(&field.ty).0,
                            field.value_enum,
                            &BTreeMap::new(),
                        );
                        field.default = Some(parse_json_default(raw, &vt));
                    }
                }
                "required" => {
                    if let Some((vs, ve)) = val_range {
                        field.required = Some(file.source[vs..ve].trim() == "true");
                    } else {
                        field.required = Some(true);
                    }
                }
                "conflicts_with" => {
                    if let Some((s, _)) =
                        val_range.and_then(|(vs, _)| file.lexed.string_content_at(&file.source, vs))
                    {
                        field.conflicts_with.push(s);
                    }
                }
                "conflicts_with_all" => {
                    if let Some((vs, ve)) = val_range {
                        field
                            .conflicts_with
                            .extend(extract_string_array(file, vs, ve));
                    }
                }
                "value_name" => {
                    if let Some((s, _)) =
                        val_range.and_then(|(vs, _)| file.lexed.string_content_at(&file.source, vs))
                    {
                        field.value_name = Some(s);
                    }
                }
                "help" | "long_help" => {
                    if let Some((s, _)) =
                        val_range.and_then(|(vs, _)| file.lexed.string_content_at(&file.source, vs))
                    {
                        field.help = Some(s);
                    }
                }
                _ => {}
            }
        }
    }
    Some(field)
}

fn clamp_field_citation(
    lines: &LineMap,
    rel: &str,
    attr_start: usize,
    field_line: usize,
) -> Citation {
    if field_line.saturating_sub(attr_start) <= MAX_SPAN_LINE_DIFF as usize {
        lines.citation(rel, attr_start, field_line)
    } else {
        let start = field_line.saturating_sub(MAX_SPAN_LINE_DIFF as usize);
        lines.citation(rel, start, field_line)
    }
}

fn parse_enum_variants(
    file: &RustFileData,
    body_start: usize,
    body_end: usize,
) -> Vec<DeriveVariant> {
    let mut variants = Vec::new();
    for (seg_start, seg_end) in
        split_top_level_ranges(&file.lexed.masked, body_start, body_end, b',')
    {
        if let Some(var) = parse_one_variant(file, seg_start, seg_end) {
            variants.push(var);
        }
    }
    variants
}

fn parse_one_variant(file: &RustFileData, start: usize, end: usize) -> Option<DeriveVariant> {
    let masked = &file.lexed.masked;
    let mut cur = skip_ws(masked, start);
    if cur >= end {
        return None;
    }
    let mut command_attrs = Vec::new();
    let mut value_attrs = Vec::new();
    let mut first_attr_pos: Option<usize> = None;
    while cur < end {
        cur = skip_ws(masked, cur);
        if masked.as_bytes().get(cur) == Some(&b'#')
            && let Some((false, attr_end)) = parse_attr_bounds(masked, cur)
        {
            if first_attr_pos.is_none() {
                first_attr_pos = Some(cur);
            }
            let inner_start = cur + 2;
            let inner_end = attr_end - 1;
            let inner = masked[inner_start..inner_end].trim();
            if inner.starts_with("command")
                && let Some(p) = masked[inner_start..inner_end].find('(')
                && let Some(close) = find_matching_delim(masked, inner_start + p, b'(', b')')
            {
                command_attrs.push((inner_start + p + 1, close));
            } else if inner.starts_with("value")
                && let Some(p) = masked[inner_start..inner_end].find('(')
                && let Some(close) = find_matching_delim(masked, inner_start + p, b'(', b')')
            {
                value_attrs.push((inner_start + p + 1, close));
            }
            cur = attr_end;
            continue;
        }
        break;
    }
    let var_pos = skip_ws(masked, cur);
    let (ident, ident_end) = read_ident(masked, var_pos)?;
    let cmd_meta = parse_command_attrs(file, &command_attrs);
    let mut value_name = None;
    let mut skip = false;
    for &(vs, ve) in &value_attrs {
        for (key, vr) in split_attr_entries(masked, vs, ve) {
            if key == "skip" {
                skip = true;
            } else if key == "name"
                && let Some((s, _)) =
                    vr.and_then(|(s, _)| file.lexed.string_content_at(&file.source, s))
            {
                value_name = Some(s);
            }
        }
    }
    let after = skip_ws(masked, ident_end);
    let mut payload_ty = None;
    let mut inline_fields = Vec::new();
    if masked.as_bytes().get(after) == Some(&b'(')
        && let Some(close) = find_matching_delim(masked, after, b'(', b')')
    {
        let inner = file.source[after + 1..close].trim();
        if !inner.is_empty() {
            payload_ty = Some(inner.to_owned());
        }
    } else if masked.as_bytes().get(after) == Some(&b'{')
        && let Some(close) = find_matching_delim(masked, after, b'{', b'}')
    {
        inline_fields = parse_struct_fields(file, after + 1, close);
    }

    let var_line = file.lines.line_index(var_pos);
    let attr_start_line = first_attr_pos.map_or(var_line, |p| file.lines.line_index(p));
    let doc = doc_comment_above(&file.lines, attr_start_line);
    let command_name = cmd_meta.name.unwrap_or_else(|| to_kebab_case(ident));
    Some(DeriveVariant {
        ident: ident.to_owned(),
        command_name,
        aliases: cmd_meta.aliases,
        about: cmd_meta.about.or(doc),
        value_name,
        skip,
        payload_ty,
        inline_fields,
        citation: clamp_field_citation(&file.lines, &file.rel, attr_start_line, var_line),
    })
}

// ---------------------------------------------------------------------------
// Builder API scanning
// ---------------------------------------------------------------------------

pub(super) fn scan_builder_commands(
    file: &RustFileData,
    roots: &mut Vec<BuilderCommand>,
    vars: &mut HashMap<String, BuilderCommand>,
) {
    let masked = &file.lexed.masked;
    let mut consumed_ranges: Vec<(usize, usize)> = Vec::new();
    let mut search = 0usize;
    while let Some(rel) = masked[search..].find("Command::new(") {
        let pos = search + rel;
        search = pos + "Command::new(".len();
        if consumed_ranges.iter().any(|&(s, e)| pos >= s && pos < e) {
            continue;
        }
        if is_process_command_prefix(masked, pos) {
            continue;
        }
        let Some((cmd, chain_end)) = parse_builder_command_chain(file, pos) else {
            continue;
        };
        if !looks_like_clap_builder(file, pos, chain_end, &cmd) {
            continue;
        }
        consumed_ranges.push((pos, chain_end));
        if let Some(var_name) = preceding_let_binding(masked, pos) {
            vars.insert(var_name, cmd);
        } else {
            roots.push(cmd);
        }
    }
    // Promote any unreferenced builder var that has subcommands or args into roots.
    if roots.is_empty() && !vars.is_empty() {
        let mut child_vars = HashSet::new();
        for bc in vars.values() {
            for sub in &bc.subcommands {
                if let BuilderSubRef::Var(name) = sub {
                    child_vars.insert(name.clone());
                }
            }
        }
        let mut root_candidates: Vec<_> = vars
            .iter()
            .filter(|(k, _)| !child_vars.contains(*k))
            .collect();
        root_candidates.sort_by_key(|(k, bc)| (std::cmp::Reverse(bc.subcommands.len()), *k));
        if let Some((_, bc)) = root_candidates.first() {
            roots.push(clone_builder_command(bc));
        }
    }
}

fn clone_builder_command(bc: &BuilderCommand) -> BuilderCommand {
    BuilderCommand {
        name: bc.name.clone(),
        about: bc.about.clone(),
        aliases: bc.aliases.clone(),
        args: bc
            .args
            .iter()
            .map(|a| BuilderArg {
                id: a.id.clone(),
                short: a.short.clone(),
                long: a.long.clone(),
                aliases: a.aliases.clone(),
                env_var: a.env_var.clone(),
                default: a.default.clone(),
                required: a.required,
                repeatable: a.repeatable,
                value_type: a.value_type.clone(),
                conflicts_with: a.conflicts_with.clone(),
                value_name: a.value_name.clone(),
                help: a.help.clone(),
                citation: a.citation.clone(),
            })
            .collect(),
        subcommands: bc
            .subcommands
            .iter()
            .map(|s| match s {
                BuilderSubRef::Inline(c) => {
                    BuilderSubRef::Inline(Box::new(clone_builder_command(c)))
                }
                BuilderSubRef::Var(v) => BuilderSubRef::Var(v.clone()),
            })
            .collect(),
        citation: bc.citation.clone(),
    }
}

fn looks_like_clap_builder(
    file: &RustFileData,
    start: usize,
    end: usize,
    cmd: &BuilderCommand,
) -> bool {
    let tail = &file.lexed.masked[start..end];
    if tail.contains(".output(")
        || tail.contains(".status(")
        || tail.contains(".spawn(")
        || tail.contains(".current_dir(")
    {
        return false;
    }
    let has_clap_method = cmd.about.is_some()
        || !cmd.subcommands.is_empty()
        || !cmd.args.is_empty()
        || file.lexed.masked[..start].trim_end().ends_with("clap::");
    let file_mentions_clap = file.lexed.masked.contains("clap::")
        || file.lexed.masked.contains("use clap")
        || file.lexed.masked.contains("Arg::new(");
    has_clap_method && file_mentions_clap
}

fn preceding_let_binding(masked: &str, cmd_pos: usize) -> Option<String> {
    let before = masked[..cmd_pos].trim_end();
    let before = before.strip_suffix('=')?.trim_end();
    let stmt = before
        .rsplit([';', '{'])
        .next()
        .unwrap_or(before)
        .trim_end();
    // Skip type annotation `let foo: Command =` within this statement only.
    let ident_part = stmt.split(':').next()?.trim_end();
    let tokens: Vec<&str> = ident_part.split_whitespace().collect();
    let len = tokens.len();
    if len >= 2
        && (tokens[len - 2] == "let"
            || (len >= 3 && tokens[len - 3] == "let" && tokens[len - 2] == "mut"))
    {
        return Some(tokens[len - 1].to_owned());
    }
    None
}

fn parse_builder_command_chain(
    file: &RustFileData,
    start: usize,
) -> Option<(BuilderCommand, usize)> {
    let masked = &file.lexed.masked;
    let open = start + "Command::new".len();
    let open = skip_ws(masked, open);
    let close = find_matching_delim(masked, open, b'(', b')')?;
    let (name, _) = file.lexed.string_content_at(&file.source, open + 1)?;
    let cmd_line = file.lines.line_index(start);
    let mut cmd = BuilderCommand {
        name,
        about: None,
        aliases: Vec::new(),
        args: Vec::new(),
        subcommands: Vec::new(),
        citation: file.lines.citation(&file.rel, cmd_line, cmd_line),
    };
    let mut cur = close + 1;
    loop {
        let dot = skip_ws(masked, cur);
        if masked.as_bytes().get(dot) != Some(&b'.') {
            break;
        }
        let Some((method, method_end)) = read_ident(masked, skip_ws(masked, dot + 1)) else {
            break;
        };
        let m_open = skip_ws(masked, method_end);
        if masked.as_bytes().get(m_open) != Some(&b'(') {
            break;
        }
        let Some(m_close) = find_matching_delim(masked, m_open, b'(', b')') else {
            break;
        };
        match method {
            "about" | "long_about" => {
                if let Some((s, _)) = file.lexed.string_content_at(&file.source, m_open + 1)
                    && (method == "about" || cmd.about.is_none())
                {
                    cmd.about = Some(s);
                }
            }
            "alias" | "visible_alias" => {
                if let Some((s, _)) = file.lexed.string_content_at(&file.source, m_open + 1) {
                    cmd.aliases.push(s);
                }
            }
            "aliases" | "visible_aliases" => {
                cmd.aliases
                    .extend(extract_string_array(file, m_open + 1, m_close));
            }
            "arg" => {
                if let Some(arg) = parse_builder_arg_in_range(file, m_open + 1, m_close) {
                    cmd.args.push(arg);
                }
            }
            "args" => {
                let inner = skip_ws(masked, m_open + 1);
                if masked.as_bytes().get(inner) == Some(&b'[')
                    && let Some(arr_close) = find_matching_delim(masked, inner, b'[', b']')
                {
                    for (es, ee) in split_top_level_ranges(masked, inner + 1, arr_close, b',') {
                        if let Some(arg) = parse_builder_arg_in_range(file, es, ee) {
                            cmd.args.push(arg);
                        }
                    }
                }
            }
            "subcommand" => {
                let inner = skip_ws(masked, m_open + 1);
                if let Some(rel) = masked[inner..m_close].find("Command::new(") {
                    if let Some((sub, _)) = parse_builder_command_chain(file, inner + rel) {
                        cmd.subcommands.push(BuilderSubRef::Inline(Box::new(sub)));
                    }
                } else if let Some((var_name, _)) = read_ident(masked, inner) {
                    cmd.subcommands
                        .push(BuilderSubRef::Var(var_name.to_owned()));
                }
            }
            "subcommands" => {
                let inner = skip_ws(masked, m_open + 1);
                if masked.as_bytes().get(inner) == Some(&b'[')
                    && let Some(arr_close) = find_matching_delim(masked, inner, b'[', b']')
                {
                    for (es, ee) in split_top_level_ranges(masked, inner + 1, arr_close, b',') {
                        let s = skip_ws(masked, es);
                        if let Some(rel) = masked[s..ee].find("Command::new(") {
                            if let Some((sub, _)) = parse_builder_command_chain(file, s + rel) {
                                cmd.subcommands.push(BuilderSubRef::Inline(Box::new(sub)));
                            }
                        } else if let Some((var_name, _)) = read_ident(masked, s) {
                            cmd.subcommands
                                .push(BuilderSubRef::Var(var_name.to_owned()));
                        }
                    }
                }
            }
            _ => {}
        }
        cur = m_close + 1;
    }
    Some((cmd, cur))
}

fn parse_builder_arg_in_range(file: &RustFileData, start: usize, end: usize) -> Option<BuilderArg> {
    let masked = &file.lexed.masked;
    let rel = masked[start..end].find("Arg::new(")?;
    let arg_start = start + rel;
    let open = skip_ws(masked, arg_start + "Arg::new".len());
    let close = find_matching_delim(masked, open, b'(', b')')?;
    let (id, _) = file.lexed.string_content_at(&file.source, open + 1)?;
    let mut arg = BuilderArg {
        id,
        short: None,
        long: None,
        aliases: Vec::new(),
        env_var: None,
        default: None,
        required: None,
        repeatable: false,
        value_type: CliValueType::String,
        conflicts_with: Vec::new(),
        value_name: None,
        help: None,
        citation: Citation {
            file: file.rel.clone(),
            start_line: 1,
            end_line: 1,
            snippet: String::new(),
        },
    };
    let mut cur = close + 1;
    while cur < end {
        let dot = skip_ws(masked, cur);
        if dot >= end || masked.as_bytes().get(dot) != Some(&b'.') {
            break;
        }
        let Some((method, method_end)) = read_ident(masked, skip_ws(masked, dot + 1)) else {
            break;
        };
        let m_open = skip_ws(masked, method_end);
        if masked.as_bytes().get(m_open) != Some(&b'(') {
            break;
        }
        let Some(m_close) = find_matching_delim(masked, m_open, b'(', b')') else {
            break;
        };
        match method {
            "short" => {
                if let Some((ch, _)) = file.lexed.char_literal_at(&file.source, m_open + 1) {
                    arg.short = Some(ch.to_string());
                } else if let Some((s, _)) = file.lexed.string_content_at(&file.source, m_open + 1)
                {
                    arg.short = Some(s);
                }
            }
            "long" => {
                if let Some((s, _)) = file.lexed.string_content_at(&file.source, m_open + 1) {
                    arg.long = Some(s);
                }
            }
            "alias" | "visible_alias" => {
                if let Some((s, _)) = file.lexed.string_content_at(&file.source, m_open + 1) {
                    arg.aliases.push(s);
                }
            }
            "aliases" | "visible_aliases" => {
                arg.aliases
                    .extend(extract_string_array(file, m_open + 1, m_close));
            }
            "env" => {
                if let Some((s, _)) = file.lexed.string_content_at(&file.source, m_open + 1) {
                    arg.env_var = Some(s);
                }
            }
            "default_value" => {
                if let Some((s, _)) = file.lexed.string_content_at(&file.source, m_open + 1) {
                    arg.default = Some(parse_json_default(&s, &arg.value_type));
                }
            }
            "required" => {
                arg.required = Some(file.source[m_open + 1..m_close].trim() == "true");
            }
            "conflicts_with" => {
                if let Some((s, _)) = file.lexed.string_content_at(&file.source, m_open + 1) {
                    arg.conflicts_with.push(s);
                }
            }
            "conflicts_with_all" => {
                arg.conflicts_with
                    .extend(extract_string_array(file, m_open + 1, m_close));
            }
            "value_name" => {
                if let Some((s, _)) = file.lexed.string_content_at(&file.source, m_open + 1) {
                    arg.value_name = Some(s);
                }
            }
            "help" | "long_help" => {
                if let Some((s, _)) = file.lexed.string_content_at(&file.source, m_open + 1) {
                    arg.help = Some(s);
                }
            }
            "action" => {
                let raw_action = file.source[m_open + 1..m_close].trim();
                if raw_action.contains("SetTrue") || raw_action.contains("SetFalse") {
                    arg.value_type = CliValueType::Bool;
                } else if raw_action.contains("Count") {
                    arg.value_type = CliValueType::Int;
                    arg.repeatable = true;
                } else if raw_action.contains("Append") {
                    arg.repeatable = true;
                }
            }
            _ => {}
        }
        cur = m_close + 1;
    }
    let start_line = file.lines.line_index(arg_start);
    let end_line = file.lines.line_index(cur.saturating_sub(1));
    arg.citation = file.lines.citation(&file.rel, start_line, end_line);
    Some(arg)
}
