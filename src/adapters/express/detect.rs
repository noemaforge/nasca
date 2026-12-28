//! Express detection, repository file collection, and line-offset mapping.

use super::*;

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

pub(super) struct DetectBudget {
    pub(super) files_read: usize,
}

impl DetectBudget {
    pub(super) fn new() -> Self {
        Self { files_read: 0 }
    }

    pub(super) fn exhausted(&self) -> bool {
        self.files_read >= MAX_DETECT_FILES
    }

    pub(super) fn consume(&mut self) -> bool {
        if self.exhausted() {
            return false;
        }
        self.files_read += 1;
        true
    }
}

pub(super) fn detect_walk(dir: &Path) -> bool {
    detect_walk_bounded(dir, 0, &mut DetectBudget::new())
}

pub(super) fn detect_walk_bounded(dir: &Path, depth: usize, budget: &mut DetectBudget) -> bool {
    if depth > MAX_DETECT_DEPTH || budget.exhausted() {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if budget.exhausted() {
            break;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if should_skip_name(&name) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if detect_walk_bounded(&path, depth + 1, budget) {
                return true;
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let is_js = is_js_source_name(&name);
        let is_package_json = name == "package.json";
        if !is_js && !is_package_json {
            continue;
        }
        let within_size = fs::metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
        if !within_size || !budget.consume() {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if is_package_json {
            if package_json_mentions_express(&content) {
                return true;
            }
        } else if js_file_mentions_express(&content) {
            return true;
        }
    }
    false
}

pub(super) fn should_skip_name(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

pub(super) fn is_js_source_name(name: &str) -> bool {
    matches!(
        Path::new(name).extension().and_then(|ext| ext.to_str()),
        Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts")
    )
}

pub(super) fn package_json_mentions_express(content: &str) -> bool {
    content.contains("\"express\"") || content.contains("\"@types/express\"")
}

pub(super) fn js_file_mentions_express(content: &str) -> bool {
    let lex = lex_js(content);
    let code = &lex.masked;
    if lex_imports_express(&lex) {
        return true;
    }
    let has_factory = contains_code_word(code, "express") || contains_code_word(code, "Router");
    if !has_factory {
        return false;
    }
    // `express()` / `Router()` plus at least one route-call-shaped method.
    [
        "get", "post", "put", "patch", "delete", "head", "options", "route",
    ]
    .iter()
    .any(|method| contains_code_method_call(code, method))
}

pub(super) fn lex_imports_express(lex: &Lexed) -> bool {
    let bytes = lex.masked.as_bytes();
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
        if start > 0 && bytes[start - 1] == b'.' {
            continue;
        }
        let word = &lex.masked[start..i];
        if word == "require" {
            let open = skip_ws(&lex.no_comments, i);
            if bytes.get(open) != Some(&b'(') {
                continue;
            }
            let lit_pos = skip_ws(&lex.no_comments, open + 1);
            if lex_literal_at(lex, lit_pos).and_then(|literal| literal.value.as_deref())
                == Some("express")
            {
                return true;
            }
        } else if word == "from" {
            let lit_pos = skip_ws(&lex.no_comments, i);
            if lex_literal_at(lex, lit_pos).and_then(|literal| literal.value.as_deref())
                == Some("express")
            {
                return true;
            }
        }
    }
    false
}

pub(super) fn contains_code_word(code: &str, word: &str) -> bool {
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find(word) {
        let idx = start + rel;
        let end = idx + word.len();
        let left = idx == 0 || !is_js_ident_byte(bytes[idx - 1]);
        let right = end == bytes.len() || !is_js_ident_byte(bytes[end]);
        if left && right {
            return true;
        }
        start = idx + 1;
    }
    false
}

pub(super) fn contains_code_method_call(code: &str, method: &str) -> bool {
    let bytes = code.as_bytes();
    let mut start = 0;
    while let Some(rel) = code[start..].find(method) {
        let idx = start + rel;
        let end = idx + method.len();
        let left_ok = idx > 0 && bytes[idx - 1] == b'.';
        let next_nonspace = bytes[end..]
            .iter()
            .copied()
            .find(|byte| !byte.is_ascii_whitespace());
        let right_ok = next_nonspace == Some(b'(');
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

// ---------------------------------------------------------------------------
// Repository scanning
// ---------------------------------------------------------------------------

pub(super) type CollectedFiles = (Vec<(String, PathBuf)>, Vec<AdapterExclusion>);

pub(super) fn collect_js_files(
    repo: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
) -> Result<CollectedFiles, AdapterError> {
    let mut out = Vec::new();
    let mut exclusions = Vec::new();
    walk_repo(
        repo,
        repo,
        includes,
        include_tests,
        &mut out,
        &mut exclusions,
    )?;
    out.sort_by(|left, right| left.0.cmp(&right.0));
    exclusions.sort_by(|left, right| left.path.cmp(&right.path));
    Ok((out, exclusions))
}

pub(super) fn is_js_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((file_name, directories)) = segments.split_last() else {
        return false;
    };
    if directories
        .iter()
        .any(|dir| matches!(*dir, "tests" | "test" | "__tests__"))
    {
        return true;
    }
    let lower = file_name.to_ascii_lowercase();
    lower.contains(".test.") || lower.contains(".spec.")
}

pub(super) fn walk_repo(
    repo: &Path,
    dir: &Path,
    includes: &[GlobPattern],
    include_tests: bool,
    out: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<AdapterExclusion>,
) -> Result<(), AdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        AdapterError::new(format!(
            "express: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            AdapterError::new(format!(
                "express: failed to read directory entry in {}: {err}",
                dir.display()
            ))
        })?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if should_skip_name(&name) {
            continue;
        }
        let file_type = entry.file_type().map_err(|err| {
            AdapterError::new(format!(
                "express: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_repo(repo, &path, includes, include_tests, out, exclusions)?;
        } else if file_type.is_file() && is_js_source_name(&name) {
            let rel = path
                .strip_prefix(repo)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if includes.is_empty() || includes.iter().any(|glob| glob.matches_path(&rel)) {
                if !include_tests && is_js_test_path(&rel) {
                    exclusions.push(AdapterExclusion::test_code(rel));
                } else {
                    out.push((rel, path));
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Line map and citation helpers
// ---------------------------------------------------------------------------

pub(super) struct LineMap {
    pub(super) line_starts: Vec<usize>,
    pub(super) lines: Vec<String>,
}

impl LineMap {
    pub(super) fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut line_starts = Vec::new();
        let mut lines = Vec::new();
        let mut start = 0usize;
        for (idx, byte) in bytes.iter().enumerate() {
            if *byte == b'\n' {
                line_starts.push(start);
                let mut end = idx;
                if end > start && bytes[end - 1] == b'\r' {
                    end -= 1;
                }
                lines.push(source[start..end].to_owned());
                start = idx + 1;
            }
        }
        if start < source.len() {
            line_starts.push(start);
            let mut end = source.len();
            if end > start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push(source[start..end].to_owned());
        }
        Self { line_starts, lines }
    }

    pub(super) fn line_index(&self, offset: usize) -> usize {
        if self.line_starts.is_empty() {
            return 0;
        }
        let index = self.line_starts.partition_point(|start| *start <= offset);
        index
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1))
    }

    pub(super) fn citation(&self, file: &str, start_line: usize, end_line: usize) -> Citation {
        if self.lines.is_empty() {
            return Citation {
                file: file.to_owned(),
                start_line: 1,
                end_line: 1,
                snippet: String::new(),
            };
        }
        let last = self.lines.len() - 1;
        let start = start_line.min(last);
        let max_end = start + MAX_SPAN_LINE_DIFF as usize;
        let end = end_line.min(max_end).min(last).max(start);
        Citation {
            file: file.to_owned(),
            start_line: (start + 1) as u32,
            end_line: (end + 1) as u32,
            snippet: self.lines[start..=end].join("\n"),
        }
    }
}
