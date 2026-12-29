//! Deterministic generation of per-command CLI port briefs.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::brief::acceptance_checklist;
use crate::core::cli_contract::{
    CliCommandDoc, CliCommandFingerprint, CliConfigKeyDoc, CliContractDoc, CliExitCodeDoc,
    CliFlagDoc, CliOutputChannel, CliOutputDoc, CliPositionalDoc, CliValueType,
    cli_contract_fingerprint, cli_fingerprint_sha256,
};
use crate::core::fragment::Citation;
use crate::io::citation_reader::{MAX_SPAN_LINE_DIFF, normalized_content_lines};

use super::manifest::{
    CLI_BRIEF_VERSION, CLI_COMMANDS_DIR, CLI_INDEX_FILENAME, CLI_PROBE_TEMPLATE_FILENAME,
    CliBriefEntry, CliBriefError, CliBriefManifest, command_slug,
};
use super::markdown::{CliBriefBundle, render_index_markdown};

/// Effective option resolution precedence recorded on every env binding.
pub const CLI_ENV_PRECEDENCE: [&str; 4] = ["flag", "env", "config", "default"];

/// Options for generating and writing a CLI port brief bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliBriefOptions {
    /// Path to the concrete `cli-contract.json` document.
    pub contract: PathBuf,
    /// Optional source repository checkout for repo-confined excerpts.
    pub source: Option<PathBuf>,
    /// Optional command selectors (empty selects every command).
    pub commands: Vec<String>,
    /// New or empty output directory for the bundle.
    pub out: PathBuf,
}

/// Summary returned after writing a CLI port brief bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliBriefResult {
    /// Output bundle directory.
    pub out_dir: PathBuf,
    /// Generated bundle manifest.
    pub manifest: CliBriefManifest,
    /// Total number of files written.
    pub files: usize,
    /// Number of source excerpts loaded from `--source`.
    pub excerpts_loaded: usize,
    /// Number of source excerpts degraded as unavailable.
    pub excerpts_degraded: usize,
}

/// Environment variable binding derived from a command flag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliEnvBinding {
    /// Environment variable name.
    pub env_var: String,
    /// Canonical flag identifier (`--long`, `-s`, or alias).
    pub flag_id: String,
    /// Backing config key path when declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_key: Option<Vec<String>>,
    /// Whether the flag declares a default value.
    pub has_default: bool,
    /// Typed value domain accepted by the variable.
    pub value_type: CliValueType,
    /// Option precedence order: `flag > env > config > default`.
    pub precedence: Vec<String>,
}

/// Whether a citation's source excerpt was read from the source checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliExcerptStatus {
    Loaded,
    Unavailable,
}

/// Repo-confined source excerpt attached to a cited contract element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliSourceExcerpt {
    /// Element label (e.g. `command`, `flag:--verbose`, `positional:0:file`).
    pub element: String,
    /// Repo-relative source file path from the citation.
    pub file: String,
    /// First cited line (1-based).
    pub start_line: u32,
    /// Last cited line (1-based, inclusive).
    pub end_line: u32,
    /// Load status.
    pub status: CliExcerptStatus,
    /// Source lines read from the repo checkout when `status == loaded`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<Vec<String>>,
    /// Explanation when `status == unavailable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Deterministic JSON source of truth for one CLI command port brief.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliPortBrief {
    /// Brief format version (`"1.0"`).
    pub brief_version: String,
    /// Contract name from `CliContractDoc`.
    pub contract_name: String,
    /// Deterministic filename stem.
    pub slug: String,
    /// Command path segments (empty for the root command).
    pub command_path: Vec<String>,
    /// Sorted unique command aliases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Command help text (prose; excluded from `acceptance_checklist`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// Deterministically sorted flags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<CliFlagDoc>,
    /// Deterministically sorted positional arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub positionals: Vec<CliPositionalDoc>,
    /// Environment variable bindings with precedence `flag > env > config > default`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_bindings: Vec<CliEnvBinding>,
    /// Config keys sliced to those referenced by this command's flags, or all
    /// global config keys if no flag references a specific config key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_keys: Vec<CliConfigKeyDoc>,
    /// Deterministically sorted exit codes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exit_codes: Vec<CliExitCodeDoc>,
    /// Deterministically sorted output channel declarations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<CliOutputDoc>,
    /// Canonical, prose-free acceptance checklist derived directly from
    /// [`cli_contract_fingerprint`].
    pub acceptance_checklist: CliCommandFingerprint,
    /// Repo-confined source excerpts for every cited element (degraded cleanly
    /// when `--source` is omitted or a citation cannot be safely read).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_excerpts: Vec<CliSourceExcerpt>,
    /// Ready-to-edit TOML `[[step]]` probe plan template for this command.
    pub probe_plan_template: String,
}

/// Read a contract document from disk, generate the deterministic bundle, and
/// write it atomically to `options.out`.
///
/// # Errors
///
/// Returns [`CliBriefError`] when the contract cannot be read/validated, a
/// command selector is unknown, the selection is empty, or writing fails.
pub fn run(options: &CliBriefOptions) -> Result<CliBriefResult, CliBriefError> {
    let raw = fs::read_to_string(&options.contract).map_err(|err| CliBriefError::Contract {
        path: options.contract.clone(),
        message: err.to_string(),
    })?;
    let doc: CliContractDoc =
        serde_json::from_str(&raw).map_err(|err| CliBriefError::Contract {
            path: options.contract.clone(),
            message: err.to_string(),
        })?;
    let bundle = generate(&doc, options.source.as_deref(), &options.commands)?;
    let files = bundle.files().len();
    let mut excerpts_loaded = 0usize;
    let mut excerpts_degraded = 0usize;
    for brief in &bundle.briefs {
        for excerpt in &brief.source_excerpts {
            match excerpt.status {
                CliExcerptStatus::Loaded => excerpts_loaded += 1,
                CliExcerptStatus::Unavailable => excerpts_degraded += 1,
            }
        }
    }
    bundle.write_to(&options.out)?;
    Ok(CliBriefResult {
        out_dir: options.out.clone(),
        manifest: bundle.manifest,
        files,
        excerpts_loaded,
        excerpts_degraded,
    })
}

/// Generate a deterministic in-memory [`CliBriefBundle`] from a validated
/// [`CliContractDoc`].
///
/// # Errors
///
/// Returns [`CliBriefError`] on invalid contracts, unknown command selectors,
/// or empty selections.
pub fn generate(
    doc: &CliContractDoc,
    source_repo: Option<&Path>,
    selectors: &[String],
) -> Result<CliBriefBundle, CliBriefError> {
    doc.validate().map_err(CliBriefError::InvalidContract)?;
    if doc.commands.is_empty() {
        return Err(CliBriefError::EmptySelection);
    }

    let mut commands: Vec<&CliCommandDoc> = doc.commands.iter().collect();
    commands.sort_by(|a, b| a.path.cmp(&b.path));
    let selected = select_commands(&commands, selectors)?;
    if selected.is_empty() {
        return Err(CliBriefError::EmptySelection);
    }

    let mut scoped_doc = doc.clone();
    scoped_doc.commands = selected.iter().map(|cmd| (*cmd).clone()).collect();
    let scoped_fp = cli_contract_fingerprint(&scoped_doc);
    let fingerprint_sha256 = cli_fingerprint_sha256(&scoped_fp);

    let mut global_config_keys = doc.config.keys.clone();
    global_config_keys.sort_by(|a, b| a.key_path.cmp(&b.key_path));

    let canonical_source = source_repo.and_then(|root| fs::canonicalize(root).ok());
    let source_err_reason = match (source_repo, &canonical_source) {
        (None, _) => Some("no source repository provided".to_owned()),
        (Some(path), None) => Some(format!(
            "source repository root is missing or unreadable: {}",
            path.display()
        )),
        (Some(_), Some(_)) => None,
    };

    let slugs = assign_unique_slugs(&selected);
    let mut briefs = Vec::with_capacity(selected.len());
    let mut manifest_entries = Vec::with_capacity(selected.len());
    let mut command_paths = Vec::with_capacity(selected.len());
    let mut combined_template = format!(
        "# Probe plan template for CLI contract `{}`\n\
         # Edit `args`, `env`, and expected assertions before running `cli-prober`.\n",
        doc.name
    );

    for (cmd, slug) in selected.into_iter().zip(slugs) {
        let checklist_fp = scoped_fp
            .commands
            .iter()
            .find(|fp| fp.path == cmd.path)
            .cloned()
            .ok_or_else(|| {
                CliBriefError::InvalidContract(format!(
                    "fingerprint missing command {:?}",
                    cmd.path
                ))
            })?;
        let checklist = acceptance_checklist(checklist_fp);

        let mut aliases: Vec<String> = cmd
            .aliases
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        aliases.sort();

        let mut flags = cmd.flags.clone();
        for flag in &mut flags {
            flag.aliases = sort_unique(&flag.aliases);
            flag.conflicts = sort_unique(&flag.conflicts);
        }
        flags.sort_by_key(CliFlagDoc::canonical_id);

        let mut positionals = cmd.positionals.clone();
        positionals.sort_by_key(|p| p.index);

        let mut exit_codes = cmd.exit_codes.clone();
        exit_codes.sort_by_key(|e| e.code);

        let mut outputs = cmd.outputs.clone();
        outputs.sort_by(|a, b| {
            (a.channel.rank(), a.schema_id.as_deref())
                .cmp(&(b.channel.rank(), b.schema_id.as_deref()))
        });

        let env_bindings = build_env_bindings(&flags);
        let config_keys = slice_config_keys(&flags, &global_config_keys);
        let source_excerpts = collect_source_excerpts(
            cmd,
            &flags,
            &positionals,
            &exit_codes,
            &outputs,
            &config_keys,
            canonical_source.as_deref(),
            source_err_reason.as_deref(),
        );
        let probe_plan_template = render_probe_step_template(
            &slug,
            &cmd.path,
            &flags,
            &positionals,
            &env_bindings,
            &exit_codes,
            &outputs,
        );

        combined_template.push('\n');
        combined_template.push_str(&probe_plan_template);

        manifest_entries.push(CliBriefEntry {
            command_path: cmd.path.clone(),
            slug: slug.clone(),
            json_path: format!("{CLI_COMMANDS_DIR}/{slug}.json"),
            markdown_path: format!("{CLI_COMMANDS_DIR}/{slug}.md"),
        });
        command_paths.push(cmd.path.clone());

        briefs.push(CliPortBrief {
            brief_version: CLI_BRIEF_VERSION.to_owned(),
            contract_name: doc.name.clone(),
            slug,
            command_path: cmd.path.clone(),
            aliases,
            help: cmd.help.clone(),
            flags,
            positionals,
            env_bindings,
            config_keys,
            exit_codes,
            outputs,
            acceptance_checklist: checklist,
            source_excerpts,
            probe_plan_template,
        });
    }

    let manifest = CliBriefManifest {
        brief_version: CLI_BRIEF_VERSION.to_owned(),
        contract_name: doc.name.clone(),
        fingerprint_sha256,
        command_paths,
        briefs: manifest_entries,
        index_markdown: CLI_INDEX_FILENAME.to_owned(),
        probe_plan_template: CLI_PROBE_TEMPLATE_FILENAME.to_owned(),
    };
    let index_markdown = render_index_markdown(&manifest, &briefs);

    Ok(CliBriefBundle {
        manifest,
        briefs,
        index_markdown,
        probe_plan_template: combined_template,
    })
}

fn sort_unique(items: &[String]) -> Vec<String> {
    items
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn display_command_path(path: &[String]) -> String {
    if path.is_empty() {
        "<root>".to_owned()
    } else {
        path.join(" ")
    }
}

fn select_commands<'a>(
    commands: &[&'a CliCommandDoc],
    selectors: &[String],
) -> Result<Vec<&'a CliCommandDoc>, CliBriefError> {
    if selectors.is_empty() {
        return Ok(commands.to_vec());
    }
    let available: Vec<String> = commands
        .iter()
        .map(|cmd| display_command_path(&cmd.path))
        .collect();
    let mut selected_indices = BTreeSet::new();
    for raw in selectors {
        for part in raw.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let target_path = parse_selector_path(trimmed);
            let idx = commands
                .iter()
                .position(|cmd| cmd.path == target_path || cmd.aliases.iter().any(|a| a == trimmed))
                .ok_or_else(|| CliBriefError::UnknownSelector {
                    selector: trimmed.to_owned(),
                    available: available.clone(),
                })?;
            selected_indices.insert(idx);
        }
    }
    Ok(selected_indices
        .into_iter()
        .map(|idx| commands[idx])
        .collect())
}

fn parse_selector_path(selector: &str) -> Vec<String> {
    if selector == "root" || selector == "<root>" {
        return Vec::new();
    }
    if selector.contains('.') && !selector.contains(' ') {
        selector
            .split('.')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        selector.split_whitespace().map(str::to_owned).collect()
    }
}

fn assign_unique_slugs(commands: &[&CliCommandDoc]) -> Vec<String> {
    let mut used = BTreeSet::new();
    let mut out = Vec::with_capacity(commands.len());
    for cmd in commands {
        let base = command_slug(&cmd.path);
        if used.insert(base.clone()) {
            out.push(base);
            continue;
        }
        let mut suffix = 2usize;
        loop {
            let candidate = format!("{base}-{suffix}");
            if used.insert(candidate.clone()) {
                out.push(candidate);
                break;
            }
            suffix += 1;
        }
    }
    out
}

fn build_env_bindings(flags: &[CliFlagDoc]) -> Vec<CliEnvBinding> {
    let precedence: Vec<String> = CLI_ENV_PRECEDENCE.iter().map(|s| (*s).to_owned()).collect();
    let mut bindings: Vec<CliEnvBinding> = flags
        .iter()
        .filter_map(|flag| {
            let env_var = flag.env_var.as_ref()?;
            Some(CliEnvBinding {
                env_var: env_var.clone(),
                flag_id: flag.canonical_id(),
                config_key: flag.config_key.clone(),
                has_default: flag.default.is_some(),
                value_type: flag.value_type.clone(),
                precedence: precedence.clone(),
            })
        })
        .collect();
    bindings.sort_by(|a, b| (&a.env_var, &a.flag_id).cmp(&(&b.env_var, &b.flag_id)));
    bindings
}

fn slice_config_keys(
    flags: &[CliFlagDoc],
    global_keys: &[CliConfigKeyDoc],
) -> Vec<CliConfigKeyDoc> {
    let referenced: BTreeSet<&Vec<String>> = flags
        .iter()
        .filter_map(|flag| flag.config_key.as_ref())
        .collect();
    if referenced.is_empty() {
        return global_keys.to_vec();
    }
    global_keys
        .iter()
        .filter(|key| referenced.contains(&key.key_path))
        .cloned()
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn collect_source_excerpts(
    cmd: &CliCommandDoc,
    flags: &[CliFlagDoc],
    positionals: &[CliPositionalDoc],
    exit_codes: &[CliExitCodeDoc],
    outputs: &[CliOutputDoc],
    config_keys: &[CliConfigKeyDoc],
    canonical_source: Option<&Path>,
    source_err_reason: Option<&str>,
) -> Vec<CliSourceExcerpt> {
    let mut excerpts = Vec::new();
    let mut push = |element: String, citation: Option<&Citation>| {
        if let Some(citation) = citation {
            excerpts.push(read_source_excerpt(
                element,
                citation,
                canonical_source,
                source_err_reason,
            ));
        }
    };
    push("command".to_owned(), cmd.citation.as_ref());
    for flag in flags {
        push(
            format!("flag:{}", flag.canonical_id()),
            flag.citation.as_ref(),
        );
    }
    for pos in positionals {
        push(
            format!("positional:{}:{}", pos.index, pos.name),
            pos.citation.as_ref(),
        );
    }
    for ec in exit_codes {
        push(format!("exit_code:{}", ec.code), ec.citation.as_ref());
    }
    for out in outputs {
        push(
            format!("output:{}", output_channel_label(out.channel)),
            out.citation.as_ref(),
        );
    }
    for key in config_keys {
        push(
            format!("config:{}", key.key_path.join(".")),
            key.citation.as_ref(),
        );
    }
    excerpts
}

const fn output_channel_label(channel: CliOutputChannel) -> &'static str {
    match channel {
        CliOutputChannel::Stdout => "stdout",
        CliOutputChannel::Stderr => "stderr",
        CliOutputChannel::JsonStdout => "json_stdout",
    }
}

fn read_source_excerpt(
    element: String,
    citation: &Citation,
    canonical_source: Option<&Path>,
    source_err_reason: Option<&str>,
) -> CliSourceExcerpt {
    let unavailable = |reason: String| CliSourceExcerpt {
        element: element.clone(),
        file: citation.file.clone(),
        start_line: citation.start_line,
        end_line: citation.end_line,
        status: CliExcerptStatus::Unavailable,
        lines: None,
        reason: Some(reason),
    };

    let Some(root) = canonical_source else {
        return unavailable(
            source_err_reason
                .unwrap_or("source repository unavailable")
                .to_owned(),
        );
    };

    if let Err(reason) = validate_repo_relative_path(&citation.file) {
        return unavailable(reason);
    }
    if citation.start_line == 0 || citation.end_line < citation.start_line {
        return unavailable(format!(
            "invalid line range {}-{}",
            citation.start_line, citation.end_line
        ));
    }
    if citation.end_line - citation.start_line > MAX_SPAN_LINE_DIFF {
        return unavailable(format!(
            "line span {} exceeds max span {}",
            citation.end_line - citation.start_line + 1,
            MAX_SPAN_LINE_DIFF + 1
        ));
    }

    let candidate = root.join(&citation.file);
    let resolved = match fs::canonicalize(&candidate) {
        Ok(path) => path,
        Err(err) => return unavailable(format!("cannot resolve cited file: {err}")),
    };
    if !resolved.starts_with(root) {
        return unavailable("cited file escapes source repository root".to_owned());
    }
    if !resolved.is_file() {
        return unavailable("cited path is not a regular file".to_owned());
    }

    let content = match fs::read_to_string(&resolved) {
        Ok(text) => text,
        Err(err) => return unavailable(format!("cannot read cited file: {err}")),
    };
    let all_lines = normalized_content_lines(content.as_bytes());
    let start = citation.start_line as usize;
    let end = citation.end_line as usize;
    if end > all_lines.len() {
        return unavailable(format!(
            "line range {start}-{end} exceeds file length {}",
            all_lines.len()
        ));
    }

    CliSourceExcerpt {
        element,
        file: citation.file.clone(),
        start_line: citation.start_line,
        end_line: citation.end_line,
        status: CliExcerptStatus::Loaded,
        lines: Some(
            all_lines[(start - 1)..end]
                .iter()
                .map(|line| String::from_utf8_lossy(line).into_owned())
                .collect(),
        ),
        reason: None,
    }
}

fn validate_repo_relative_path(raw: &str) -> Result<(), String> {
    if raw.is_empty() {
        return Err("cited path is empty".to_owned());
    }
    if raw.contains('\\') {
        return Err("cited path contains backslash".to_owned());
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err("cited path is absolute".to_owned());
    }
    for comp in path.components() {
        match comp {
            Component::Normal(_) => {}
            Component::ParentDir => return Err("cited path escapes repo root via '..'".to_owned()),
            _ => return Err("cited path must be clean repo-relative".to_owned()),
        }
    }
    Ok(())
}

fn render_probe_step_template(
    slug: &str,
    command_path: &[String],
    flags: &[CliFlagDoc],
    positionals: &[CliPositionalDoc],
    env_bindings: &[CliEnvBinding],
    exit_codes: &[CliExitCodeDoc],
    outputs: &[CliOutputDoc],
) -> String {
    let mut args = Vec::with_capacity(command_path.len() + flags.len() + positionals.len());
    for segment in command_path {
        args.push(toml_quote(segment));
    }
    for flag in flags.iter().filter(|f| f.required) {
        let id = flag.canonical_id();
        if !id.is_empty() {
            args.push(toml_quote(&id));
            if flag.value_type != CliValueType::Bool {
                args.push(toml_quote(&placeholder_for_type(&flag.value_type, &id)));
            }
        }
    }
    for pos in positionals.iter().filter(|p| p.required) {
        args.push(toml_quote(&placeholder_for_type(
            &pos.value_type,
            &pos.name,
        )));
    }

    let expect_exit = exit_codes
        .iter()
        .find(|ec| ec.code == 0)
        .or_else(|| exit_codes.first())
        .map_or(0, |ec| ec.code);

    let mut out = String::new();
    out.push_str("[[step]]\n");
    out.push_str(&format!("id = {}\n", toml_quote(slug)));
    out.push_str(&format!(
        "command_path = [{}]\n",
        command_path
            .iter()
            .map(|s| toml_quote(s))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    out.push_str(&format!("args = [{}]\n", args.join(", ")));
    out.push_str(&format!("expect_exit = {expect_exit}\n"));

    if outputs
        .iter()
        .any(|o| o.channel == CliOutputChannel::JsonStdout)
    {
        out.push_str("stdout_mode = \"canonical_json\"\n");
    } else {
        out.push_str("stdout_mode = \"exact\"\n");
    }
    out.push_str("stderr_mode = \"exact\"\n");
    out.push_str("# fixture_dir = \"fixtures\"\n");
    out.push_str("# compare_files = false\n");
    out.push_str("# output_files = []\n");

    if !env_bindings.is_empty() {
        out.push_str("\n[step.env]\n");
        for binding in env_bindings {
            out.push_str(&format!(
                "# {} = {}\n",
                toml_key(&binding.env_var),
                toml_quote(&placeholder_for_type(&binding.value_type, &binding.env_var))
            ));
        }
    }
    out
}

fn placeholder_for_type(value_type: &CliValueType, name: &str) -> String {
    match value_type {
        CliValueType::Bool => "true".to_owned(),
        CliValueType::Int => "0".to_owned(),
        CliValueType::Float => "0.0".to_owned(),
        CliValueType::Path => format!("<{name}-path>"),
        CliValueType::String => format!("<{name}>"),
        CliValueType::Enum(values) => values
            .first()
            .cloned()
            .unwrap_or_else(|| format!("<{name}>")),
    }
}

fn toml_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        key.to_owned()
    } else {
        toml_quote(key)
    }
}
