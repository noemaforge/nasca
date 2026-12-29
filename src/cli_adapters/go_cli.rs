//! Deterministic Go CLI discovery adapter (`flag`, `pflag`, and `cobra`).
//!
//! Reuses [`crate::io::go_lex::lex_go`] so comments and prose strings never
//! trigger false detections or spoof flags, commands, env vars, or exit codes.
//!
//! Supports:
//! - Standard `flag` package (`String`, `Int`, `Bool`, `Float64`, `Duration`,
//!   `Int64`, `Uint`, `Uint64`, `Var`, `*Var`, `Func`, `BoolFunc`) and
//!   `flag.NewFlagSet("...", ...)` subcommand flag sets.
//! - `cobra` / `pflag`: `&cobra.Command{Use, Short, Long, Aliases}`,
//!   `AddCommand(...)`, `Flags()`/`PersistentFlags()` (including variable
//!   aliases and `*P`/`*Var`/`*VarP`/`*Slice`/`*Array`/`Count` variants),
//!   `MarkFlagRequired`, `MarkPersistentFlagRequired`, and
//!   `MarkFlagsMutuallyExclusive`.
//! - `os.Getenv("...")`, `os.LookupEnv("...")`, and `os.Exit(N)` scanning.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::core::cli_contract::{
    CliCommandDoc, CliContractDoc, CliExitCodeDoc, CliFlagDoc, CliPositionalDoc, CliValueType,
};
use crate::core::fragment::Citation;
use crate::io::go_lex::{GoLexed, lex_go};

use super::{
    CliAdapterError, CliDiscoverOptions, CliDiscoveryAdapter, CliDiscoveryResult, CliEvidenceKind,
    CliEvidenceRecord, DetectBudget, LineMap, MAX_DETECT_DEPTH, MAX_DETECT_FILE_BYTES,
    collect_source_files, format_command_subject, is_test_path, normalize_flag_conflict_refs,
    parse_json_default, push_evidence, repo_dir_name, should_skip_dir, sort_and_dedup_evidence,
    sort_command_doc,
};

const ADAPTER_ID: &str = "go-cli";

/// Go (`flag`, `pflag`, `cobra`) CLI discovery adapter.
#[derive(Debug, Default)]
pub struct GoCliAdapter;

impl CliDiscoveryAdapter for GoCliAdapter {
    fn id(&self) -> &'static str {
        ADAPTER_ID
    }

    fn detect(&self, repo_root: &Path) -> bool {
        repo_root.is_dir() && detect_walk(repo_root, 0, &mut DetectBudget::new())
    }

    fn discover(
        &self,
        repo_root: &Path,
        opts: &CliDiscoverOptions,
    ) -> Result<CliDiscoveryResult, CliAdapterError> {
        discover_repo(repo_root, opts)
    }
}

// ---------------------------------------------------------------------------
// Bounded detection
// ---------------------------------------------------------------------------

fn detect_walk(dir: &Path, depth: usize, budget: &mut DetectBudget) -> bool {
    if depth > MAX_DETECT_DEPTH || budget.exhausted() {
        return false;
    }
    let go_mod = dir.join("go.mod");
    if go_mod.is_file() {
        let within = fs::metadata(&go_mod)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
        if within
            && budget.take()
            && let Ok(content) = fs::read_to_string(&go_mod)
            && go_mod_has_cli_dep(&content)
        {
            return true;
        }
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut children: Vec<_> = entries.flatten().collect();
    children.sort_by_key(|entry| entry.file_name());
    for entry in children {
        if budget.exhausted() {
            break;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if should_skip_dir(&name) || name == "tests" || name == "testdata" {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if detect_walk(&path, depth + 1, budget) {
                return true;
            }
        } else if file_type.is_file() && name.ends_with(".go") && !is_test_path(&name) {
            let within = fs::metadata(&path)
                .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
            if !within || !budget.take() {
                continue;
            }
            if let Ok(content) = fs::read_to_string(&path)
                && go_uses_cli(&content)
            {
                return true;
            }
        }
    }
    false
}

fn go_mod_has_cli_dep(content: &str) -> bool {
    content.lines().any(|line| {
        let code = line.split("//").next().unwrap_or("");
        code.contains("github.com/spf13/cobra") || code.contains("github.com/spf13/pflag")
    })
}

fn read_go_module_basename(repo_root: &Path) -> Option<String> {
    let content = fs::read_to_string(repo_root.join("go.mod")).ok()?;
    for line in content.lines() {
        let trimmed = line.split("//").next().unwrap_or("").trim();
        if let Some(rest) = trimmed.strip_prefix("module")
            && rest.starts_with(char::is_whitespace)
        {
            let module = rest.trim().trim_matches('"');
            let base = module.rsplit('/').next().unwrap_or(module).trim();
            if !base.is_empty() {
                return Some(base.to_owned());
            }
        }
    }
    None
}

fn go_uses_cli(content: &str) -> bool {
    let lexed = lex_go(content);
    if has_cli_import(content, &lexed) {
        return true;
    }
    let masked = &lexed.masked;
    masked.contains("cobra.Command{")
        || masked.contains("cobra.Command {")
        || masked.contains("flag.NewFlagSet(")
        || masked.contains("flag.String(")
        || masked.contains("flag.StringVar(")
        || masked.contains("flag.Bool(")
        || masked.contains("flag.BoolVar(")
        || masked.contains("flag.Int(")
        || masked.contains("flag.IntVar(")
        || masked.contains("pflag.String(")
        || masked.contains("pflag.Bool(")
}

fn has_cli_import(source: &str, lexed: &GoLexed) -> bool {
    let masked = &lexed.masked;
    let mut search = 0usize;
    while let Some(rel) = masked[search..].find("import") {
        let pos = search + rel;
        let end = pos + "import".len();
        search = end;
        let before_ok = pos == 0 || !is_ident_continue(masked.as_bytes()[pos - 1]);
        let after_ok = end >= masked.len() || !is_ident_continue(masked.as_bytes()[end]);
        if !before_ok || !after_ok {
            continue;
        }
        let next = skip_ws(masked, end);
        let range = if masked.as_bytes().get(next) == Some(&b'(') {
            find_matching_delim(masked, next, b'(', b')').map(|close| (next + 1, close))
        } else {
            let line_end = masked[next..]
                .find('\n')
                .map_or(masked.len(), |nl| next + nl);
            Some((next, line_end))
        };
        let Some((rs, re)) = range else {
            continue;
        };
        for gs in &lexed.strings {
            if gs.start >= rs && gs.end <= re {
                let imp = unquote_go_string(source, gs.quote, gs.content(source));
                if matches!(
                    imp.as_str(),
                    "flag" | "github.com/spf13/cobra" | "github.com/spf13/pflag"
                ) {
                    return true;
                }
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Discovery data structures
// ---------------------------------------------------------------------------

struct GoFileData {
    rel: String,
    source: String,
    lexed: GoLexed,
    lines: LineMap,
}

#[derive(Clone)]
struct GoCommandNode {
    var_name: String,
    name: String,
    positionals: Vec<CliPositionalDoc>,
    help: Option<String>,
    aliases: Vec<String>,
    flags: Vec<CliFlagDoc>,
    required_flags: BTreeSet<String>,
    exclusive_groups: Vec<Vec<String>>,
    children: Vec<String>,
    citation: Citation,
}

#[derive(Clone)]
struct GoFlagSetNode {
    name: String,
    flags: Vec<CliFlagDoc>,
    citation: Citation,
}

// ---------------------------------------------------------------------------
// Discovery orchestration
// ---------------------------------------------------------------------------

fn discover_repo(
    repo_root: &Path,
    opts: &CliDiscoverOptions,
) -> Result<CliDiscoveryResult, CliAdapterError> {
    let (file_paths, mut exclusions) =
        collect_source_files(repo_root, ADAPTER_ID, ".go", opts.include_tests)?;

    let mut files = Vec::with_capacity(file_paths.len());
    for (rel, path) in file_paths {
        let source = fs::read_to_string(&path).map_err(|err| {
            CliAdapterError::new(format!("{ADAPTER_ID}: failed to read {rel}: {err}"))
        })?;
        let lexed = lex_go(&source);
        let lines = LineMap::new(&source);
        files.push(GoFileData {
            rel,
            source,
            lexed,
            lines,
        });
    }

    let mut cobra_cmds: BTreeMap<String, GoCommandNode> = BTreeMap::new();
    let mut add_edges: Vec<(String, String)> = Vec::new();
    let mut flag_set_aliases: HashMap<String, String> = HashMap::new();
    let mut flag_calls: Vec<(String, CliFlagDoc)> = Vec::new();
    let mut required_marks: Vec<(String, String)> = Vec::new();
    let mut exclusive_marks: Vec<(String, Vec<String>)> = Vec::new();
    let mut flagsets: BTreeMap<String, GoFlagSetNode> = BTreeMap::new();
    let mut root_flags: Vec<CliFlagDoc> = Vec::new();
    let mut env_hits: Vec<(String, Citation)> = Vec::new();
    let mut exit_hits: Vec<(i32, Citation)> = Vec::new();

    for file in &files {
        scan_cobra_commands(file, &mut cobra_cmds);
        scan_flagsets(file, &mut flagsets);
        scan_flag_aliases(file, &mut flag_set_aliases);
        scan_add_commands(file, &mut add_edges);
        scan_env_and_exit_calls(file, &mut env_hits, &mut exit_hits);
    }

    for file in &files {
        scan_flag_calls(
            file,
            &cobra_cmds,
            &flag_set_aliases,
            &mut flag_calls,
            &mut flagsets,
            &mut root_flags,
        );
        scan_cobra_markers(file, &mut required_marks, &mut exclusive_marks);
    }

    for (owner, flag) in flag_calls {
        if let Some(cmd) = cobra_cmds.get_mut(&owner) {
            cmd.flags.push(flag);
        } else {
            root_flags.push(flag);
        }
    }
    for (owner, flag_name) in required_marks {
        if let Some(cmd) = cobra_cmds.get_mut(&owner) {
            cmd.required_flags.insert(flag_name);
        }
    }
    for (owner, group) in exclusive_marks {
        if let Some(cmd) = cobra_cmds.get_mut(&owner) {
            cmd.exclusive_groups.push(group);
        }
    }
    for (parent, child) in add_edges {
        if let Some(p) = cobra_cmds.get_mut(&parent)
            && !p.children.contains(&child)
        {
            p.children.push(child);
        }
    }

    for cmd in cobra_cmds.values_mut() {
        apply_cobra_markers(cmd);
    }

    let fallback_name =
        read_go_module_basename(repo_root).unwrap_or_else(|| repo_dir_name(repo_root));
    let mut contract = CliContractDoc::new(fallback_name);
    let mut commands: BTreeMap<Vec<String>, CliCommandDoc> = BTreeMap::new();
    let mut evidence: Vec<CliEvidenceRecord> = Vec::new();

    // Emit cobra command hierarchy if any cobra.Command was found.
    if !cobra_cmds.is_empty() {
        let mut child_set: HashSet<&str> = HashSet::new();
        for cmd in cobra_cmds.values() {
            for child in &cmd.children {
                child_set.insert(child.as_str());
            }
        }
        let mut roots: Vec<&GoCommandNode> = cobra_cmds
            .values()
            .filter(|cmd| !child_set.contains(cmd.var_name.as_str()))
            .collect();
        roots.sort_by_key(|cmd| {
            let is_root_name = cmd.var_name.to_ascii_lowercase().contains("root");
            (
                std::cmp::Reverse(is_root_name),
                std::cmp::Reverse(cmd.children.len()),
                cmd.var_name.as_str(),
            )
        });
        if let Some(primary) = roots.first() {
            if !primary.name.trim().is_empty() {
                contract.name = primary.name.clone();
            }
            contract.about = primary.help.clone();
            let mut visited = HashSet::new();
            emit_cobra_tree(
                primary,
                &[],
                &cobra_cmds,
                &mut visited,
                &mut commands,
                &mut evidence,
            );
        }
        for extra in roots.iter().skip(1) {
            if !extra.name.is_empty() {
                let mut visited = HashSet::new();
                emit_cobra_tree(
                    extra,
                    std::slice::from_ref(&extra.name),
                    &cobra_cmds,
                    &mut visited,
                    &mut commands,
                    &mut evidence,
                );
            }
        }
    }

    // Emit flag.NewFlagSet subcommands.
    for fs_node in flagsets.values() {
        let path = vec![fs_node.name.clone()];
        let cmd = commands
            .entry(path.clone())
            .or_insert_with(|| CliCommandDoc {
                path: path.clone(),
                aliases: Vec::new(),
                flags: Vec::new(),
                positionals: Vec::new(),
                exit_codes: Vec::new(),
                outputs: Vec::new(),
                help: None,
                citation: Some(fs_node.citation.clone()),
            });
        push_evidence(
            &mut evidence,
            CliEvidenceKind::Command,
            &path,
            format_command_subject(&path),
            &fs_node.citation,
        );
        for flag in &fs_node.flags {
            if let Some(cit) = &flag.citation {
                push_evidence(
                    &mut evidence,
                    CliEvidenceKind::Flag,
                    &path,
                    flag.canonical_id(),
                    cit,
                );
            }
            cmd.flags.push(flag.clone());
        }
    }

    // Attach package-level flag.* / pflag.* flags, env vars, and exit codes to root.
    if !root_flags.is_empty() || !env_hits.is_empty() || !exit_hits.is_empty() {
        let root_cmd = commands.entry(Vec::new()).or_insert_with(|| CliCommandDoc {
            path: Vec::new(),
            aliases: Vec::new(),
            flags: Vec::new(),
            positionals: Vec::new(),
            exit_codes: Vec::new(),
            outputs: Vec::new(),
            help: contract.about.clone(),
            citation: root_flags.first().and_then(|f| f.citation.clone()),
        });
        for flag in root_flags {
            if let Some(cit) = &flag.citation {
                push_evidence(
                    &mut evidence,
                    CliEvidenceKind::Flag,
                    &[],
                    flag.canonical_id(),
                    cit,
                );
            }
            root_cmd.flags.push(flag);
        }
        for (env_name, cit) in env_hits {
            push_evidence(&mut evidence, CliEvidenceKind::EnvVar, &[], env_name, &cit);
        }
        let mut seen_codes: BTreeSet<i32> = root_cmd.exit_codes.iter().map(|e| e.code).collect();
        for (code, cit) in exit_hits {
            push_evidence(
                &mut evidence,
                CliEvidenceKind::ExitCode,
                &[],
                code.to_string(),
                &cit,
            );
            if seen_codes.insert(code) {
                root_cmd.exit_codes.push(CliExitCodeDoc {
                    code,
                    category: None,
                    meaning: None,
                    citation: Some(cit),
                });
            }
        }
    }

    for cmd in commands.values_mut() {
        normalize_flag_conflict_refs(&mut cmd.flags);
        sort_command_doc(cmd);
    }
    contract.commands = commands.into_values().collect();
    exclusions.sort();
    exclusions.dedup();
    sort_and_dedup_evidence(&mut evidence);

    Ok(CliDiscoveryResult {
        adapters_used: vec![ADAPTER_ID],
        contract,
        exclusions,
        evidence,
    })
}

fn emit_cobra_tree(
    node: &GoCommandNode,
    path: &[String],
    all: &BTreeMap<String, GoCommandNode>,
    visited: &mut HashSet<String>,
    commands: &mut BTreeMap<Vec<String>, CliCommandDoc>,
    evidence: &mut Vec<CliEvidenceRecord>,
) {
    if !visited.insert(node.var_name.clone()) {
        return;
    }
    let cmd = CliCommandDoc {
        path: path.to_vec(),
        aliases: node.aliases.clone(),
        flags: node.flags.clone(),
        positionals: node.positionals.clone(),
        exit_codes: Vec::new(),
        outputs: Vec::new(),
        help: node.help.clone(),
        citation: Some(node.citation.clone()),
    };
    push_evidence(
        evidence,
        CliEvidenceKind::Command,
        path,
        format_command_subject(path),
        &node.citation,
    );
    for flag in &node.flags {
        if let Some(cit) = &flag.citation {
            push_evidence(
                evidence,
                CliEvidenceKind::Flag,
                path,
                flag.canonical_id(),
                cit,
            );
        }
    }
    for pos in &node.positionals {
        if let Some(cit) = &pos.citation {
            push_evidence(evidence, CliEvidenceKind::Positional, path, &pos.name, cit);
        }
    }
    commands.insert(path.to_vec(), cmd);

    for child_var in &node.children {
        if let Some(child) = all.get(child_var) {
            let mut child_path = path.to_vec();
            child_path.push(child.name.clone());
            emit_cobra_tree(child, &child_path, all, visited, commands, evidence);
        }
    }
    visited.remove(&node.var_name);
}

fn apply_cobra_markers(cmd: &mut GoCommandNode) {
    for flag in &mut cmd.flags {
        if let Some(long) = &flag.long
            && cmd.required_flags.contains(long)
        {
            flag.required = true;
        }
    }
    for group in &cmd.exclusive_groups {
        if group.len() < 2 {
            continue;
        }
        for flag in &mut cmd.flags {
            let Some(long) = &flag.long else {
                continue;
            };
            if group.contains(long) {
                for other in group {
                    if other != long {
                        flag.conflicts.push(other.clone());
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Cobra & flagset scanning
// ---------------------------------------------------------------------------

fn scan_cobra_commands(file: &GoFileData, out: &mut BTreeMap<String, GoCommandNode>) {
    let masked = &file.lexed.masked;
    let mut search = 0usize;
    while let Some(rel) = masked[search..].find("cobra.Command") {
        let pos = search + rel;
        search = pos + "cobra.Command".len();
        let brace_open = skip_ws(masked, pos + "cobra.Command".len());
        if masked.as_bytes().get(brace_open) != Some(&b'{') {
            continue;
        }
        let Some(brace_close) = find_matching_delim(masked, brace_open, b'{', b'}') else {
            continue;
        };
        let Some(var_name) = preceding_go_var_name(masked, pos) else {
            continue;
        };
        let fields = parse_cobra_fields(file, brace_open + 1, brace_close);
        let start_line = file.lines.line_index(pos);
        let end_line = file.lines.line_index(brace_close);
        let citation = file.lines.citation(&file.rel, start_line, end_line);
        let (name, positionals) = parse_cobra_use(&fields.use_str, &citation);
        out.insert(
            var_name.clone(),
            GoCommandNode {
                var_name,
                name,
                positionals,
                help: fields.short.or(fields.long),
                aliases: fields.aliases,
                flags: Vec::new(),
                required_flags: BTreeSet::new(),
                exclusive_groups: Vec::new(),
                children: Vec::new(),
                citation,
            },
        );
    }
}

#[derive(Default)]
struct CobraFields {
    use_str: String,
    short: Option<String>,
    long: Option<String>,
    aliases: Vec<String>,
}

fn parse_cobra_fields(file: &GoFileData, body_start: usize, body_end: usize) -> CobraFields {
    let masked = &file.lexed.masked;
    let mut fields = CobraFields::default();
    for (seg_s, seg_e) in split_top_level_ranges(masked, body_start, body_end, b',') {
        let seg = skip_ws(masked, seg_s);
        let Some((key, key_end)) = read_ident(masked, seg) else {
            continue;
        };
        let colon = skip_ws(masked, key_end);
        if colon >= seg_e || masked.as_bytes().get(colon) != Some(&b':') {
            continue;
        }
        let val_start = skip_ws(&file.lexed.no_comments, colon + 1);
        match key {
            "Use" => {
                if let Some((s, _)) = string_arg_in_range(file, val_start, seg_e) {
                    fields.use_str = s;
                }
            }
            "Short" => {
                if let Some((s, _)) = string_arg_in_range(file, val_start, seg_e) {
                    fields.short = Some(s);
                }
            }
            "Long" => {
                if let Some((s, _)) = string_arg_in_range(file, val_start, seg_e) {
                    fields.long = Some(s);
                }
            }
            "Aliases" => {
                if let Some(arr_open) = masked[val_start..seg_e].find('{')
                    && let Some(arr_close) =
                        find_matching_delim(masked, val_start + arr_open, b'{', b'}')
                {
                    fields.aliases.extend(all_strings_in_range(
                        file,
                        val_start + arr_open + 1,
                        arr_close,
                    ));
                }
            }
            _ => {}
        }
    }
    fields
}

fn parse_cobra_use(use_str: &str, citation: &Citation) -> (String, Vec<CliPositionalDoc>) {
    let mut tokens = use_str.split_whitespace();
    let name = tokens.next().unwrap_or("").to_owned();
    let mut positionals = Vec::new();
    for (idx, tok) in tokens.enumerate() {
        let (inner, required) =
            if let Some(s) = tok.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
                (s, true)
            } else if let Some(s) = tok.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                (s, false)
            } else {
                continue;
            };
        let variadic = inner.ends_with("...");
        let clean = inner.trim_end_matches("...").trim();
        if clean.is_empty()
            || matches!(
                clean.to_ascii_lowercase().as_str(),
                "flags" | "options" | "command"
            )
        {
            continue;
        }
        positionals.push(CliPositionalDoc {
            index: idx,
            name: clean.to_owned(),
            value_type: CliValueType::String,
            required,
            variadic,
            default: None,
            help: None,
            citation: Some(citation.clone()),
        });
    }
    (name, positionals)
}

fn scan_flagsets(file: &GoFileData, out: &mut BTreeMap<String, GoFlagSetNode>) {
    let masked = &file.lexed.masked;
    let pat = "flag.NewFlagSet(";
    let mut search = 0usize;
    while let Some(rel) = masked[search..].find(pat) {
        let pos = search + rel;
        search = pos + pat.len();
        if pos > 0 && is_ident_continue(masked.as_bytes()[pos - 1]) {
            continue;
        }
        let open = pos + pat.len() - 1;
        let Some(close) = find_matching_delim(masked, open, b'(', b')') else {
            continue;
        };
        let Some(var_name) = preceding_go_var_name(masked, pos) else {
            continue;
        };
        let args = split_top_level_ranges(masked, open + 1, close, b',');
        let Some(&(a0s, a0e)) = args.first() else {
            continue;
        };
        let Some((name, _)) = string_arg_in_range(file, a0s, a0e) else {
            continue;
        };
        let start_line = file.lines.line_index(pos);
        let end_line = file.lines.line_index(close);
        out.insert(
            var_name,
            GoFlagSetNode {
                name,
                flags: Vec::new(),
                citation: file.lines.citation(&file.rel, start_line, end_line),
            },
        );
    }
}

fn scan_flag_aliases(file: &GoFileData, aliases: &mut HashMap<String, String>) {
    let masked = &file.lexed.masked;
    for suffix in [".Flags()", ".PersistentFlags()"] {
        let mut search = 0usize;
        while let Some(rel) = masked[search..].find(suffix) {
            let dot_pos = search + rel;
            search = dot_pos + suffix.len();
            let Some(owner) = ident_before_dot(masked, dot_pos) else {
                continue;
            };
            let owner_start = dot_pos - owner.len();
            if let Some(alias_var) = preceding_go_var_name(masked, owner_start) {
                aliases.insert(alias_var, owner.to_owned());
            }
        }
    }
}

fn scan_add_commands(file: &GoFileData, edges: &mut Vec<(String, String)>) {
    let masked = &file.lexed.masked;
    let pat = ".AddCommand(";
    let mut search = 0usize;
    while let Some(rel) = masked[search..].find(pat) {
        let dot_pos = search + rel;
        search = dot_pos + pat.len();
        let Some(parent) = ident_before_dot(masked, dot_pos) else {
            continue;
        };
        let open = dot_pos + pat.len() - 1;
        let Some(close) = find_matching_delim(masked, open, b'(', b')') else {
            continue;
        };
        for (as_, ae) in split_top_level_ranges(masked, open + 1, close, b',') {
            if let Some((child, _)) = read_ident(masked, skip_ws(masked, as_))
                && as_ < ae
            {
                edges.push((parent.to_owned(), child.to_owned()));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Flag & marker call scanning
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum FlagStyle {
    /// `(name, default, usage)`
    Standard,
    /// `(ptr, name, default, usage)`
    VarDefault,
    /// `(name, shorthand, default, usage)`
    WithShort,
    /// `(ptr, name, shorthand, default, usage)`
    VarWithShort,
    /// `(val, name, usage)`
    CustomVar,
    /// `(val, name, shorthand, usage)`
    CustomVarShort,
    /// `(name, usage, fn)`
    Func,
}

fn classify_flag_fn(name: &str) -> Option<(CliValueType, FlagStyle, bool)> {
    match name {
        "String" => Some((CliValueType::String, FlagStyle::Standard, false)),
        "StringVar" => Some((CliValueType::String, FlagStyle::VarDefault, false)),
        "StringP" => Some((CliValueType::String, FlagStyle::WithShort, false)),
        "StringVarP" => Some((CliValueType::String, FlagStyle::VarWithShort, false)),
        "StringSlice" => Some((CliValueType::String, FlagStyle::Standard, true)),
        "StringSliceVar" => Some((CliValueType::String, FlagStyle::VarDefault, true)),
        "StringSliceP" => Some((CliValueType::String, FlagStyle::WithShort, true)),
        "StringSliceVarP" => Some((CliValueType::String, FlagStyle::VarWithShort, true)),
        "StringArray" => Some((CliValueType::String, FlagStyle::Standard, true)),
        "StringArrayVar" => Some((CliValueType::String, FlagStyle::VarDefault, true)),
        "StringArrayP" => Some((CliValueType::String, FlagStyle::WithShort, true)),
        "StringArrayVarP" => Some((CliValueType::String, FlagStyle::VarWithShort, true)),
        "Bool" => Some((CliValueType::Bool, FlagStyle::Standard, false)),
        "BoolVar" => Some((CliValueType::Bool, FlagStyle::VarDefault, false)),
        "BoolP" => Some((CliValueType::Bool, FlagStyle::WithShort, false)),
        "BoolVarP" => Some((CliValueType::Bool, FlagStyle::VarWithShort, false)),
        "Int" | "Int32" | "Int64" | "Uint" | "Uint32" | "Uint64" => {
            Some((CliValueType::Int, FlagStyle::Standard, false))
        }
        "IntVar" | "Int32Var" | "Int64Var" | "UintVar" | "Uint32Var" | "Uint64Var" => {
            Some((CliValueType::Int, FlagStyle::VarDefault, false))
        }
        "IntP" | "Int32P" | "Int64P" | "UintP" | "Uint32P" | "Uint64P" => {
            Some((CliValueType::Int, FlagStyle::WithShort, false))
        }
        "IntVarP" | "Int32VarP" | "Int64VarP" | "UintVarP" | "Uint32VarP" | "Uint64VarP" => {
            Some((CliValueType::Int, FlagStyle::VarWithShort, false))
        }
        "IntSlice" | "IntSliceP" => {
            let style = if name.ends_with('P') {
                FlagStyle::WithShort
            } else {
                FlagStyle::Standard
            };
            Some((CliValueType::Int, style, true))
        }
        "Count" => Some((CliValueType::Int, FlagStyle::Standard, true)),
        "CountVar" => Some((CliValueType::Int, FlagStyle::VarDefault, true)),
        "CountP" => Some((CliValueType::Int, FlagStyle::WithShort, true)),
        "CountVarP" => Some((CliValueType::Int, FlagStyle::VarWithShort, true)),
        "Float32" | "Float64" => Some((CliValueType::Float, FlagStyle::Standard, false)),
        "Float32Var" | "Float64Var" => Some((CliValueType::Float, FlagStyle::VarDefault, false)),
        "Float32P" | "Float64P" => Some((CliValueType::Float, FlagStyle::WithShort, false)),
        "Float32VarP" | "Float64VarP" => {
            Some((CliValueType::Float, FlagStyle::VarWithShort, false))
        }
        "Duration" => Some((CliValueType::String, FlagStyle::Standard, false)),
        "DurationVar" => Some((CliValueType::String, FlagStyle::VarDefault, false)),
        "DurationP" => Some((CliValueType::String, FlagStyle::WithShort, false)),
        "DurationVarP" => Some((CliValueType::String, FlagStyle::VarWithShort, false)),
        "Var" => Some((CliValueType::String, FlagStyle::CustomVar, false)),
        "VarP" => Some((CliValueType::String, FlagStyle::CustomVarShort, false)),
        "TextVar" => Some((CliValueType::String, FlagStyle::VarDefault, false)),
        "Func" => Some((CliValueType::String, FlagStyle::Func, false)),
        "BoolFunc" => Some((CliValueType::Bool, FlagStyle::Func, false)),
        _ => None,
    }
}

fn scan_flag_calls(
    file: &GoFileData,
    cobra_cmds: &BTreeMap<String, GoCommandNode>,
    flag_set_aliases: &HashMap<String, String>,
    cobra_calls: &mut Vec<(String, CliFlagDoc)>,
    flagsets: &mut BTreeMap<String, GoFlagSetNode>,
    root_flags: &mut Vec<CliFlagDoc>,
) {
    let masked = &file.lexed.masked;
    let bytes = masked.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'.'
            && let Some((fn_name, fn_end)) = read_ident(masked, i + 1)
            && let Some((val_ty, style, repeatable)) = classify_flag_fn(fn_name)
            && bytes.get(skip_ws(masked, fn_end)) == Some(&b'(')
        {
            let open = skip_ws(masked, fn_end);
            let Some(close) = find_matching_delim(masked, open, b'(', b')') else {
                i += 1;
                continue;
            };
            let Some(receiver) =
                resolve_flag_receiver(masked, i, cobra_cmds, flagsets, flag_set_aliases)
            else {
                i = fn_end;
                continue;
            };
            if let Some(flag) =
                build_go_flag(file, open, close, val_ty, style, repeatable, &receiver)
            {
                match receiver {
                    FlagReceiver::Root => root_flags.push(flag),
                    FlagReceiver::Cobra(var) => cobra_calls.push((var, flag)),
                    FlagReceiver::FlagSet(var) => {
                        if let Some(fs_node) = flagsets.get_mut(&var) {
                            fs_node.flags.push(flag);
                        }
                    }
                }
            }
            i = close + 1;
            continue;
        }
        i += 1;
    }
}

enum FlagReceiver {
    Root,
    Cobra(String),
    FlagSet(String),
}

fn resolve_flag_receiver(
    masked: &str,
    dot_pos: usize,
    cobra_cmds: &BTreeMap<String, GoCommandNode>,
    flagsets: &BTreeMap<String, GoFlagSetNode>,
    flag_set_aliases: &HashMap<String, String>,
) -> Option<FlagReceiver> {
    let before = masked[..dot_pos].trim_end();
    for suffix in [".Flags()", ".PersistentFlags()"] {
        if let Some(owner_part) = before.strip_suffix(suffix)
            && let Some(owner) = ident_from_end(owner_part)
        {
            return Some(FlagReceiver::Cobra(owner.to_owned()));
        }
    }
    let recv = ident_from_end(before)?;
    if recv == "flag" || recv == "pflag" {
        return Some(FlagReceiver::Root);
    }
    if flagsets.contains_key(recv) {
        return Some(FlagReceiver::FlagSet(recv.to_owned()));
    }
    if let Some(owner) = flag_set_aliases.get(recv) {
        return Some(FlagReceiver::Cobra(owner.clone()));
    }
    if cobra_cmds.contains_key(recv) {
        return Some(FlagReceiver::Cobra(recv.to_owned()));
    }
    None
}

fn build_go_flag(
    file: &GoFileData,
    open: usize,
    close: usize,
    value_type: CliValueType,
    style: FlagStyle,
    repeatable: bool,
    receiver: &FlagReceiver,
) -> Option<CliFlagDoc> {
    let masked = &file.lexed.masked;
    let args = split_top_level_ranges(masked, open + 1, close, b',');
    let (name_idx, short_idx, default_idx, usage_idx) = match style {
        FlagStyle::Standard => (0, None, Some(1), Some(2)),
        FlagStyle::VarDefault => (1, None, Some(2), Some(3)),
        FlagStyle::WithShort => (0, Some(1), Some(2), Some(3)),
        FlagStyle::VarWithShort => (1, Some(2), Some(3), Some(4)),
        FlagStyle::CustomVar => (1, None, None, Some(2)),
        FlagStyle::CustomVarShort => (1, Some(2), None, Some(3)),
        FlagStyle::Func => (0, None, None, Some(1)),
    };
    let &(ns, ne) = args.get(name_idx)?;
    let (name, _) = string_arg_in_range(file, ns, ne)?;
    if name.is_empty() {
        return None;
    }
    let short = short_idx
        .and_then(|idx| args.get(idx))
        .and_then(|&(s, e)| string_arg_in_range(file, s, e))
        .map(|(s, _)| s)
        .filter(|s| !s.is_empty());
    let (long, short) = if short.is_none()
        && matches!(receiver, FlagReceiver::Root | FlagReceiver::FlagSet(_))
        && name.len() == 1
    {
        (None, Some(name))
    } else {
        (Some(name), short)
    };
    let default = default_idx
        .and_then(|idx| args.get(idx))
        .and_then(|&(s, e)| parse_go_default_arg(file, s, e, &value_type));
    let help = usage_idx
        .and_then(|idx| args.get(idx))
        .and_then(|&(s, e)| string_arg_in_range(file, s, e))
        .map(|(s, _)| s)
        .filter(|s| !s.is_empty());
    let start_line = file.lines.line_index(open);
    let end_line = file.lines.line_index(close);
    let citation = file.lines.citation(&file.rel, start_line, end_line);
    Some(CliFlagDoc {
        short,
        long,
        aliases: Vec::new(),
        value_type,
        default,
        repeatable,
        required: false,
        conflicts: Vec::new(),
        env_var: None,
        config_key: None,
        help,
        citation: Some(citation),
    })
}

fn parse_go_default_arg(
    file: &GoFileData,
    start: usize,
    end: usize,
    value_type: &CliValueType,
) -> Option<Value> {
    if let Some((s, _)) = string_arg_in_range(file, start, end) {
        return Some(parse_json_default(&s, value_type));
    }
    let raw = file.lexed.masked[start..end].trim();
    if raw.is_empty() || raw == "nil" {
        return None;
    }
    match value_type {
        CliValueType::Bool => match raw {
            "true" => Some(Value::Bool(true)),
            "false" => Some(Value::Bool(false)),
            _ => None,
        },
        CliValueType::Int => raw.replace('_', "").parse::<i64>().ok().map(Value::from),
        CliValueType::Float => raw
            .replace('_', "")
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number),
        _ => None,
    }
}

fn scan_cobra_markers(
    file: &GoFileData,
    required_marks: &mut Vec<(String, String)>,
    exclusive_marks: &mut Vec<(String, Vec<String>)>,
) {
    let masked = &file.lexed.masked;
    for pat in [".MarkFlagRequired(", ".MarkPersistentFlagRequired("] {
        let mut search = 0usize;
        while let Some(rel) = masked[search..].find(pat) {
            let dot_pos = search + rel;
            search = dot_pos + pat.len();
            let Some(owner) = ident_before_dot(masked, dot_pos) else {
                continue;
            };
            let open = dot_pos + pat.len() - 1;
            let Some(close) = find_matching_delim(masked, open, b'(', b')') else {
                continue;
            };
            if let Some((flag_name, _)) = string_arg_in_range(file, open + 1, close)
                && !flag_name.is_empty()
            {
                required_marks.push((owner.to_owned(), flag_name));
            }
        }
    }
    let pat = ".MarkFlagsMutuallyExclusive(";
    let mut search = 0usize;
    while let Some(rel) = masked[search..].find(pat) {
        let dot_pos = search + rel;
        search = dot_pos + pat.len();
        let Some(owner) = ident_before_dot(masked, dot_pos) else {
            continue;
        };
        let open = dot_pos + pat.len() - 1;
        let Some(close) = find_matching_delim(masked, open, b'(', b')') else {
            continue;
        };
        let group = all_strings_in_range(file, open + 1, close);
        if group.len() >= 2 {
            exclusive_marks.push((owner.to_owned(), group));
        }
    }
}

// ---------------------------------------------------------------------------
// os.Getenv / os.LookupEnv / os.Exit scanning
// ---------------------------------------------------------------------------

fn scan_env_and_exit_calls(
    file: &GoFileData,
    env_hits: &mut Vec<(String, Citation)>,
    exit_hits: &mut Vec<(i32, Citation)>,
) {
    let masked = &file.lexed.masked;
    for pat in ["os.Getenv(", "os.LookupEnv("] {
        let mut search = 0usize;
        while let Some(rel) = masked[search..].find(pat) {
            let pos = search + rel;
            search = pos + pat.len();
            if pos > 0 && is_ident_continue(masked.as_bytes()[pos - 1]) {
                continue;
            }
            let open = pos + pat.len() - 1;
            let Some(close) = find_matching_delim(masked, open, b'(', b')') else {
                continue;
            };
            if let Some((name, _)) = string_arg_in_range(file, open + 1, close)
                && !name.is_empty()
            {
                let start_line = file.lines.line_index(pos);
                let end_line = file.lines.line_index(close);
                env_hits.push((name, file.lines.citation(&file.rel, start_line, end_line)));
            }
        }
    }
    let pat = "os.Exit(";
    let mut search = 0usize;
    while let Some(rel) = masked[search..].find(pat) {
        let pos = search + rel;
        search = pos + pat.len();
        if pos > 0 && is_ident_continue(masked.as_bytes()[pos - 1]) {
            continue;
        }
        let open = pos + pat.len() - 1;
        let Some(close) = find_matching_delim(masked, open, b'(', b')') else {
            continue;
        };
        let arg = masked[open + 1..close].trim().replace('_', "");
        if !arg.is_empty()
            && arg.bytes().all(|b| b.is_ascii_digit())
            && let Ok(code) = arg.parse::<i32>()
        {
            let start_line = file.lines.line_index(pos);
            let end_line = file.lines.line_index(close);
            exit_hits.push((code, file.lines.citation(&file.rel, start_line, end_line)));
        }
    }
}

// ---------------------------------------------------------------------------
// String & lexical helpers
// ---------------------------------------------------------------------------

fn string_arg_in_range(file: &GoFileData, start: usize, end: usize) -> Option<(String, usize)> {
    let s = skip_ws(&file.lexed.no_comments, start);
    if s >= end {
        return None;
    }
    let idx = file
        .lexed
        .strings
        .binary_search_by_key(&s, |gs| gs.start)
        .ok()?;
    let gs = file.lexed.strings[idx];
    if gs.end > end || (gs.quote != b'"' && gs.quote != b'`') {
        return None;
    }
    let value = unquote_go_string(&file.source, gs.quote, gs.content(&file.source));
    Some((value, gs.end))
}

fn all_strings_in_range(file: &GoFileData, start: usize, end: usize) -> Vec<String> {
    let mut out = Vec::new();
    for gs in &file.lexed.strings {
        if gs.start >= start && gs.end <= end && (gs.quote == b'"' || gs.quote == b'`') {
            out.push(unquote_go_string(
                &file.source,
                gs.quote,
                gs.content(&file.source),
            ));
        }
    }
    out
}

fn unquote_go_string(_source: &str, quote: u8, raw: &str) -> String {
    if quote == b'`' {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => break,
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn preceding_go_var_name(masked: &str, pos: usize) -> Option<String> {
    let mut before = masked[..pos].trim_end();
    if let Some(stripped) = before.strip_suffix('&') {
        before = stripped.trim_end();
    }
    let before = if let Some(stripped) = before.strip_suffix(":=") {
        stripped.trim_end()
    } else {
        let stripped = before.strip_suffix('=')?;
        stripped.trim_end()
    };
    ident_from_end(before).map(str::to_owned)
}

fn ident_before_dot(masked: &str, dot_pos: usize) -> Option<&str> {
    ident_from_end(masked[..dot_pos].trim_end())
}

fn ident_from_end(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let end = bytes.len();
    let mut start = end;
    while start > 0 && is_ident_continue(bytes[start - 1]) {
        start -= 1;
    }
    if start < end && is_ident_start(bytes[start]) {
        Some(&text[start..end])
    } else {
        None
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn skip_ws(text: &str, mut idx: usize) -> usize {
    let bytes = text.as_bytes();
    while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
        idx += 1;
    }
    idx
}

fn read_ident(text: &str, idx: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let start = skip_ws(text, idx);
    if !bytes.get(start).is_some_and(|b| is_ident_start(*b)) {
        return None;
    }
    let mut end = start + 1;
    while end < bytes.len() && is_ident_continue(bytes[end]) {
        end += 1;
    }
    Some((&text[start..end], end))
}

fn find_matching_delim(text: &str, open_idx: usize, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(open_idx) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate().skip(open_idx) {
        if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn split_top_level_ranges(text: &str, start: usize, end: usize, sep: u8) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut seg_start = start;
    let mut paren = 0usize;
    let mut bracket = 0usize;
    let mut brace = 0usize;
    for (i, &b) in bytes
        .iter()
        .enumerate()
        .take(end.min(bytes.len()))
        .skip(start)
    {
        match b {
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => bracket += 1,
            b']' => bracket = bracket.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            _ if b == sep && paren == 0 && bracket == 0 && brace == 0 => {
                out.push((seg_start, i));
                seg_start = i + 1;
            }
            _ => {}
        }
    }
    if seg_start < end {
        out.push((seg_start, end));
    }
    out
}
