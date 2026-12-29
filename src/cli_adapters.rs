//! Deterministic CLI discovery adapters (`rust-clap` and `go-cli`).
//!
//! # Layer boundary
//!
//! This module discovers CLI contracts (`crate::core::cli_contract::schema`)
//! statically from source trees without modifying the HTTP adapter registry
//! in [`crate::adapters`]. Every discovered command, flag, positional,
//! environment variable, and exit code carries a repo-relative `file:line`
//! [`Citation`] clamped to [`MAX_SPAN_LINE_DIFF`] (at most 16 consecutive
//! lines) with a non-empty snippet.
//!
//! Test files (`tests/`, `testdata/`, `*_test.rs`, `*_test.go`) are excluded
//! by default and reported in [`CliDiscoveryResult::exclusions`] with reason
//! [`REASON_TEST_CODE`]. Pass [`CliDiscoverOptions::with_include_tests`] to
//! include them.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::cli_contract::{CliCommandDoc, CliContractDoc, CliFlagDoc};
use crate::core::fragment::Citation;
use crate::io::citation_reader::MAX_SPAN_LINE_DIFF;
use serde::{Deserialize, Serialize};

pub mod go_cli;
pub mod rust_clap;

pub use self::go_cli::GoCliAdapter;
pub use self::rust_clap::RustClapAdapter;

/// Stable exclusion reason for test sources skipped by default.
pub const REASON_TEST_CODE: &str = "test_code";

/// Directory names skipped during both detection and discovery.
pub(crate) const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "vendor",
    "scratch",
    "__pycache__",
    ".venv",
    "dist",
    "build",
];

/// Bounds for cheap repository detection.
pub(crate) const MAX_DETECT_FILES: usize = 256;
pub(crate) const MAX_DETECT_DEPTH: usize = 8;
pub(crate) const MAX_DETECT_FILE_BYTES: u64 = 1_000_000;

/// Error returned by a CLI discovery adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliAdapterError(pub String);

impl CliAdapterError {
    /// Construct an adapter error from any string-like message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The error message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CliAdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CliAdapterError {}

/// Options shared by [`CliDiscoveryAdapter::discover`] and [`discover_cli`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CliDiscoverOptions {
    /// Include test files (`tests/`, `testdata/`, `*_test.rs`, `*_test.go`)
    /// and Rust `#[cfg(test)]` items instead of excluding them.
    pub include_tests: bool,
}

impl CliDiscoverOptions {
    /// Default discovery: production code only.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            include_tests: false,
        }
    }

    /// Toggle inclusion of test files and `#[cfg(test)]` blocks.
    #[must_use]
    pub const fn with_include_tests(mut self, include_tests: bool) -> Self {
        self.include_tests = include_tests;
        self
    }
}

/// Source path or construct deliberately excluded during CLI discovery.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CliDiscoveryExclusion {
    /// Repo-relative forward-slash path of the excluded file or construct.
    pub path: String,
    /// Stable machine-readable exclusion reason (e.g. `"test_code"`).
    pub reason: String,
}

impl CliDiscoveryExclusion {
    /// Construct a generic exclusion entry.
    #[must_use]
    pub fn new(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            reason: reason.into(),
        }
    }

    /// Construct a default test-code exclusion entry.
    #[must_use]
    pub fn test_code(path: impl Into<String>) -> Self {
        Self::new(path, REASON_TEST_CODE)
    }
}

/// Category of a provenance entry emitted by CLI discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliEvidenceKind {
    Command,
    Flag,
    Positional,
    EnvVar,
    ExitCode,
}

/// Evidence record linking one discovered CLI element to a source [`Citation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliEvidenceRecord {
    /// Element category.
    pub kind: CliEvidenceKind,
    /// Command path owning the element (empty for the root command).
    pub command_path: Vec<String>,
    /// Canonical identifier (`--repo`, `REPO`, `NASCA_TOKEN`, `1`, or command path).
    pub subject: String,
    /// Repo-relative `file:line` citation within [`MAX_SPAN_LINE_DIFF`].
    pub citation: Citation,
}

/// Output produced by one CLI discovery adapter or a merged registry run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliDiscoveryResult {
    /// Adapter IDs that detected the repository and ran, in registration order.
    pub adapters_used: Vec<&'static str>,
    /// Discovered concrete CLI contract document (`"1.0"`).
    pub contract: CliContractDoc,
    /// Files or constructs excluded during discovery.
    pub exclusions: Vec<CliDiscoveryExclusion>,
    /// Per-element source provenance records.
    pub evidence: Vec<CliEvidenceRecord>,
}

/// Deterministic CLI discovery adapter interface.
///
/// Object-safe: [`CliAdapterRegistry`] stores `Box<dyn CliDiscoveryAdapter>`.
pub trait CliDiscoveryAdapter: Send + Sync {
    /// Stable adapter identifier (e.g. `"rust-clap"`, `"go-cli"`).
    fn id(&self) -> &'static str;

    /// Cheap, bounded detection check on `repo_root`.
    fn detect(&self, repo_root: &Path) -> bool;

    /// Deterministically discover a CLI contract from `repo_root`.
    fn discover(
        &self,
        repo_root: &Path,
        opts: &CliDiscoverOptions,
    ) -> Result<CliDiscoveryResult, CliAdapterError>;
}

/// Registry of CLI discovery adapters in deterministic registration order.
#[derive(Default)]
pub struct CliAdapterRegistry {
    adapters: Vec<Box<dyn CliDiscoveryAdapter>>,
}

impl fmt::Debug for CliAdapterRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CliAdapterRegistry")
            .field("adapter_ids", &self.adapter_ids())
            .finish()
    }
}

impl CliAdapterRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registry containing the built-in CLI adapters (`rust-clap`, `go-cli`).
    #[must_use]
    pub fn with_builtin_adapters() -> Self {
        let mut registry = Self::new();
        registry
            .register(Box::new(RustClapAdapter))
            .expect("rust-clap is not yet registered");
        registry
            .register(Box::new(GoCliAdapter))
            .expect("go-cli is not yet registered");
        registry
    }

    /// Register an adapter, rejecting duplicate IDs.
    pub fn register(
        &mut self,
        adapter: Box<dyn CliDiscoveryAdapter>,
    ) -> Result<(), CliAdapterError> {
        let id = adapter.id();
        if self.adapters.iter().any(|existing| existing.id() == id) {
            return Err(CliAdapterError::new(format!(
                "CLI adapter id {id:?} is already registered"
            )));
        }
        self.adapters.push(adapter);
        Ok(())
    }

    /// Registered adapter IDs in registration order.
    #[must_use]
    pub fn adapter_ids(&self) -> Vec<&'static str> {
        self.adapters.iter().map(|adapter| adapter.id()).collect()
    }

    /// Iterate registered adapters in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &dyn CliDiscoveryAdapter> {
        self.adapters.iter().map(AsRef::as_ref)
    }

    /// IDs of all adapters that detect `repo_root`, in registration order.
    #[must_use]
    pub fn detect_all(&self, repo_root: &Path) -> Vec<&'static str> {
        self.adapters
            .iter()
            .filter(|adapter| adapter.detect(repo_root))
            .map(|adapter| adapter.id())
            .collect()
    }

    /// Run every detecting adapter and deterministically merge results.
    pub fn discover(
        &self,
        repo_root: &Path,
        opts: &CliDiscoverOptions,
    ) -> Result<CliDiscoveryResult, CliAdapterError> {
        let mut adapters_used = Vec::new();
        let mut contract_name: Option<String> = None;
        let mut contract_about: Option<String> = None;
        let mut commands_by_path: BTreeMap<Vec<String>, CliCommandDoc> = BTreeMap::new();
        let mut exclusions: BTreeSet<CliDiscoveryExclusion> = BTreeSet::new();
        let mut evidence: Vec<CliEvidenceRecord> = Vec::new();

        for adapter in &self.adapters {
            if !adapter.detect(repo_root) {
                continue;
            }
            let id = adapter.id();
            let result = adapter.discover(repo_root, opts).map_err(|err| {
                CliAdapterError::new(format!("CLI adapter {id} discovery failed: {err}"))
            })?;
            adapters_used.push(id);
            if contract_name.is_none() && !result.contract.name.trim().is_empty() {
                contract_name = Some(result.contract.name);
            }
            if contract_about.is_none() {
                contract_about = result.contract.about;
            }
            for cmd in result.contract.commands {
                commands_by_path.entry(cmd.path.clone()).or_insert(cmd);
            }
            for excl in result.exclusions {
                exclusions.insert(excl);
            }
            evidence.extend(result.evidence);
        }

        let mut contract =
            CliContractDoc::new(contract_name.unwrap_or_else(|| repo_dir_name(repo_root)));
        contract.about = contract_about;
        contract.commands = commands_by_path.into_values().collect();
        sort_and_dedup_evidence(&mut evidence);

        Ok(CliDiscoveryResult {
            adapters_used,
            contract,
            exclusions: exclusions.into_iter().collect(),
            evidence,
        })
    }
}

/// Discover CLI contracts using the built-in adapter registry (`rust-clap`, `go-cli`).
pub fn discover_cli(
    repo_root: &Path,
    opts: &CliDiscoverOptions,
) -> Result<CliDiscoveryResult, CliAdapterError> {
    CliAdapterRegistry::with_builtin_adapters().discover(repo_root, opts)
}

// ---------------------------------------------------------------------------
// Shared internal helpers
// ---------------------------------------------------------------------------

/// Precomputed line start offsets and CRLF-trimmed lines for citation creation.
pub(crate) struct LineMap {
    line_starts: Vec<usize>,
    pub(crate) lines: Vec<String>,
}

impl LineMap {
    pub(crate) fn new(source: &str) -> Self {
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

    pub(crate) fn line_index(&self, offset: usize) -> usize {
        if self.line_starts.is_empty() {
            return 0;
        }
        let index = self.line_starts.partition_point(|start| *start <= offset);
        index
            .saturating_sub(1)
            .min(self.lines.len().saturating_sub(1))
    }

    /// Build a 1-based [`Citation`] clamped to [`MAX_SPAN_LINE_DIFF`].
    pub(crate) fn citation(&self, file: &str, start_line: usize, end_line: usize) -> Citation {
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
        let mut snippet = self.lines[start..=end].join("\n");
        if snippet.is_empty() {
            snippet = " ".to_owned();
        }
        Citation {
            file: file.to_owned(),
            start_line: (start + 1) as u32,
            end_line: (end + 1) as u32,
            snippet,
        }
    }
}

pub(crate) fn repo_dir_name(repo_root: &Path) -> String {
    repo_root
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("cli")
        .to_owned()
}

pub(crate) fn should_skip_dir(name: &str) -> bool {
    name.starts_with('.') || SKIP_DIRS.contains(&name)
}

pub(crate) fn is_test_path(rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    let Some((file_name, dirs)) = segments.split_last() else {
        return false;
    };
    dirs.iter().any(|dir| *dir == "tests" || *dir == "testdata")
        || file_name.ends_with("_test.rs")
        || file_name.ends_with("_test.go")
}

pub(crate) struct DetectBudget {
    remaining: usize,
}

impl DetectBudget {
    pub(crate) fn new() -> Self {
        Self {
            remaining: MAX_DETECT_FILES,
        }
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.remaining == 0
    }

    pub(crate) fn take(&mut self) -> bool {
        if self.remaining == 0 {
            return false;
        }
        self.remaining -= 1;
        true
    }
}

pub(crate) type CollectedSourceFiles = (Vec<(String, PathBuf)>, Vec<CliDiscoveryExclusion>);

pub(crate) fn collect_source_files(
    repo_root: &Path,
    adapter_id: &str,
    extension: &str,
    include_tests: bool,
) -> Result<CollectedSourceFiles, CliAdapterError> {
    let mut files = Vec::new();
    let mut exclusions = Vec::new();
    walk_source_dir(
        repo_root,
        repo_root,
        adapter_id,
        extension,
        include_tests,
        &mut files,
        &mut exclusions,
    )?;
    files.sort_by(|left, right| left.0.cmp(&right.0));
    exclusions.sort();
    exclusions.dedup();
    Ok((files, exclusions))
}

fn walk_source_dir(
    repo_root: &Path,
    dir: &Path,
    adapter_id: &str,
    extension: &str,
    include_tests: bool,
    files: &mut Vec<(String, PathBuf)>,
    exclusions: &mut Vec<CliDiscoveryExclusion>,
) -> Result<(), CliAdapterError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        CliAdapterError::new(format!(
            "{adapter_id}: failed to read directory {}: {err}",
            dir.display()
        ))
    })?;
    let mut children: Vec<_> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| {
            CliAdapterError::new(format!(
                "{adapter_id}: failed to read directory entry in {}: {err}",
                dir.display()
            ))
        })?;
        children.push(entry);
    }
    children.sort_by_key(|entry| entry.file_name());
    for entry in children {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if should_skip_dir(&name) {
            continue;
        }
        let file_type = entry.file_type().map_err(|err| {
            CliAdapterError::new(format!(
                "{adapter_id}: failed to inspect {}: {err}",
                entry.path().display()
            ))
        })?;
        let path = entry.path();
        if file_type.is_dir() {
            walk_source_dir(
                repo_root,
                &path,
                adapter_id,
                extension,
                include_tests,
                files,
                exclusions,
            )?;
        } else if file_type.is_file() && name.ends_with(extension) {
            let rel = path
                .strip_prefix(repo_root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if !include_tests && is_test_path(&rel) {
                exclusions.push(CliDiscoveryExclusion::test_code(rel));
            } else {
                files.push((rel, path));
            }
        }
    }
    Ok(())
}

/// Convert a Rust identifier (`VerifyCitations`, `lease_secs`, `URLPath`) to
/// clap-style kebab-case (`verify-citations`, `lease-secs`, `url-path`).
pub(crate) fn to_kebab_case(ident: &str) -> String {
    let raw = ident.strip_prefix("r#").unwrap_or(ident);
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len() + 4);
    for (i, &ch) in chars.iter().enumerate() {
        if ch == '_' || ch == '-' {
            if !out.is_empty() && !out.ends_with('-') {
                out.push('-');
            }
            continue;
        }
        if ch.is_ascii_uppercase() {
            let prev_is_lower_or_digit =
                i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
            let next_is_lower = chars
                .get(i + 1)
                .is_some_and(|next| next.is_ascii_lowercase());
            let prev_is_upper = i > 0 && chars[i - 1].is_ascii_uppercase();
            if !out.is_empty()
                && !out.ends_with('-')
                && (prev_is_lower_or_digit || (prev_is_upper && next_is_lower))
            {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) fn sort_command_doc(cmd: &mut CliCommandDoc) {
    cmd.aliases.sort();
    cmd.aliases.dedup();
    for flag in &mut cmd.flags {
        flag.aliases.sort();
        flag.aliases.dedup();
        flag.conflicts.sort();
        flag.conflicts.dedup();
    }
    cmd.flags.sort_by(|left, right| {
        left.canonical_id()
            .cmp(&right.canonical_id())
            .then_with(|| left.short.cmp(&right.short))
    });
    cmd.positionals.sort_by(|left, right| {
        left.index
            .cmp(&right.index)
            .then_with(|| left.name.cmp(&right.name))
    });
    cmd.exit_codes.sort_by_key(|ec| ec.code);
    cmd.exit_codes.dedup_by_key(|ec| ec.code);
}

pub(crate) fn sort_and_dedup_evidence(evidence: &mut Vec<CliEvidenceRecord>) {
    evidence.sort_by(|left, right| {
        left.command_path
            .cmp(&right.command_path)
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.subject.cmp(&right.subject))
            .then_with(|| left.citation.file.cmp(&right.citation.file))
            .then_with(|| left.citation.start_line.cmp(&right.citation.start_line))
            .then_with(|| left.citation.end_line.cmp(&right.citation.end_line))
    });
    evidence.dedup();
}

pub(crate) fn push_evidence(
    evidence: &mut Vec<CliEvidenceRecord>,
    kind: CliEvidenceKind,
    command_path: &[String],
    subject: impl Into<String>,
    citation: &Citation,
) {
    if citation.snippet.is_empty()
        || citation.start_line == 0
        || citation.end_line < citation.start_line
        || citation.end_line - citation.start_line > MAX_SPAN_LINE_DIFF
    {
        return;
    }
    evidence.push(CliEvidenceRecord {
        kind,
        command_path: command_path.to_vec(),
        subject: subject.into(),
        citation: citation.clone(),
    });
}

pub(crate) fn format_command_subject(path: &[String]) -> String {
    if path.is_empty() {
        "<root>".to_owned()
    } else {
        path.join(" ")
    }
}

pub(crate) fn parse_json_default(
    raw: &str,
    value_type: &crate::core::cli_contract::CliValueType,
) -> serde_json::Value {
    use crate::core::cli_contract::CliValueType;
    let trimmed = raw.trim();
    match value_type {
        CliValueType::Bool => match trimmed {
            "true" => serde_json::Value::Bool(true),
            "false" => serde_json::Value::Bool(false),
            _ => serde_json::Value::String(trimmed.to_owned()),
        },
        CliValueType::Int => trimmed
            .replace('_', "")
            .parse::<i64>()
            .map(serde_json::Value::from)
            .unwrap_or_else(|_| serde_json::Value::String(trimmed.to_owned())),
        CliValueType::Float => trimmed
            .replace('_', "")
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(trimmed.to_owned())),
        _ => serde_json::Value::String(trimmed.to_owned()),
    }
}

pub(crate) fn normalize_flag_conflict_refs(flags: &mut [CliFlagDoc]) {
    let mut name_to_id: BTreeMap<String, String> = BTreeMap::new();
    for flag in flags.iter() {
        let cid = flag.canonical_id();
        if let Some(long) = &flag.long {
            name_to_id.insert(long.clone(), cid.clone());
            name_to_id.insert(long.replace('-', "_"), cid.clone());
        }
        if let Some(short) = &flag.short {
            name_to_id.insert(short.clone(), cid.clone());
        }
    }
    for flag in flags.iter_mut() {
        let resolved: Vec<String> = flag
            .conflicts
            .iter()
            .map(|c| {
                let key = c.trim_start_matches('-');
                name_to_id.get(key).cloned().unwrap_or_else(|| c.clone())
            })
            .collect();
        flag.conflicts = resolved;
        flag.conflicts.sort();
        flag.conflicts.dedup();
    }
}

#[cfg(test)]
mod tests;
