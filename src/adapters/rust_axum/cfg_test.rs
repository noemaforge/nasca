//! Out-of-line module resolution and `#[cfg(test)]` item masking.

use super::*;

/// One inline module scope enclosing an out-of-line declaration.
#[derive(Debug, Clone)]
struct InlineModuleScope {
    name: String,
    path_attr: Option<String>,
}

/// One out-of-line `mod name;` declaration (optionally with `#[path = "..."]`)
/// together with its enclosing inline-module scopes.
struct OutOfLineModuleDecl {
    name: String,
    path_attr: Option<String>,
    inline_scopes: Vec<InlineModuleScope>,
}

/// Find out-of-line module declarations in `source`. When `require_cfg_test`
/// is true only declarations that are effectively test code (their own
/// `cfg(test)` attribute, an enclosing inline module's `cfg(test)`, or an
/// enclosing test module scope) are returned; otherwise every out-of-line
/// module is returned (used to follow modules whose parent is already test
/// code). Inline `mod name { ... }` bodies are traversed recursively so child
/// module paths and inherited `cfg(test)` attributes are respected.
fn scan_out_of_line_module_decls(source: &str, require_cfg_test: bool) -> Vec<OutOfLineModuleDecl> {
    let mut decls = Vec::new();
    scan_module_items(
        source,
        0,
        source.len(),
        &[],
        false,
        require_cfg_test,
        &mut decls,
    );
    decls
}

fn scan_module_items(
    source: &str,
    start: usize,
    end: usize,
    scopes: &[InlineModuleScope],
    inherited_cfg_test: bool,
    require_cfg_test: bool,
    decls: &mut Vec<OutOfLineModuleDecl>,
) {
    let bytes = source.as_bytes();
    let mut attrs: Vec<AttrBlock> = Vec::new();
    let mut scope_inherited_cfg_test = inherited_cfg_test;
    let mut i = start;
    while i < end {
        let next = skip_trivia_until(source, i, end);
        if next != i {
            i = next;
            continue;
        }
        if i >= end {
            break;
        }
        if bytes[i] == b'#' {
            if let Some(block) = parse_attr_block(source, i) {
                let block_end = block.end.min(end);
                if block.inner {
                    if attr_requires_test(source, &block) {
                        scope_inherited_cfg_test = true;
                    }
                    attrs.clear();
                } else {
                    attrs.push(block);
                }
                i = block_end;
                continue;
            }
            attrs.clear();
            i = advance_char(source, i).min(end);
            continue;
        }
        if !is_ident_start(bytes[i]) {
            attrs.clear();
            if let Some(next) = skip_noncode_at(source, i) {
                i = next.min(end);
                continue;
            }
            match bytes[i] {
                b'{' => {
                    if let Some(close) = find_matching_delim(source, i, b'{', b'}') {
                        i = (close + 1).min(end);
                    } else {
                        i = advance_char(source, i).min(end);
                    }
                }
                _ => i = advance_char(source, i).min(end),
            }
            continue;
        }
        let ident_end = scan_ident_end(source, i).min(end);
        let word = &source[i..ident_end];
        if word == "pub" && !attrs.is_empty() {
            let after = skip_trivia_until(source, ident_end, end);
            if bytes.get(after) == Some(&b'(')
                && let Some(close) = find_matching_delim(source, after, b'(', b')')
            {
                i = (close + 1).min(end);
            } else {
                i = ident_end;
            }
            continue;
        }
        if word == "mod" {
            let name_start = skip_trivia_until(source, ident_end, end);
            if name_start < end && is_ident_start(bytes[name_start]) {
                let (name_end, name) = scan_logical_ident(source, name_start);
                let after_name = skip_trivia_until(source, name_end, end);
                let path_attr = attrs
                    .iter()
                    .rev()
                    .find(|attr| attr_path_last(&attr.path) == "path")
                    .and_then(|attr| attr_path_value(source, attr));
                let decl_cfg_test = attrs.iter().any(|attr| attr_requires_test(source, attr));
                let effective_cfg_test = scope_inherited_cfg_test || decl_cfg_test;
                if bytes.get(after_name) == Some(&b';') {
                    if !require_cfg_test || effective_cfg_test {
                        decls.push(OutOfLineModuleDecl {
                            name,
                            path_attr,
                            inline_scopes: scopes.to_vec(),
                        });
                    }
                    attrs.clear();
                    i = (after_name + 1).min(end);
                    continue;
                }
                if bytes.get(after_name) == Some(&b'{') {
                    if let Some(close) = find_matching_delim(source, after_name, b'{', b'}') {
                        let mut child_scopes = scopes.to_vec();
                        child_scopes.push(InlineModuleScope { name, path_attr });
                        scan_module_items(
                            source,
                            after_name + 1,
                            close.min(end),
                            &child_scopes,
                            effective_cfg_test,
                            require_cfg_test,
                            decls,
                        );
                        attrs.clear();
                        i = (close + 1).min(end);
                        continue;
                    }
                    attrs.clear();
                    i = (after_name + 1).min(end);
                    continue;
                }
            }
        }
        attrs.clear();
        i = ident_end;
    }
}

/// Extract the string literal of a `#[path = "..."]` attribute.
fn attr_path_value(source: &str, block: &AttrBlock) -> Option<String> {
    if attr_path_last(&block.path) != "path" {
        return None;
    }
    let bytes = source.as_bytes();
    let mut i = block.start;
    while i < block.end {
        if let Some(next) = skip_noncode_at(source, i) {
            i = next.min(block.end);
            continue;
        }
        if i >= block.end {
            break;
        }
        if bytes[i] == b'=' {
            let value = skip_trivia_until(source, i + 1, block.end);
            return parse_string_literal_at(source, value, block.end).map(|(value, _)| value);
        }
        i = advance_char(source, i);
    }
    None
}

/// Normalize a repo-relative child path against a repo-relative directory,
/// resolving `.` and `..` lexically and rejecting paths that escape the repo.
fn normalize_repo_rel(base: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<String> = base
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect();
    for component in Path::new(relative).components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(part) => {
                parts.push(part.to_string_lossy().into_owned());
            }
            std::path::Component::ParentDir => {
                parts.pop()?;
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => return None,
        }
    }
    Some(parts.join("/"))
}

fn join_repo_rel(base: &str, child: &str) -> Option<String> {
    normalize_repo_rel(base, child)
}

pub(super) fn under_repo_dir(rel: &str, dir: &str) -> bool {
    rel.strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Resolve one out-of-line module declaration to candidate repo-relative
/// module files and child-module directory prefixes.
fn resolve_out_of_line_module(
    repo: &Path,
    source_rel: &str,
    decl: &OutOfLineModuleDecl,
) -> (Vec<String>, Vec<String>) {
    let (parent, file_name) = source_rel
        .rsplit_once('/')
        .map_or((String::new(), source_rel.to_owned()), |(parent, name)| {
            (parent.to_owned(), name.to_owned())
        });
    let stem = file_name.strip_suffix(".rs").unwrap_or(&file_name);
    let root_base = if matches!(stem, "lib" | "main" | "mod") {
        parent.clone()
    } else {
        join_repo_rel(&parent, stem).unwrap_or_else(|| stem.to_owned())
    };
    let mut module_dir = Some(root_base.clone());
    for scope in &decl.inline_scopes {
        module_dir = module_dir.and_then(|dir| match scope.path_attr.as_deref() {
            Some(path_attr) => normalize_repo_rel(&dir, path_attr),
            None => join_repo_rel(&dir, &scope.name),
        });
    }
    let Some(module_dir) = module_dir else {
        return (Vec::new(), Vec::new());
    };
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    if let Some(path_attr) = decl.path_attr.as_deref() {
        // Rust resolves `#[path]` on a root-level declaration in a non-root
        // module file (e.g. `src/foo.rs`) relative to the directory containing
        // the source file (`src/`), not the module's child directory
        // (`src/foo/`). Inside an inline module, `#[path]` resolves relative
        // to that inline module's directory instead.
        let path_base = if decl.inline_scopes.is_empty() {
            parent.as_str()
        } else {
            module_dir.as_str()
        };
        if let Some(target) = normalize_repo_rel(path_base, path_attr) {
            if let Some(dir) = target.strip_suffix("/mod.rs") {
                dirs.push(dir.to_owned());
            } else if let Some(dir) = target.strip_suffix(".rs") {
                dirs.push(dir.to_owned());
            }
            files.push(target);
        }
    } else {
        let mut found_base = false;
        for candidate in [
            join_repo_rel(&module_dir, &format!("{}.rs", decl.name)),
            join_repo_rel(&module_dir, &format!("{}/mod.rs", decl.name)),
        ]
        .into_iter()
        .flatten()
        {
            if repo.join(&candidate).is_file() {
                files.push(candidate);
                found_base = true;
            }
        }
        let mut found_sibling = false;
        if decl.inline_scopes.is_empty() && !found_base && root_base != parent {
            for candidate in [
                join_repo_rel(&parent, &format!("{}.rs", decl.name)),
                join_repo_rel(&parent, &format!("{}/mod.rs", decl.name)),
            ]
            .into_iter()
            .flatten()
            {
                if repo.join(&candidate).is_file() {
                    files.push(candidate);
                    found_sibling = true;
                }
            }
        }
        if found_base
            && let Some(dir) = join_repo_rel(&module_dir, &decl.name)
            && repo.join(&dir).is_dir()
        {
            dirs.push(dir);
        }
        if found_sibling
            && let Some(dir) = join_repo_rel(&parent, &decl.name)
            && repo.join(&dir).is_dir()
        {
            dirs.push(dir);
        }
    }
    dirs.retain(|dir| repo.join(dir).is_dir());
    (files, dirs)
}

/// Resolve every out-of-line `#[cfg(test)] mod ...;` declaration to the test
/// source files/directories it owns. Child modules under an already excluded
/// test module are followed recursively.
pub(super) fn cfg_test_module_targets(
    repo: &Path,
    sources: &[(String, String)],
) -> (HashSet<String>, Vec<String>) {
    let source_map: HashMap<&str, &str> = sources
        .iter()
        .map(|(rel, source)| (rel.as_str(), source.as_str()))
        .collect();
    let mut target_files = HashSet::new();
    let mut target_dirs: Vec<String> = Vec::new();
    let mut queue: Vec<(String, bool)> =
        sources.iter().map(|(rel, _)| (rel.clone(), true)).collect();
    let mut processed: HashSet<(String, bool)> = HashSet::new();
    while let Some((rel, require_cfg_test)) = queue.pop() {
        if !processed.insert((rel.clone(), require_cfg_test)) {
            continue;
        }
        let Some(source) = source_map.get(rel.as_str()) else {
            continue;
        };
        for decl in scan_out_of_line_module_decls(source, require_cfg_test) {
            let (files, dirs) = resolve_out_of_line_module(repo, &rel, &decl);
            for dir in dirs {
                if target_dirs.contains(&dir) {
                    continue;
                }
                for (other_rel, _) in sources {
                    if under_repo_dir(other_rel, &dir) {
                        queue.push((other_rel.clone(), false));
                    }
                }
                target_dirs.push(dir);
            }
            for file in files {
                if file == rel || !source_map.contains_key(file.as_str()) {
                    continue;
                }
                if target_files.insert(file.clone()) {
                    queue.push((file, false));
                }
            }
        }
    }
    (target_files, target_dirs)
}

/// Whether a parsed attribute is `#[cfg(test)]` or an `all(...)` predicate
/// that requires `test` (for example `#[cfg(all(test, feature = "x"))]`).
fn attr_requires_test(source: &str, block: &AttrBlock) -> bool {
    if attr_path_last(&block.path) != "cfg" {
        return false;
    }
    let Some((start, end)) = block.body else {
        return false;
    };
    let raw = source[start..end].trim();
    let compact: String = raw.chars().filter(|ch| !ch.is_whitespace()).collect();
    if compact == "test" {
        return true;
    }
    if compact.starts_with("all(")
        && compact.ends_with(')')
        && let Some(inner) = raw
            .split_once('(')
            .map(|(_, rest)| rest.trim_end().strip_suffix(')').unwrap_or(rest))
    {
        return split_top_level(inner, ',')
            .into_iter()
            .any(|part| part.split_whitespace().collect::<String>() == "test");
    }
    false
}

/// Find the end (one past the closing brace or semicolon) of the item or
/// statement annotated by the attributes ending at `attr_end`.
fn find_cfg_test_item_end(source: &str, attr_end: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut pos = skip_trivia_until(source, attr_end, len);
    while pos < len && bytes[pos] == b'#' {
        let block = parse_attr_block(source, pos)?;
        if block.inner {
            break;
        }
        pos = skip_trivia_until(source, block.end, len);
    }
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut angle = 0usize;
    while pos < len {
        if let Some(next) = skip_noncode_at(source, pos) {
            pos = next;
            continue;
        }
        if pos >= len {
            break;
        }
        match bytes[pos] {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'<' if bytes.get(pos.wrapping_sub(1)) != Some(&b'-') => angle += 1,
            b'>' if angle > 0 => angle -= 1,
            b'{' if paren == 0 && bracket == 0 && angle == 0 => {
                let close = find_matching_delim(source, pos, b'{', b'}')?;
                return Some(close + 1);
            }
            b';' | b',' if paren == 0 && bracket == 0 && angle == 0 => return Some(pos + 1),
            b'}' if paren == 0 && bracket == 0 && angle == 0 => return Some(pos),
            _ => {}
        }
        pos = advance_char(source, pos);
    }
    None
}

/// Mask `#[cfg(test)]` (and `#![cfg(test)]` / `all(test, ...)`) attributed
/// items out of `source` for all scanners, preserving byte offsets and line
/// breaks so citations still line up with the original source.
///
/// Outer attributes are masked together with the whole contiguous attribute
/// group preceding the item: an item such as
/// `#[derive(Serialize)] #[cfg(test)] struct TestOnly;` must not leave the
/// derive attached to the following production item. Inner `#![cfg(test)]`
/// attributes are masked only through the closing brace of their enclosing
/// module/block; a file-level inner attribute masks to EOF.
pub(super) fn mask_cfg_test_items(source: &str) -> (String, bool) {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut masked: Option<Vec<u8>> = None;
    let mut changed = false;
    let mut attr_group_start: Option<usize> = None;
    let mut brace_stack: Vec<usize> = Vec::new();
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'\n' || bytes[i] == b'\r' || bytes[i] == b' ' || bytes[i] == b'\t' {
            i += 1;
            continue;
        }
        if bytes[i] == b'/' {
            if bytes.get(i + 1) == Some(&b'/') {
                i = skip_line_comment(source, i);
                continue;
            }
            if bytes.get(i + 1) == Some(&b'*') {
                i = skip_block_comment(source, i);
                continue;
            }
        }
        if bytes[i] == b'#'
            && let Some(block) = parse_attr_block(source, i)
        {
            if block.inner {
                attr_group_start = None;
                if attr_requires_test(source, &block) {
                    let end = match brace_stack.last().copied() {
                        Some(open) => find_matching_delim(source, open, b'{', b'}')
                            .unwrap_or_else(|| len.saturating_sub(1)),
                        None => len,
                    };
                    let buf = masked.get_or_insert_with(|| bytes.to_vec());
                    for byte in &mut buf[block.start..end] {
                        if *byte != b'\n' && *byte != b'\r' {
                            *byte = b' ';
                        }
                    }
                    changed = true;
                    i = end;
                    continue;
                }
                i = block.end;
                continue;
            }
            if attr_group_start.is_none() {
                attr_group_start = Some(block.start);
            }
            if attr_requires_test(source, &block) {
                match find_cfg_test_item_end(source, block.end) {
                    Some(end) => {
                        let start = attr_group_start.unwrap_or(block.start);
                        let buf = masked.get_or_insert_with(|| bytes.to_vec());
                        for byte in &mut buf[start..end] {
                            if *byte != b'\n' && *byte != b'\r' {
                                *byte = b' ';
                            }
                        }
                        changed = true;
                        attr_group_start = None;
                        i = end;
                        continue;
                    }
                    None => {
                        attr_group_start = None;
                        i = block.end;
                        continue;
                    }
                }
            }
            i = block.end;
            continue;
        }
        // Any non-trivia token ends a contiguous outer-attribute group.
        attr_group_start = None;
        if let Some(next) = skip_noncode_at(source, i) {
            i = next;
            continue;
        }
        match bytes[i] {
            b'{' => {
                brace_stack.push(i);
                i += 1;
            }
            b'}' => {
                brace_stack.pop();
                i += 1;
            }
            _ => i = advance_char(source, i),
        }
    }
    match masked {
        Some(buf) => (
            String::from_utf8(buf).expect("masking preserves UTF-8 byte boundaries"),
            changed,
        ),
        None => (source.to_owned(), false),
    }
}
