//! Deterministic Rust `clap` discovery adapter (derive and builder APIs).
//!
//! Supports:
//! - Derive API: `#[derive(Parser)]`, `#[derive(Subcommand)]`,
//!   `#[derive(Args)]`, `#[derive(ValueEnum)]`, `#[command(...)]`,
//!   `#[arg(...)]`, `#[value(...)]`, doc comments as help prose,
//!   `#[command(flatten)]`, and nested subcommand enum recursion.
//! - Builder API: `Command::new(...)`, `.alias(...)`, `.subcommand(...)`,
//!   `.arg(Arg::new(...)...)`, and `let`-bound subcommand assembly.
//! - Standalone `std::env::var`/`env::var`/`var_os` and
//!   `std::process::exit(N)`/`process::exit(N)`/`ExitCode::from(N)` scanning
//!   over lexically masked code so comments and prose strings cannot spoof.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::core::cli_contract::{
    CliCommandDoc, CliContractDoc, CliExitCodeDoc, CliFlagDoc, CliPositionalDoc, CliValueType,
};
use crate::core::fragment::Citation;
use crate::io::citation_reader::MAX_SPAN_LINE_DIFF;

use super::{
    CliAdapterError, CliDiscoverOptions, CliDiscoveryAdapter, CliDiscoveryExclusion,
    CliDiscoveryResult, CliEvidenceKind, CliEvidenceRecord, DetectBudget, LineMap,
    MAX_DETECT_DEPTH, MAX_DETECT_FILE_BYTES, collect_source_files, format_command_subject,
    is_test_path, normalize_flag_conflict_refs, parse_json_default, push_evidence, repo_dir_name,
    should_skip_dir, sort_and_dedup_evidence, sort_command_doc, to_kebab_case,
};

const ADAPTER_ID: &str = "rust-clap";

/// Rust `clap` CLI discovery adapter.
#[derive(Debug, Default)]
pub struct RustClapAdapter;

impl CliDiscoveryAdapter for RustClapAdapter {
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
    let cargo = dir.join("Cargo.toml");
    if cargo.is_file() {
        let within = fs::metadata(&cargo)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
        if within
            && budget.take()
            && let Ok(content) = fs::read_to_string(&cargo)
            && cargo_toml_has_clap(&content)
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
        } else if file_type.is_file() && name.ends_with(".rs") && !is_test_path(&name) {
            let within = fs::metadata(&path)
                .is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_DETECT_FILE_BYTES);
            if !within || !budget.take() {
                continue;
            }
            if let Ok(content) = fs::read_to_string(&path)
                && rs_uses_clap(&content)
            {
                return true;
            }
        }
    }
    false
}

fn cargo_toml_has_clap(content: &str) -> bool {
    content.lines().any(|line| {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            return false;
        }
        let table = line.trim_start_matches('[').trim_end_matches(']').trim();
        if matches!(
            table,
            "dependencies.clap"
                | "workspace.dependencies.clap"
                | "dev-dependencies.clap"
                | "build-dependencies.clap"
        ) {
            return true;
        }
        let Some((key, _)) = line.split_once('=') else {
            return false;
        };
        let key = key.trim().trim_matches(|ch| ch == '"' || ch == '\'');
        key == "clap" || key.starts_with("clap.")
    })
}

fn read_cargo_package_name(repo_root: &Path) -> Option<String> {
    let content = fs::read_to_string(repo_root.join("Cargo.toml")).ok()?;
    let mut in_package = false;
    for line in content.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package
            && let Some((key, val)) = trimmed.split_once('=')
            && key.trim() == "name"
        {
            let name = val.trim().trim_matches(|ch| ch == '"' || ch == '\'');
            if !name.is_empty() {
                return Some(name.to_owned());
            }
        }
    }
    None
}

fn rs_uses_clap(content: &str) -> bool {
    let lexed = lex_rust(content);
    let masked = &lexed.masked;
    if contains_ident_path(masked, &["clap"])
        || (masked.contains("derive")
            && (masked.contains("Parser") || masked.contains("Subcommand")))
    {
        return true;
    }
    has_clap_builder_signal(masked)
}

fn has_clap_builder_signal(masked: &str) -> bool {
    let mut search = 0usize;
    while let Some(rel) = masked[search..].find("Command::new(") {
        let pos = search + rel;
        search = pos + "Command::new(".len();
        if is_process_command_prefix(masked, pos) {
            continue;
        }
        let tail_end = (pos + 600).min(masked.len());
        let tail = &masked[pos..tail_end];
        if (tail.contains(".about(")
            || tail.contains(".subcommand(")
            || tail.contains(".subcommand_required(")
            || tail.contains("Arg::new("))
            && !tail.contains(".output(")
            && !tail.contains(".status(")
            && !tail.contains(".spawn(")
        {
            return true;
        }
    }
    false
}

fn is_process_command_prefix(masked: &str, cmd_pos: usize) -> bool {
    let before = masked[..cmd_pos].trim_end();
    before.ends_with("process::")
}

mod lexer;
mod parse;

use self::lexer::*;
use self::parse::*;

// ---------------------------------------------------------------------------
// File scanning data structures
// ---------------------------------------------------------------------------

struct RustFileData {
    rel: String,
    source: String,
    lexed: RustLexed,
    lines: LineMap,
}

struct DeriveField {
    ident: String,
    ty: String,
    is_subcommand: bool,
    is_flatten: bool,
    skip: bool,
    short: Option<String>,
    long: Option<String>,
    aliases: Vec<String>,
    env_var: Option<String>,
    default: Option<Value>,
    required: Option<bool>,
    global: bool,
    conflicts_with: Vec<String>,
    value_enum: bool,
    value_name: Option<String>,
    help: Option<String>,
    citation: Citation,
}

struct DeriveStruct {
    name: String,
    is_parser: bool,
    command_name: Option<String>,
    about: Option<String>,
    aliases: Vec<String>,
    citation: Citation,
    fields: Vec<DeriveField>,
}

struct DeriveVariant {
    ident: String,
    command_name: String,
    aliases: Vec<String>,
    about: Option<String>,
    value_name: Option<String>,
    skip: bool,
    payload_ty: Option<String>,
    inline_fields: Vec<DeriveField>,
    citation: Citation,
}

struct DeriveEnum {
    name: String,
    is_subcommand: bool,
    is_value_enum: bool,
    variants: Vec<DeriveVariant>,
}

struct BuilderCommand {
    name: String,
    about: Option<String>,
    aliases: Vec<String>,
    args: Vec<BuilderArg>,
    subcommands: Vec<BuilderSubRef>,
    citation: Citation,
}

enum BuilderSubRef {
    Inline(Box<BuilderCommand>),
    Var(String),
}

struct BuilderArg {
    id: String,
    short: Option<String>,
    long: Option<String>,
    aliases: Vec<String>,
    env_var: Option<String>,
    default: Option<Value>,
    required: Option<bool>,
    repeatable: bool,
    value_type: CliValueType,
    conflicts_with: Vec<String>,
    value_name: Option<String>,
    help: Option<String>,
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
        collect_source_files(repo_root, ADAPTER_ID, ".rs", opts.include_tests)?;

    let mut files = Vec::with_capacity(file_paths.len());
    for (rel, path) in file_paths {
        let raw = fs::read_to_string(&path).map_err(|err| {
            CliAdapterError::new(format!("{ADAPTER_ID}: failed to read {rel}: {err}"))
        })?;
        let (effective, skipped_cfg_test) = if opts.include_tests {
            (raw, false)
        } else {
            mask_cfg_test_items(&raw)
        };
        if skipped_cfg_test {
            exclusions.push(CliDiscoveryExclusion::test_code(rel.clone()));
        }
        let lexed = lex_rust(&effective);
        let lines = LineMap::new(&effective);
        files.push(RustFileData {
            rel,
            source: effective,
            lexed,
            lines,
        });
    }

    let mut structs: BTreeMap<String, DeriveStruct> = BTreeMap::new();
    let mut subcommand_enums: BTreeMap<String, DeriveEnum> = BTreeMap::new();
    let mut value_enums: BTreeMap<String, DeriveEnum> = BTreeMap::new();
    let mut builder_roots: Vec<BuilderCommand> = Vec::new();
    let mut builder_vars: HashMap<String, BuilderCommand> = HashMap::new();
    let mut env_hits: Vec<(String, Citation)> = Vec::new();
    let mut exit_hits: Vec<(i32, Citation)> = Vec::new();

    for file in &files {
        scan_derive_items(file, &mut structs, &mut subcommand_enums, &mut value_enums);
        scan_builder_commands(file, &mut builder_roots, &mut builder_vars);
        scan_env_and_exit_calls(file, &mut env_hits, &mut exit_hits);
    }

    let fallback_name =
        read_cargo_package_name(repo_root).unwrap_or_else(|| repo_dir_name(repo_root));
    let mut contract = CliContractDoc::new(fallback_name);
    let mut commands: BTreeMap<Vec<String>, CliCommandDoc> = BTreeMap::new();
    let mut evidence: Vec<CliEvidenceRecord> = Vec::new();

    // 1. Derive API: pick root Parser struct (prefer one with subcommand field).
    let root_parser = structs.values().filter(|s| s.is_parser).max_by_key(|s| {
        let has_sub = s.fields.iter().any(|f| f.is_subcommand);
        let has_name = s.command_name.is_some();
        (has_sub, has_name, s.fields.len())
    });

    if let Some(root) = root_parser {
        if let Some(name) = &root.command_name {
            contract.name = name.clone();
        }
        contract.about = root.about.clone();
        let mut visited_structs = HashSet::new();
        let mut visited_enums = HashSet::new();
        emit_derive_struct_command(
            root,
            &[],
            root.aliases.clone(),
            root.about.clone(),
            &structs,
            &subcommand_enums,
            &value_enums,
            &mut visited_structs,
            &mut visited_enums,
            &mut commands,
            &mut evidence,
        );
    } else if !builder_roots.is_empty() {
        // 2. Builder API roots (when no derive Parser exists).
        let primary = &builder_roots[0];
        if !primary.name.trim().is_empty() {
            contract.name = primary.name.clone();
        }
        contract.about = primary.about.clone();
        let mut visited_vars = HashSet::new();
        emit_builder_command(
            primary,
            &[],
            &builder_vars,
            &mut visited_vars,
            &mut commands,
            &mut evidence,
        );
    } else {
        // Still surface standalone builder roots if present without parser
        for root in &builder_roots {
            let mut visited_vars = HashSet::new();
            emit_builder_command(
                root,
                &[],
                &builder_vars,
                &mut visited_vars,
                &mut commands,
                &mut evidence,
            );
        }
    }

    // 3. Attach standalone exit codes and env-var evidence.
    if !env_hits.is_empty() || !exit_hits.is_empty() {
        let root_cmd = commands.entry(Vec::new()).or_insert_with(|| CliCommandDoc {
            path: Vec::new(),
            aliases: Vec::new(),
            flags: Vec::new(),
            positionals: Vec::new(),
            exit_codes: Vec::new(),
            outputs: Vec::new(),
            help: contract.about.clone(),
            citation: None,
        });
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

// ---------------------------------------------------------------------------
// Derive emission
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn emit_derive_struct_command(
    st: &DeriveStruct,
    path: &[String],
    aliases: Vec<String>,
    about: Option<String>,
    structs: &BTreeMap<String, DeriveStruct>,
    subcommand_enums: &BTreeMap<String, DeriveEnum>,
    value_enums: &BTreeMap<String, DeriveEnum>,
    visited_structs: &mut HashSet<String>,
    visited_enums: &mut HashSet<String>,
    commands: &mut BTreeMap<Vec<String>, CliCommandDoc>,
    evidence: &mut Vec<CliEvidenceRecord>,
) {
    let mut cmd = commands.remove(path).unwrap_or_else(|| CliCommandDoc {
        path: path.to_vec(),
        aliases: aliases.clone(),
        flags: Vec::new(),
        positionals: Vec::new(),
        exit_codes: Vec::new(),
        outputs: Vec::new(),
        help: about.clone(),
        citation: Some(st.citation.clone()),
    });
    if cmd.citation.is_none() {
        cmd.citation = Some(st.citation.clone());
    }
    if cmd.help.is_none() {
        cmd.help = about;
    }
    cmd.aliases.extend(aliases);
    push_evidence(
        evidence,
        CliEvidenceKind::Command,
        path,
        format_command_subject(path),
        cmd.citation.as_ref().unwrap_or(&st.citation),
    );

    let mut sub_enums_to_visit: Vec<String> = Vec::new();
    let mut pos_idx = cmd.positionals.len();
    collect_struct_fields(
        st,
        path,
        structs,
        value_enums,
        &mut HashSet::from([st.name.clone()]),
        &mut cmd,
        &mut pos_idx,
        &mut sub_enums_to_visit,
        evidence,
    );
    commands.insert(path.to_vec(), cmd);

    if visited_structs.insert(st.name.clone()) {
        for enum_name in sub_enums_to_visit {
            if let Some(en) = subcommand_enums.get(&enum_name)
                && visited_enums.insert(en.name.clone())
            {
                emit_subcommand_enum(
                    en,
                    path,
                    structs,
                    subcommand_enums,
                    value_enums,
                    visited_structs,
                    visited_enums,
                    commands,
                    evidence,
                );
                visited_enums.remove(&en.name);
            }
        }
        visited_structs.remove(&st.name);
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_struct_fields(
    st: &DeriveStruct,
    path: &[String],
    structs: &BTreeMap<String, DeriveStruct>,
    value_enums: &BTreeMap<String, DeriveEnum>,
    flatten_guard: &mut HashSet<String>,
    cmd: &mut CliCommandDoc,
    pos_idx: &mut usize,
    sub_enums_to_visit: &mut Vec<String>,
    evidence: &mut Vec<CliEvidenceRecord>,
) {
    for field in &st.fields {
        if field.skip {
            continue;
        }
        let base_ty = unwrap_option_vec_box(&field.ty).0;
        if field.is_subcommand {
            if !base_ty.is_empty() {
                sub_enums_to_visit.push(base_ty);
            }
            continue;
        }
        if field.is_flatten {
            if let Some(target) = structs.get(&base_ty)
                && flatten_guard.insert(target.name.clone())
            {
                collect_struct_fields(
                    target,
                    path,
                    structs,
                    value_enums,
                    flatten_guard,
                    cmd,
                    pos_idx,
                    sub_enums_to_visit,
                    evidence,
                );
            }
            continue;
        }
        emit_derive_field(field, path, value_enums, cmd, pos_idx, evidence);
    }
}

fn emit_derive_field(
    field: &DeriveField,
    path: &[String],
    value_enums: &BTreeMap<String, DeriveEnum>,
    cmd: &mut CliCommandDoc,
    pos_idx: &mut usize,
    evidence: &mut Vec<CliEvidenceRecord>,
) {
    let (base_ty, is_opt, is_vec) = unwrap_option_vec_box(&field.ty);
    let value_type = rust_type_to_cli_type(&base_ty, field.value_enum, value_enums);
    let is_bool = value_type == CliValueType::Bool;
    let required = field
        .required
        .unwrap_or(!(field.default.is_some() || is_opt || is_vec || is_bool));
    if let Some(env_name) = &field.env_var {
        push_evidence(
            evidence,
            CliEvidenceKind::EnvVar,
            path,
            env_name.clone(),
            &field.citation,
        );
    }
    if field.long.is_some() || field.short.is_some() {
        let flag = CliFlagDoc {
            short: field.short.clone(),
            long: field.long.clone(),
            aliases: field.aliases.clone(),
            value_type,
            default: field.default.clone(),
            repeatable: is_vec,
            required,
            conflicts: field.conflicts_with.clone(),
            env_var: field.env_var.clone(),
            config_key: None,
            help: field.help.clone(),
            citation: Some(field.citation.clone()),
        };
        push_evidence(
            evidence,
            CliEvidenceKind::Flag,
            path,
            flag.canonical_id(),
            &field.citation,
        );
        cmd.flags.push(flag);
    } else {
        let name = field
            .value_name
            .clone()
            .unwrap_or_else(|| to_kebab_case(&field.ident).to_ascii_uppercase());
        let pos = CliPositionalDoc {
            index: *pos_idx,
            name: name.clone(),
            value_type,
            required,
            variadic: is_vec,
            default: field.default.clone(),
            help: field.help.clone(),
            citation: Some(field.citation.clone()),
        };
        *pos_idx += 1;
        push_evidence(
            evidence,
            CliEvidenceKind::Positional,
            path,
            name,
            &field.citation,
        );
        cmd.positionals.push(pos);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_subcommand_enum(
    en: &DeriveEnum,
    parent_path: &[String],
    structs: &BTreeMap<String, DeriveStruct>,
    subcommand_enums: &BTreeMap<String, DeriveEnum>,
    value_enums: &BTreeMap<String, DeriveEnum>,
    visited_structs: &mut HashSet<String>,
    visited_enums: &mut HashSet<String>,
    commands: &mut BTreeMap<Vec<String>, CliCommandDoc>,
    evidence: &mut Vec<CliEvidenceRecord>,
) {
    for var in &en.variants {
        if var.skip {
            continue;
        }
        let mut sub_path = parent_path.to_vec();
        sub_path.push(var.command_name.clone());
        let mut cmd = CliCommandDoc {
            path: sub_path.clone(),
            aliases: var.aliases.clone(),
            flags: Vec::new(),
            positionals: Vec::new(),
            exit_codes: Vec::new(),
            outputs: Vec::new(),
            help: var.about.clone(),
            citation: Some(var.citation.clone()),
        };
        push_evidence(
            evidence,
            CliEvidenceKind::Command,
            &sub_path,
            format_command_subject(&sub_path),
            &var.citation,
        );

        if let Some(payload) = &var.payload_ty {
            let (base_ty, _, _) = unwrap_option_vec_box(payload);
            if let Some(st) = structs.get(&base_ty) {
                commands.insert(sub_path.clone(), cmd);
                emit_derive_struct_command(
                    st,
                    &sub_path,
                    var.aliases.clone(),
                    var.about.clone(),
                    structs,
                    subcommand_enums,
                    value_enums,
                    visited_structs,
                    visited_enums,
                    commands,
                    evidence,
                );
                continue;
            }
            if let Some(nested_enum) = subcommand_enums.get(&base_ty) {
                commands.insert(sub_path.clone(), cmd);
                if visited_enums.insert(nested_enum.name.clone()) {
                    emit_subcommand_enum(
                        nested_enum,
                        &sub_path,
                        structs,
                        subcommand_enums,
                        value_enums,
                        visited_structs,
                        visited_enums,
                        commands,
                        evidence,
                    );
                    visited_enums.remove(&nested_enum.name);
                }
                continue;
            }
        }
        if !var.inline_fields.is_empty() {
            let mut pos_idx = 0usize;
            for field in &var.inline_fields {
                if !field.skip && !field.is_subcommand && !field.is_flatten {
                    emit_derive_field(
                        field,
                        &sub_path,
                        value_enums,
                        &mut cmd,
                        &mut pos_idx,
                        evidence,
                    );
                }
            }
        }
        commands.insert(sub_path, cmd);
    }
}

// ---------------------------------------------------------------------------
// Builder emission
// ---------------------------------------------------------------------------

fn emit_builder_command(
    bc: &BuilderCommand,
    path: &[String],
    vars: &HashMap<String, BuilderCommand>,
    visited_vars: &mut HashSet<String>,
    commands: &mut BTreeMap<Vec<String>, CliCommandDoc>,
    evidence: &mut Vec<CliEvidenceRecord>,
) {
    let mut cmd = CliCommandDoc {
        path: path.to_vec(),
        aliases: bc.aliases.clone(),
        flags: Vec::new(),
        positionals: Vec::new(),
        exit_codes: Vec::new(),
        outputs: Vec::new(),
        help: bc.about.clone(),
        citation: Some(bc.citation.clone()),
    };
    push_evidence(
        evidence,
        CliEvidenceKind::Command,
        path,
        format_command_subject(path),
        &bc.citation,
    );
    let mut pos_idx = 0usize;
    for arg in &bc.args {
        if let Some(env_name) = &arg.env_var {
            push_evidence(
                evidence,
                CliEvidenceKind::EnvVar,
                path,
                env_name.clone(),
                &arg.citation,
            );
        }
        let required = arg
            .required
            .unwrap_or_else(|| arg.default.is_none() && arg.value_type != CliValueType::Bool);
        if arg.long.is_some() || arg.short.is_some() {
            let flag = CliFlagDoc {
                short: arg.short.clone(),
                long: arg.long.clone(),
                aliases: arg.aliases.clone(),
                value_type: arg.value_type.clone(),
                default: arg.default.clone(),
                repeatable: arg.repeatable,
                required,
                conflicts: arg.conflicts_with.clone(),
                env_var: arg.env_var.clone(),
                config_key: None,
                help: arg.help.clone(),
                citation: Some(arg.citation.clone()),
            };
            push_evidence(
                evidence,
                CliEvidenceKind::Flag,
                path,
                flag.canonical_id(),
                &arg.citation,
            );
            cmd.flags.push(flag);
        } else {
            let name = arg
                .value_name
                .clone()
                .unwrap_or_else(|| arg.id.to_ascii_uppercase());
            cmd.positionals.push(CliPositionalDoc {
                index: pos_idx,
                name: name.clone(),
                value_type: arg.value_type.clone(),
                required,
                variadic: arg.repeatable,
                default: arg.default.clone(),
                help: arg.help.clone(),
                citation: Some(arg.citation.clone()),
            });
            pos_idx += 1;
            push_evidence(
                evidence,
                CliEvidenceKind::Positional,
                path,
                name,
                &arg.citation,
            );
        }
    }
    commands.insert(path.to_vec(), cmd);

    for sub in &bc.subcommands {
        match sub {
            BuilderSubRef::Inline(child) => {
                let mut child_path = path.to_vec();
                child_path.push(child.name.clone());
                emit_builder_command(child, &child_path, vars, visited_vars, commands, evidence);
            }
            BuilderSubRef::Var(var_name) => {
                if let Some(child) = vars.get(var_name)
                    && visited_vars.insert(var_name.clone())
                {
                    let mut child_path = path.to_vec();
                    child_path.push(child.name.clone());
                    emit_builder_command(
                        child,
                        &child_path,
                        vars,
                        visited_vars,
                        commands,
                        evidence,
                    );
                    visited_vars.remove(var_name);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Standalone env::var & process::exit / ExitCode::from scanning
// ---------------------------------------------------------------------------

fn scan_env_and_exit_calls(
    file: &RustFileData,
    env_hits: &mut Vec<(String, Citation)>,
    exit_hits: &mut Vec<(i32, Citation)>,
) {
    let masked = &file.lexed.masked;
    for pat in ["env::var(", "env::var_os("] {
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
            if let Some((name, _)) = file.lexed.string_content_at(&file.source, open + 1)
                && !name.is_empty()
            {
                let line = file.lines.line_index(pos);
                let end_line = file.lines.line_index(close);
                env_hits.push((name, file.lines.citation(&file.rel, line, end_line)));
            }
        }
    }
    for pat in ["process::exit(", "ExitCode::from("] {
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
            let arg = file.lexed.masked[open + 1..close].trim().replace('_', "");
            if !arg.is_empty()
                && arg.bytes().all(|b| b.is_ascii_digit())
                && let Ok(code) = arg.parse::<i32>()
            {
                let line = file.lines.line_index(pos);
                let end_line = file.lines.line_index(close);
                exit_hits.push((code, file.lines.citation(&file.rel, line, end_line)));
            }
        }
    }
}
