//! Pure rule-5 anchor matching for CLI contract elements (issue #218).
//!
//! Covers commands/subcommands, flags, positional arguments, environment
//! variable bindings, configuration keys, exit codes, and output schemas.
//!
//! # Anti-spoofing contract
//!
//! - Comments (`//`, `///`, `//!`, `/* */`, `#`, Python docstrings, and
//!   family-specific comment syntax via [`crate::core::lexical`]) are stripped
//!   before matching and can never satisfy any anchor.
//! - Prose string literals (e.g. `"pass --verbose to enable"`,
//!   `"exit(42) is bad"`, `"set MY_VAR"`) never satisfy `Flag`, `ExitCode`,
//!   `Command`, `Positional`, `EnvBinding`, or `ConfigKey` anchors: string
//!   literals are only accepted in explicit structural call, attribute, or
//!   comparison positions.
//! - For Rust CLI code, balanced CLI attributes (`#[command(...)]`,
//!   `#[arg(...)]`, `#[clap(...)]`, `#[structopt(...)]`, `#[value(...)]`,
//!   `#[serde(...)]`, `#[config(...)]`) are preserved while doc comments and
//!   non-CLI attributes (`#[doc = ...]`, `#[allow(...)]`, etc.) are blanked.
//!
//! Core-purity note: this module performs zero filesystem, network, or process
//! I/O. It imports only the pure, copy enum
//! [`crate::io::citation_reader::AnchorLanguage`].

mod helpers;
mod lex;
mod matchers;

use std::collections::BTreeMap;

use crate::core::cli_contract::OutputChannel;
use crate::io::citation_reader::AnchorLanguage;

use self::helpers::normalize_long_flag;
pub use self::lex::{
    extract_code_and_literals, extract_int_bindings, extract_string_bindings, strip_cli_comments,
};
use self::lex::{extract_int_bindings_from_view, extract_string_bindings_from_view};
use self::matchers::{
    match_command, match_config_key, match_env_binding, match_exit_code, match_flag,
    match_output_schema, match_positional,
};

/// Target element to anchor inside a cited source span for a CLI contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAnchorTarget {
    /// Command or subcommand path (e.g. `["repo", "sync"]` or `["build"]`).
    Command { path: Vec<String> },
    /// CLI flag/option with optional long name (without leading `--`) and/or
    /// short single-character name (without leading `-`).
    Flag {
        long: Option<String>,
        short: Option<char>,
    },
    /// Positional argument name.
    Positional { name: String },
    /// Environment variable read or binding.
    EnvBinding { env_var: String },
    /// Configuration key path (e.g. `["server", "port"]`).
    ConfigKey { key_path: Vec<String> },
    /// Process exit code literal or bound constant.
    ExitCode { code: i32 },
    /// Structured output channel paired with its schema/type identifier.
    OutputSchema {
        channel: OutputChannel,
        schema_id: String,
    },
}

impl CliAnchorTarget {
    /// Construct a [`CliAnchorTarget::Command`].
    #[must_use]
    pub fn command(path: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::Command {
            path: path.into_iter().map(Into::into).collect(),
        }
    }

    /// Construct a [`CliAnchorTarget::Flag`].
    #[must_use]
    pub fn flag(long: Option<impl Into<String>>, short: Option<char>) -> Self {
        Self::Flag {
            long: long.map(Into::into),
            short,
        }
    }

    /// Construct a [`CliAnchorTarget::Positional`].
    #[must_use]
    pub fn positional(name: impl Into<String>) -> Self {
        Self::Positional { name: name.into() }
    }

    /// Construct a [`CliAnchorTarget::EnvBinding`].
    #[must_use]
    pub fn env_binding(env_var: impl Into<String>) -> Self {
        Self::EnvBinding {
            env_var: env_var.into(),
        }
    }

    /// Construct a [`CliAnchorTarget::ConfigKey`].
    #[must_use]
    pub fn config_key(key_path: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::ConfigKey {
            key_path: key_path.into_iter().map(Into::into).collect(),
        }
    }

    /// Construct a [`CliAnchorTarget::ExitCode`].
    #[must_use]
    pub const fn exit_code(code: i32) -> Self {
        Self::ExitCode { code }
    }

    /// Construct a [`CliAnchorTarget::OutputSchema`].
    #[must_use]
    pub fn output_schema(channel: OutputChannel, schema_id: impl Into<String>) -> Self {
        Self::OutputSchema {
            channel,
            schema_id: schema_id.into(),
        }
    }

    /// Validate that the target is well-formed and non-empty.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Command { path } => {
                if path.is_empty() || path.iter().any(|seg| seg.trim().is_empty()) {
                    return Err("command path must be non-empty with non-empty segments");
                }
                Ok(())
            }
            Self::Flag { long, short } => {
                if long.is_none() && short.is_none() {
                    return Err("flag target must specify at least long or short name");
                }
                if let Some(long_name) = long {
                    let norm = normalize_long_flag(long_name);
                    if norm.is_empty() || norm.chars().any(char::is_whitespace) {
                        return Err("flag long name must be non-empty without whitespace");
                    }
                }
                if let Some(ch) = short
                    && (ch.is_whitespace() || *ch == '-')
                {
                    return Err("flag short name must be a non-dash non-whitespace character");
                }
                Ok(())
            }
            Self::Positional { name } => {
                if name.trim().is_empty() {
                    return Err("positional name must not be empty");
                }
                Ok(())
            }
            Self::EnvBinding { env_var } => {
                if env_var.trim().is_empty() || env_var.chars().any(char::is_whitespace) {
                    return Err("env_var must be non-empty without whitespace");
                }
                Ok(())
            }
            Self::ConfigKey { key_path } => {
                if key_path.is_empty() || key_path.iter().any(|seg| seg.trim().is_empty()) {
                    return Err("config key_path must be non-empty with non-empty segments");
                }
                Ok(())
            }
            Self::ExitCode { .. } => Ok(()),
            Self::OutputSchema { schema_id, .. } => {
                if schema_id.trim().is_empty() {
                    return Err("output schema_id must not be empty");
                }
                Ok(())
            }
        }
    }
}

/// One string literal extracted from comment-stripped source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeLiteral {
    /// Byte offset of the opening quote (or raw prefix `r`/`r#`/`b`) in the
    /// masked text.
    pub start: usize,
    /// Byte offset immediately after the closing quote (or raw suffix).
    pub end: usize,
    /// Unquoted literal content with basic escapes decoded.
    pub value: String,
    /// Opening quote byte (`"`, `'`, or `` ` ``).
    pub quote: u8,
}

/// Dual view of comment-stripped source text: code with string interiors
/// blanked alongside the extracted literals and their byte positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeView {
    /// Same length as the masked input with comments and string literal
    /// interiors replaced by ASCII spaces (preserving `\n`).
    pub code_only: String,
    /// Extracted string literals in source order.
    pub literals: Vec<CodeLiteral>,
}

/// Rust attributes preserved during CLI comment stripping.
const RUST_CLI_ATTRIBUTES: &[&str] = &[
    "command",
    "arg",
    "clap",
    "structopt",
    "value",
    "group",
    "serde",
    "config",
    "derive",
];

/// Match a [`CliAnchorTarget`] against comment-stripped (or raw) span text
/// under `language` lexical rules.
///
/// Same-file string and integer constant bindings inside `masked_text` are
/// resolved automatically. For cross-span same-file bindings, use
/// [`cli_anchor_matches_with_bindings`].
#[must_use]
pub fn cli_anchor_matches(
    masked_text: &str,
    target: &CliAnchorTarget,
    language: AnchorLanguage,
) -> bool {
    let view = extract_code_and_literals(masked_text, language);
    let str_bindings = extract_string_bindings_from_view(&view);
    let int_bindings = extract_int_bindings_from_view(&view);
    matches_in_view(&view, target, language, &str_bindings, &int_bindings, false)
}

/// Match a [`CliAnchorTarget`] against `masked_text` using pre-extracted
/// same-file constant bindings.
#[must_use]
pub fn cli_anchor_matches_with_bindings(
    masked_text: &str,
    target: &CliAnchorTarget,
    language: AnchorLanguage,
    str_bindings: &BTreeMap<String, String>,
    int_bindings: &BTreeMap<String, i64>,
) -> bool {
    cli_anchor_matches_with_context(
        masked_text,
        target,
        language,
        str_bindings,
        int_bindings,
        false,
    )
}

/// Match a [`CliAnchorTarget`] with pre-extracted same-file bindings and
/// enclosing-file Rust `Subcommand` enum context.
#[must_use]
pub fn cli_anchor_matches_with_context(
    masked_text: &str,
    target: &CliAnchorTarget,
    language: AnchorLanguage,
    str_bindings: &BTreeMap<String, String>,
    int_bindings: &BTreeMap<String, i64>,
    in_rust_subcommand_enum: bool,
) -> bool {
    let view = extract_code_and_literals(masked_text, language);
    matches_in_view(
        &view,
        target,
        language,
        str_bindings,
        int_bindings,
        in_rust_subcommand_enum,
    )
}

pub use self::helpers::is_in_rust_subcommand_enum;

fn matches_in_view(
    view: &CodeView,
    target: &CliAnchorTarget,
    language: AnchorLanguage,
    str_bindings: &BTreeMap<String, String>,
    int_bindings: &BTreeMap<String, i64>,
    in_rust_subcommand_enum: bool,
) -> bool {
    if target.validate().is_err() {
        return false;
    }
    match target {
        CliAnchorTarget::Command { path } => {
            match_command(view, path, language, str_bindings, in_rust_subcommand_enum)
        }
        CliAnchorTarget::Flag { long, short } => {
            match_flag(view, long.as_deref(), *short, language, str_bindings)
        }
        CliAnchorTarget::Positional { name } => {
            match_positional(view, name, language, str_bindings)
        }
        CliAnchorTarget::EnvBinding { env_var } => {
            match_env_binding(view, env_var, language, str_bindings)
        }
        CliAnchorTarget::ConfigKey { key_path } => {
            match_config_key(view, key_path, language, str_bindings)
        }
        CliAnchorTarget::ExitCode { code } => match_exit_code(view, *code, language, int_bindings),
        CliAnchorTarget::OutputSchema { channel, schema_id } => {
            match_output_schema(view, *channel, schema_id, language)
        }
    }
}
