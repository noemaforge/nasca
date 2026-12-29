use std::collections::BTreeMap;

use super::CodeLiteral;

pub(super) fn normalize_long_flag(raw: &str) -> &str {
    raw.strip_prefix("--")
        .or_else(|| raw.strip_prefix('-'))
        .unwrap_or(raw)
        .trim()
}

pub(super) fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(super) fn is_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

pub(super) fn next_char(s: &str, idx: usize) -> usize {
    idx + s[idx..].chars().next().map_or(1, char::len_utf8)
}

pub(super) fn left_boundary(s: &str, idx: usize) -> bool {
    s[..idx]
        .chars()
        .next_back()
        .is_none_or(|c| !is_ident_char(c))
}

pub(super) fn right_boundary(s: &str, end: usize) -> bool {
    s[end..].chars().next().is_none_or(|c| !is_ident_char(c))
}

pub(super) fn prev_non_ws(bytes: &[u8], before: usize) -> Option<usize> {
    let mut i = before;
    while i > 0 {
        i -= 1;
        if !bytes[i].is_ascii_whitespace() {
            return Some(i);
        }
    }
    None
}

pub(super) fn contains_bounded_ident(text: &str, ident: &str) -> bool {
    if ident.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(rel) = text[start..].find(ident) {
        let idx = start + rel;
        let end = idx + ident.len();
        if left_boundary(text, idx) && right_boundary(text, end) {
            return true;
        }
        start = next_char(text, idx);
    }
    false
}

pub(super) fn contains_bounded_path(text: &str, path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(rel) = text[start..].find(path) {
        let idx = start + rel;
        let end = idx + path.len();
        if left_boundary(text, idx) && right_boundary(text, end) {
            return true;
        }
        start = next_char(text, idx);
    }
    false
}

pub(super) fn contains_channel_token(text: &str, tok: &str) -> bool {
    if tok.ends_with('(') || tok.ends_with('!') {
        let mut start = 0;
        while let Some(rel) = text[start..].find(tok) {
            let idx = start + rel;
            if left_boundary(text, idx) {
                return true;
            }
            start = next_char(text, idx);
        }
        false
    } else {
        contains_bounded_path(text, tok)
    }
}

/// Name of the callee whose `(` directly opens before `lit_start` (possibly
/// after earlier arguments inside the same paren group).
pub(super) fn enclosing_call_name(code: &str, pos: usize) -> Option<&str> {
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    let mut i = pos;
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' => depth += 1,
            b'(' if depth > 0 => depth -= 1,
            b'(' => return read_callee_before_paren(code, i),
            _ => {}
        }
    }
    None
}

/// Callee whose argument list immediately contains `pos` (no intervening `,`
/// at depth 0? Actually works for any direct arg of the innermost `(`).
pub(super) fn immediate_callee(code: &str, pos: usize) -> Option<&str> {
    enclosing_call_name(code, pos)
}

fn read_callee_before_paren(code: &str, open_paren: usize) -> Option<&str> {
    let bytes = code.as_bytes();
    let mut end = open_paren;
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 {
        let b = bytes[start - 1];
        if is_ident_byte(b) || matches!(b, b'.' | b':' | b'!') {
            start -= 1;
        } else {
            break;
        }
    }
    let name = code[start..end].trim_start_matches('.');
    (!name.is_empty()).then_some(name)
}

pub(super) fn call_arg_index(code: &str, pos: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    let mut commas = 0usize;
    let mut i = pos;
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b')' | b']' | b'}' => depth += 1,
            b'(' if depth == 0 => return Some(commas),
            b'(' | b'[' | b'{' => depth -= 1,
            b',' if depth == 0 => commas += 1,
            _ => {}
        }
    }
    None
}

pub(super) fn is_first_call_arg(code: &str, pos: usize) -> bool {
    call_arg_index(code, pos) == Some(0)
}

pub(super) fn preceding_key(code: &str, pos: usize) -> Option<&str> {
    let bytes = code.as_bytes();
    let sep = prev_non_ws(bytes, pos)?;
    if !matches!(bytes[sep], b'=' | b':') {
        return None;
    }
    if bytes[sep] == b'=' && sep > 0 && matches!(bytes[sep - 1], b'=' | b'!' | b'<' | b'>') {
        return None;
    }
    let mut end = sep;
    while end > 0 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    (start < end).then_some(&code[start..end])
}

pub(super) fn preceding_list_key(code: &str, pos: usize) -> Option<&str> {
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    let mut i = pos;
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b']' => depth += 1,
            b'[' if depth == 0 => return preceding_key(code, i),
            b'[' => depth -= 1,
            _ => {}
        }
    }
    None
}

pub(super) fn in_attr_named(code: &str, pos: usize, names: &[&str]) -> bool {
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    let mut i = pos;
    while i > 0 {
        i -= 1;
        match bytes[i] {
            b']' => depth += 1,
            b'[' if depth == 0 => {
                if i > 0
                    && (bytes[i - 1] == b'#'
                        || (i > 1 && bytes[i - 1] == b'!' && bytes[i - 2] == b'#'))
                {
                    let body = code[i + 1..].trim_start();
                    let attr_name_len = body
                        .find(|c: char| !c.is_alphanumeric() && c != '_')
                        .unwrap_or(body.len());
                    return names.contains(&&body[..attr_name_len]);
                }
                return false;
            }
            b'[' => depth -= 1,
            _ => {}
        }
    }
    false
}

pub(super) fn is_dispatch_comparison(code: &str, start: usize, end: usize) -> bool {
    let before = code[..start].trim_end();
    let after = code[end..].trim_start();
    if before.ends_with("==")
        || before.ends_with("!=")
        || before.ends_with("case")
        || before.ends_with("starts_with(")
        || before.ends_with("strip_prefix(")
        || before.ends_with("startsWith(")
        || before.ends_with("equals(")
        || before.ends_with("eql(")
        || before.ends_with("eql(u8,")
        || before.ends_with("match")
    {
        return true;
    }
    if after.starts_with("=>") || after.starts_with(':') && before.contains("case") {
        return true;
    }
    if after.starts_with("==") || after.starts_with("!=") {
        return true;
    }
    // `std.mem.eql(u8, arg, "--flag")` — `eql` anywhere as immediate callee.
    if let Some(callee) = immediate_callee(code, start) {
        let short_c = callee.rsplit(['.', ':']).next().unwrap_or(callee);
        if matches!(
            short_c,
            "eql" | "startsWith" | "starts_with" | "strip_prefix" | "equals" | "strcmp"
        ) {
            return true;
        }
    }
    false
}

pub(super) fn is_bracket_index_of(code: &str, pos: usize, receivers: &[&str]) -> bool {
    let bytes = code.as_bytes();
    let Some(open) = prev_non_ws(bytes, pos) else {
        return false;
    };
    if bytes[open] != b'[' {
        return false;
    }
    let before = code[..open].trim_end();
    receivers
        .iter()
        .any(|recv| before.ends_with(recv) && left_boundary(before, before.len() - recv.len()))
}

pub(super) fn is_config_lookup_call(code: &str, pos: usize) -> bool {
    let Some(callee) = immediate_callee(code, pos) else {
        return false;
    };
    let short_c = callee.rsplit(['.', ':']).next().unwrap_or(callee);
    matches!(
        callee,
        "viper.Get"
            | "viper.GetString"
            | "viper.GetInt"
            | "viper.GetBool"
            | "viper.GetFloat64"
            | "viper.GetStringSlice"
            | "viper.SetDefault"
            | "viper.BindPFlag"
            | "viper.IsSet"
            | "config.get"
            | "cfg.get"
            | "settings.get"
            | "conf.get"
    ) || matches!(
        short_c,
        "get_config" | "getConfig" | "SetDefault" | "BindPFlag"
    )
}

pub(super) fn is_quoted_object_key(code: &str, lit_end: usize) -> bool {
    let rest = code[lit_end..].trim_start();
    rest.starts_with(':') && !rest.starts_with("::")
}

pub(super) fn has_chained_key_literals(
    literals: &[CodeLiteral],
    code: &str,
    key_path: &[String],
) -> bool {
    let mut matched = 0usize;
    for lit in literals {
        if lit.value == key_path[matched]
            && prev_non_ws(code.as_bytes(), lit.start)
                .is_some_and(|idx| code.as_bytes()[idx] == b'[')
        {
            matched += 1;
            if matched == key_path.len() {
                return true;
            }
        }
    }
    false
}

pub(super) fn go_struct_tag_has_key(tag: &str, key: &str) -> bool {
    for prefix in ["json:\"", "toml:\"", "yaml:\"", "mapstructure:\""] {
        let mut search = 0;
        while let Some(rel) = tag[search..].find(prefix) {
            let start = search + rel + prefix.len();
            if let Some(end_rel) = tag[start..].find('"') {
                let value = &tag[start..start + end_rel];
                if value.split(',').next().unwrap_or("") == key {
                    return true;
                }
                search = start + end_rel + 1;
            } else {
                break;
            }
        }
    }
    false
}

pub(super) fn flag_spec_contains_long(spec: &str, long: &str) -> bool {
    let target = format!("--{long}");
    for raw_tok in spec.split(|c: char| c.is_whitespace() || c == ',' || c == '|' || c == '/') {
        let tok = raw_tok.trim_end_matches('=');
        let tok = tok.split('=').next().unwrap_or(tok);
        if tok == target {
            return true;
        }
        // `--no-foo` pair when spec is `--foo/--no-foo` already split on `/`.
    }
    false
}

pub(super) fn flag_spec_contains_short(spec: &str, ch: char) -> bool {
    let target = format!("-{ch}");
    spec.split(|c: char| c.is_whitespace() || c == ',' || c == '|')
        .any(|tok| tok == target)
}

pub(super) fn positional_token_matches(val: &str, name: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_matches(['<', '>', '[', ']'])
            .trim_end_matches("...")
            .to_ascii_lowercase()
            .replace('-', "_")
    };
    !norm(val).is_empty() && norm(val) == norm(name)
}

pub(super) fn usage_has_positional(usage: &str, name: &str) -> bool {
    let target_norm = name.to_ascii_lowercase().replace('-', "_");
    usage.split_whitespace().skip(1).any(|tok| {
        if (tok.starts_with('<') && tok.ends_with('>'))
            || (tok.starts_with('[') && tok.ends_with(']'))
        {
            let inner = tok
                .trim_matches(['<', '>', '[', ']'])
                .trim_end_matches("...")
                .to_ascii_lowercase()
                .replace('-', "_");
            inner == target_norm
        } else {
            false
        }
    })
}

pub(super) fn has_command_marker(code: &str) -> bool {
    [
        "Command",
        "Subcommand",
        "command",
        "subcommand",
        "cobra",
        "click",
        "typer",
        "argparse",
    ]
    .iter()
    .any(|tok| contains_bounded_ident(code, tok))
}

pub(super) fn has_flag_marker(code: &str) -> bool {
    [
        "Arg",
        "flag",
        "Flag",
        "Flags",
        "option",
        "Option",
        "arg",
        "clap",
        "structopt",
    ]
    .iter()
    .any(|tok| contains_bounded_ident(code, tok))
}

pub(super) fn is_go_flag_callee(callee: &str) -> bool {
    let short_c = callee.rsplit('.').next().unwrap_or(callee);
    callee.contains("flag.")
        || callee.contains("Flags().")
        || callee.contains("PersistentFlags().")
        || matches!(
            short_c,
            "Bool"
                | "BoolP"
                | "String"
                | "StringP"
                | "Int"
                | "IntP"
                | "Int64"
                | "Int64P"
                | "Uint"
                | "UintP"
                | "Float64"
                | "Float64P"
                | "Duration"
                | "DurationP"
                | "StringSlice"
                | "StringSliceP"
                | "StringArray"
                | "StringArrayP"
                | "Count"
                | "CountP"
                | "Var"
                | "VarP"
        )
}

pub(super) fn is_go_flag_p_callee(callee: &str) -> bool {
    let short_c = callee.rsplit('.').next().unwrap_or(callee);
    short_c.ends_with('P') && !short_c.contains("Var") && is_go_flag_callee(callee)
}

pub(super) fn is_go_flag_var_callee(callee: &str) -> bool {
    let short_c = callee.rsplit('.').next().unwrap_or(callee);
    short_c.ends_with("Var") || short_c.ends_with("VarP")
}

pub(super) fn is_go_flag_var_p_callee(callee: &str) -> bool {
    let short_c = callee.rsplit('.').next().unwrap_or(callee);
    short_c.ends_with("VarP")
}

pub(super) fn has_python_command_decorator(code: &str) -> bool {
    code.contains(".command(") || code.contains(".group(")
}

pub(super) fn contains_def_name(code: &str, name: &str) -> bool {
    let needle = format!("def {name}");
    let mut start = 0;
    while let Some(rel) = code[start..].find(&needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        if left_boundary(code, idx) && code[end..].trim_start().starts_with('(') {
            return true;
        }
        start = next_char(code, idx);
    }
    false
}

pub(super) fn has_rust_subcommand_context(code: &str) -> bool {
    code.contains("Subcommand") || code.contains("enum ")
}

pub(super) fn contains_enum_variant(code: &str, pascal: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = code[start..].find(pascal) {
        let idx = start + rel;
        let end = idx + pascal.len();
        if left_boundary(code, idx) && right_boundary(code, end) {
            let line_start = code[..idx].rfind('\n').map_or(0, |p| p + 1);
            let before = code[line_start..idx].trim();
            let after = code[end..].trim_start();
            if before.is_empty() && (after.is_empty() || after.starts_with(['{', '(', ',', '='])) {
                return true;
            }
        }
        start = next_char(code, idx);
    }
    false
}

pub(super) fn to_pascal_case(s: &str) -> String {
    s.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

fn line_has_bare_arg_attr(line: &str, flag_kind: &str) -> bool {
    let mut search = 0;
    while let Some(rel) = line[search..].find("#[arg(") {
        let start = search + rel + "#[arg(".len();
        if let Some(end_rel) = line[start..].find(")]") {
            let body = &line[start..start + end_rel];
            if body.split(',').any(|part| part.trim() == flag_kind) {
                return true;
            }
            search = start + end_rel + 2;
        } else {
            break;
        }
    }
    false
}

pub(super) fn rust_field_has_bare_arg_attr(code: &str, snake: &str, flag_kind: &str) -> bool {
    let lines: Vec<&str> = code.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        if has_rust_field_named(line, snake) {
            let mut j = idx;
            while j > 0 {
                j -= 1;
                let prev = lines[j].trim();
                if prev.starts_with("#[") {
                    if line_has_bare_arg_attr(prev, flag_kind) {
                        return true;
                    }
                } else if !prev.is_empty() {
                    break;
                }
            }
        }
    }
    false
}

pub(super) fn has_rust_field_named(code: &str, snake: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = code[start..].find(snake) {
        let idx = start + rel;
        let end = idx + snake.len();
        if left_boundary(code, idx) && right_boundary(code, end) {
            let rest = code[end..].trim_start();
            if rest.starts_with(':') && !rest.starts_with("::") {
                return true;
            }
        }
        start = next_char(code, idx);
    }
    false
}

pub(super) fn rust_any_field_starting_with_has_bare_arg(
    code: &str,
    ch: char,
    flag_kind: &str,
) -> bool {
    let target = ch.to_ascii_lowercase();
    let lines: Vec<&str> = code.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line
            .trim()
            .trim_start_matches("pub ")
            .trim_start_matches("pub(crate) ");
        if let Some((name, _ty)) = trimmed.split_once(':') {
            let name = name.trim();
            if !name.is_empty()
                && !matches!(name, "let" | "const" | "static" | "fn" | "impl" | "return")
                && name.bytes().all(is_ident_byte)
                && name
                    .chars()
                    .next()
                    .is_some_and(|c| c.to_ascii_lowercase() == target)
            {
                let mut j = idx;
                while j > 0 {
                    j -= 1;
                    let prev = lines[j].trim();
                    if prev.starts_with("#[") {
                        if line_has_bare_arg_attr(prev, flag_kind) {
                            return true;
                        }
                    } else if !prev.is_empty() {
                        break;
                    }
                }
            }
        }
    }
    false
}

pub(super) fn field_has_flag_attr(code: &str, snake: &str) -> bool {
    let lines: Vec<&str> = code.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        if has_rust_field_named(line, snake) {
            // Check preceding attribute lines belonging to this field.
            let mut j = idx;
            while j > 0 {
                j -= 1;
                let prev = lines[j].trim();
                if prev.starts_with("#[") {
                    if prev.contains("long") || prev.contains("short") {
                        return true;
                    }
                } else if !prev.is_empty() {
                    break;
                }
            }
        }
    }
    false
}

pub(super) fn parse_int_literal(code: &str, start: usize) -> Option<(i64, usize)> {
    let bytes = code.as_bytes();
    let mut i = start;
    let negative = if bytes.get(i) == Some(&b'-') {
        i += 1;
        true
    } else {
        false
    };
    let digit_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digit_start {
        return None;
    }
    let digits = &code[digit_start..i];
    // Allow Rust integer suffixes like `u8`, `i32`.
    let mut end = i;
    for suffix in ["i32", "i64", "u8", "u16", "u32", "u64", "usize", "isize"] {
        if code[i..].starts_with(suffix) && right_boundary(code, i + suffix.len()) {
            end = i + suffix.len();
            break;
        }
    }
    if end == i && !right_boundary(code, i) {
        return None;
    }
    let raw: i64 = digits.parse().ok()?;
    let val = if negative { raw.checked_neg()? } else { raw };
    Some((val, end))
}

pub(super) fn call_has_int_arg(
    code: &str,
    callee: &str,
    target: i64,
    int_bindings: &BTreeMap<String, i64>,
) -> bool {
    let mut start = 0;
    while let Some(rel) = code[start..].find(callee) {
        let idx = start + rel;
        let end = idx + callee.len();
        if left_boundary(code, idx) && right_boundary(code, end) {
            let rest = code[end..].trim_start();
            if let Some(after_paren) = rest.strip_prefix('(') {
                let mut arg = after_paren.trim_start();
                if let Some(kw) = arg.strip_prefix("code") {
                    let kw = kw.trim_start();
                    if let Some(val_part) = kw.strip_prefix('=') {
                        arg = val_part.trim_start();
                    }
                }
                let abs_arg = code.len() - arg.len();
                if let Some((val, _)) = parse_int_literal(code, abs_arg)
                    && val == target
                {
                    return true;
                }
                let ident_len = arg
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(arg.len());
                if ident_len > 0 {
                    let ident = &arg[..ident_len];
                    if int_bindings.get(ident) == Some(&target) {
                        return true;
                    }
                }
            }
        }
        start = next_char(code, idx);
    }
    false
}

pub(super) fn assign_has_int_value(
    code: &str,
    lhs: &str,
    target: i64,
    int_bindings: &BTreeMap<String, i64>,
) -> bool {
    let mut start = 0;
    while let Some(rel) = code[start..].find(lhs) {
        let idx = start + rel;
        let end = idx + lhs.len();
        if left_boundary(code, idx) && right_boundary(code, end) {
            let rest = code[end..].trim_start();
            if let Some(rhs) = rest.strip_prefix('=').filter(|r| !r.starts_with('=')) {
                let rhs = rhs.trim_start();
                let abs_rhs = code.len() - rhs.len();
                if let Some((val, _)) = parse_int_literal(code, abs_rhs)
                    && val == target
                {
                    return true;
                }
                let ident_len = rhs
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(rhs.len());
                if ident_len > 0 && int_bindings.get(&rhs[..ident_len]) == Some(&target) {
                    return true;
                }
            }
        }
        start = next_char(code, idx);
    }
    false
}

pub(super) fn find_bound_arg_call(
    code: &str,
    callees: &[&str],
    str_bindings: &BTreeMap<String, String>,
    predicate: impl Fn(&str) -> bool,
) -> Option<String> {
    if str_bindings.is_empty() {
        return None;
    }
    for (ident, value) in str_bindings {
        if !predicate(value) {
            continue;
        }
        for callee in callees {
            let mut start = 0;
            while let Some(rel) = code[start..].find(callee) {
                let idx = start + rel;
                let end = idx + callee.len();
                if left_boundary(code, idx) && right_boundary(code, end) {
                    let rest = code[end..].trim_start();
                    if let Some(after_paren) = rest.strip_prefix('(')
                        && let Some(close) = find_matching_paren(after_paren)
                    {
                        let args = &after_paren[..close];
                        if contains_bounded_ident(args, ident) {
                            return Some(ident.clone());
                        }
                    }
                }
                start = next_char(code, idx);
            }
        }
    }
    None
}

pub(super) fn find_bound_bracket_index(
    code: &str,
    receivers: &[&str],
    str_bindings: &BTreeMap<String, String>,
    target: &str,
) -> bool {
    for (ident, value) in str_bindings {
        if value != target {
            continue;
        }
        for recv in receivers {
            let needle = format!("{recv}[");
            let mut start = 0;
            while let Some(rel) = code[start..].find(&needle) {
                let idx = start + rel;
                let after = &code[idx + needle.len()..];
                if left_boundary(code, idx)
                    && let Some(close) = after.find(']')
                    && after[..close].trim() == ident
                {
                    return true;
                }
                start = next_char(code, idx);
            }
        }
    }
    false
}

pub(super) fn find_bound_keyword_arg(
    code: &str,
    keys: &[&str],
    str_bindings: &BTreeMap<String, String>,
    target: &str,
) -> bool {
    for (ident, value) in str_bindings {
        if value != target {
            continue;
        }
        for key in keys {
            let mut start = 0;
            while let Some(rel) = code[start..].find(key) {
                let idx = start + rel;
                let end = idx + key.len();
                if left_boundary(code, idx) && right_boundary(code, end) {
                    let rest = code[end..].trim_start();
                    if let Some(rhs) = rest.strip_prefix('=').filter(|r| !r.starts_with('=')) {
                        let rhs = rhs.trim_start();
                        if rhs.starts_with(ident.as_str()) && right_boundary(rhs, ident.len()) {
                            return true;
                        }
                    }
                }
                start = next_char(code, idx);
            }
        }
    }
    false
}

fn find_matching_paren(after_open: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (idx, b) in after_open.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}
