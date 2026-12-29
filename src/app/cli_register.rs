//! Citation-gated `register-command` fallback (issue #218).
//!
//! Counterpart to HTTP `register-route`: lets an agent register a CLI command
//! missed by deterministic adapters, while enforcing:
//! - refusal to override any command path already discovered deterministically
//!   (`static_command_paths`),
//! - mandatory valid citations on the command itself and on every attached
//!   flag, positional, env binding, config key, exit code, and output schema,
//! - full rule 1–5 verification through [`verify_cli_citation_with_reader`]
//!   (repo confinement, symlink safety, 16-line cap, comment stripping, and
//!   anti-spoofing anchor matching).

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

use crate::core::cli_anchor::CliAnchorTarget;
use crate::core::cli_contract::CliCommandDoc;
use crate::core::discovery::DiscoverySource;
use crate::core::fragment::Citation;
use crate::io::citation_reader::{
    CitationError, CitationFailure, CitationReader, verify_cli_citation_with_reader,
};
use serde::{Deserialize, Serialize};

/// Explicit citation proving one environment variable binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvCitation {
    pub env_var: String,
    pub citation: Citation,
}

/// Explicit citation proving one configuration key path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigCitation {
    pub key_path: Vec<String>,
    pub citation: Citation,
}

/// Input to [`register_command`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterCommandInput {
    /// Concrete command specification to register.
    pub command: CliCommandDoc,
    /// Optional explicit command citation. If `None`, `command.citation` is
    /// used; if both are `None`, registration fails closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_citation: Option<Citation>,
    /// Additional environment-variable citations (used when a flag's `env_var`
    /// is bound in a separate span from the flag declaration, or for standalone
    /// env bindings).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_citations: Vec<EnvCitation>,
    /// Additional config-key citations (used when a flag's `config_key` is
    /// bound in a separate span from the flag declaration, or for standalone
    /// config keys).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_citations: Vec<ConfigCitation>,
}

impl RegisterCommandInput {
    /// Construct a minimal input from a [`CliCommandDoc`] whose citations are
    /// attached directly to the command and its child elements.
    #[must_use]
    pub fn new(command: CliCommandDoc) -> Self {
        let command_citation = command.citation.clone();
        Self {
            command,
            command_citation,
            env_citations: Vec::new(),
            config_citations: Vec::new(),
        }
    }

    /// Override the command citation.
    #[must_use]
    pub fn with_command_citation(mut self, citation: Citation) -> Self {
        self.command_citation = Some(citation);
        self
    }

    /// Attach explicit environment-variable citations.
    #[must_use]
    pub fn with_env_citations(mut self, env_citations: Vec<EnvCitation>) -> Self {
        self.env_citations = env_citations;
        self
    }

    /// Attach explicit config-key citations.
    #[must_use]
    pub fn with_config_citations(mut self, config_citations: Vec<ConfigCitation>) -> Self {
        self.config_citations = config_citations;
        self
    }
}

/// Successfully verified fallback command registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredCommand {
    /// Verified command document with `command.citation` guaranteed `Some`.
    pub command: CliCommandDoc,
    /// Always [`DiscoverySource::AgentRegistered`].
    pub discovery_source: DiscoverySource,
    /// Number of citations verified by the gate.
    pub verified_citations: usize,
}

/// Which element failed during [`register_command`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandElementRef {
    Command { path: Vec<String> },
    Flag { id: String },
    Positional { name: String },
    EnvBinding { env_var: String },
    ConfigKey { key_path: Vec<String> },
    ExitCode { code: i32 },
    OutputSchema { schema_id: String },
}

impl fmt::Display for CommandElementRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command { path } => write!(f, "command '{}'", path.join(" ")),
            Self::Flag { id } => write!(f, "flag '{id}'"),
            Self::Positional { name } => write!(f, "positional '{name}'"),
            Self::EnvBinding { env_var } => write!(f, "env '{env_var}'"),
            Self::ConfigKey { key_path } => write!(f, "config '{}'", key_path.join(".")),
            Self::ExitCode { code } => write!(f, "exit code {code}"),
            Self::OutputSchema { schema_id } => write!(f, "output schema '{schema_id}'"),
        }
    }
}

/// Failure modes for [`register_command`]. All failures are fail-closed.
#[derive(Debug)]
pub enum RegisterCommandError {
    /// Invalid or non-directory repository root.
    InvalidRepoRoot(CitationError),
    /// Empty command path or empty segment.
    InvalidCommandPath { path: Vec<String> },
    /// Refused to override a command already discovered deterministically.
    OverridesDeterministicCommand { path: Vec<String> },
    /// Required citation missing on command or child element.
    MissingCitation { element: CommandElementRef },
    /// Output entry missing `schema_id` required for output schema anchoring.
    MissingOutputSchemaId { index: usize },
    /// Citation was malformed (empty file/snippet or invalid line numbers).
    MalformedCitation {
        element: CommandElementRef,
        reason: String,
    },
    /// Citation failed rules 1–5 (confinement, range, >16 lines, snippet, anchor).
    CitationRejected {
        element: CommandElementRef,
        failure: CitationFailure,
    },
}

impl fmt::Display for RegisterCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRepoRoot(err) => write!(f, "{err}"),
            Self::InvalidCommandPath { path } => {
                write!(f, "invalid command path: {path:?}")
            }
            Self::OverridesDeterministicCommand { path } => write!(
                f,
                "cannot override deterministically discovered command '{}'",
                path.join(" ")
            ),
            Self::MissingCitation { element } => {
                write!(f, "missing required citation for {element}")
            }
            Self::MissingOutputSchemaId { index } => {
                write!(f, "outputs[{index}] is missing required schema_id")
            }
            Self::MalformedCitation { element, reason } => {
                write!(f, "malformed citation for {element}: {reason}")
            }
            Self::CitationRejected { element, failure } => {
                write!(f, "citation rejected for {element}: {failure}")
            }
        }
    }
}

impl std::error::Error for RegisterCommandError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidRepoRoot(err) => Some(err),
            _ => None,
        }
    }
}

/// Register a fallback CLI command after verifying every citation against
/// `repo_root` and confirming it does not override any deterministically
/// discovered command in `static_command_paths`.
///
/// # Errors
///
/// Returns [`RegisterCommandError`] (fail-closed) when:
/// - `repo_root` is invalid,
/// - `input.command.path` is empty or contains empty segments,
/// - `static_command_paths` already contains `input.command.path`,
/// - any required citation is missing or malformed, or
/// - any citation fails confinement, range, 16-line cap, snippet, or rule-5
///   CLI anchor verification.
pub fn register_command(
    repo_root: &Path,
    input: &RegisterCommandInput,
    static_command_paths: &BTreeSet<Vec<String>>,
) -> Result<RegisteredCommand, RegisterCommandError> {
    let reader = CitationReader::new(repo_root).map_err(RegisterCommandError::InvalidRepoRoot)?;
    register_command_with_reader(&reader, input, static_command_paths)
}

/// Same as [`register_command`], reusing an existing [`CitationReader`].
pub fn register_command_with_reader(
    reader: &CitationReader,
    input: &RegisterCommandInput,
    static_command_paths: &BTreeSet<Vec<String>>,
) -> Result<RegisteredCommand, RegisterCommandError> {
    let cmd = &input.command;
    if cmd.path.is_empty() || cmd.path.iter().any(|seg| seg.trim().is_empty()) {
        return Err(RegisterCommandError::InvalidCommandPath {
            path: cmd.path.clone(),
        });
    }
    if static_command_paths.contains(&cmd.path) {
        return Err(RegisterCommandError::OverridesDeterministicCommand {
            path: cmd.path.clone(),
        });
    }

    let mut verified_citations = 0usize;
    let mut verified_env_indices = BTreeSet::new();
    let mut verified_cfg_indices = BTreeSet::new();

    // 1. Command citation.
    let cmd_ref = CommandElementRef::Command {
        path: cmd.path.clone(),
    };
    let cmd_citation = input
        .command_citation
        .as_ref()
        .or(cmd.citation.as_ref())
        .ok_or_else(|| RegisterCommandError::MissingCitation {
            element: cmd_ref.clone(),
        })?;
    let cmd_target = CliAnchorTarget::Command {
        path: cmd.path.clone(),
    };
    verify_one(reader, cmd_citation, &cmd_target, cmd_ref)?;
    verified_citations += 1;

    // 2. Flags (+ any attached env_var or config_key bindings).
    for flag in &cmd.flags {
        let id = flag.canonical_id();
        let flag_ref = CommandElementRef::Flag { id };
        let flag_citation =
            flag.citation
                .as_ref()
                .ok_or_else(|| RegisterCommandError::MissingCitation {
                    element: flag_ref.clone(),
                })?;
        let short_char = match flag.short.as_deref() {
            None => None,
            Some(s) => {
                let norm = s.strip_prefix('-').unwrap_or(s);
                let mut chars = norm.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => Some(c),
                    _ => {
                        return Err(RegisterCommandError::CitationRejected {
                            element: flag_ref,
                            failure: CitationFailure::AnchorMismatch,
                        });
                    }
                }
            }
        };
        let flag_target = CliAnchorTarget::Flag {
            long: flag.long.clone(),
            short: short_char,
        };
        verify_one(reader, flag_citation, &flag_target, flag_ref)?;
        verified_citations += 1;

        if let Some(env_var) = &flag.env_var {
            let env_citation = match input
                .env_citations
                .iter()
                .position(|entry| entry.env_var == *env_var)
            {
                Some(idx) => {
                    verified_env_indices.insert(idx);
                    &input.env_citations[idx].citation
                }
                None => flag_citation,
            };
            let env_target = CliAnchorTarget::EnvBinding {
                env_var: env_var.clone(),
            };
            verify_one(
                reader,
                env_citation,
                &env_target,
                CommandElementRef::EnvBinding {
                    env_var: env_var.clone(),
                },
            )?;
            verified_citations += 1;
        }

        if let Some(key_path) = &flag.config_key {
            let cfg_citation = match input
                .config_citations
                .iter()
                .position(|entry| entry.key_path == *key_path)
            {
                Some(idx) => {
                    verified_cfg_indices.insert(idx);
                    &input.config_citations[idx].citation
                }
                None => flag_citation,
            };
            let cfg_target = CliAnchorTarget::ConfigKey {
                key_path: key_path.clone(),
            };
            verify_one(
                reader,
                cfg_citation,
                &cfg_target,
                CommandElementRef::ConfigKey {
                    key_path: key_path.clone(),
                },
            )?;
            verified_citations += 1;
        }
    }

    // 3. Positional arguments.
    for pos in &cmd.positionals {
        let pos_ref = CommandElementRef::Positional {
            name: pos.name.clone(),
        };
        let pos_citation =
            pos.citation
                .as_ref()
                .ok_or_else(|| RegisterCommandError::MissingCitation {
                    element: pos_ref.clone(),
                })?;
        let pos_target = CliAnchorTarget::Positional {
            name: pos.name.clone(),
        };
        verify_one(reader, pos_citation, &pos_target, pos_ref)?;
        verified_citations += 1;
    }

    // 4. Exit codes.
    for ec in &cmd.exit_codes {
        let ec_ref = CommandElementRef::ExitCode { code: ec.code };
        let ec_citation =
            ec.citation
                .as_ref()
                .ok_or_else(|| RegisterCommandError::MissingCitation {
                    element: ec_ref.clone(),
                })?;
        let ec_target = CliAnchorTarget::ExitCode { code: ec.code };
        verify_one(reader, ec_citation, &ec_target, ec_ref)?;
        verified_citations += 1;
    }

    // 5. Output schemas.
    for (idx, out) in cmd.outputs.iter().enumerate() {
        let schema_id = out
            .schema_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or(RegisterCommandError::MissingOutputSchemaId { index: idx })?;
        let out_ref = CommandElementRef::OutputSchema {
            schema_id: schema_id.to_owned(),
        };
        let out_citation =
            out.citation
                .as_ref()
                .ok_or_else(|| RegisterCommandError::MissingCitation {
                    element: out_ref.clone(),
                })?;
        let out_target = CliAnchorTarget::OutputSchema {
            channel: out.channel.to_model(),
            schema_id: schema_id.to_owned(),
        };
        verify_one(reader, out_citation, &out_target, out_ref)?;
        verified_citations += 1;
    }

    // 6. Any explicit standalone env citations not already checked via flags.
    for (idx, env_entry) in input.env_citations.iter().enumerate() {
        if verified_env_indices.contains(&idx) {
            continue;
        }
        let env_target = CliAnchorTarget::EnvBinding {
            env_var: env_entry.env_var.clone(),
        };
        verify_one(
            reader,
            &env_entry.citation,
            &env_target,
            CommandElementRef::EnvBinding {
                env_var: env_entry.env_var.clone(),
            },
        )?;
        verified_citations += 1;
    }

    // 7. Any explicit standalone config citations not already checked via flags.
    for (idx, cfg_entry) in input.config_citations.iter().enumerate() {
        if verified_cfg_indices.contains(&idx) {
            continue;
        }
        let cfg_target = CliAnchorTarget::ConfigKey {
            key_path: cfg_entry.key_path.clone(),
        };
        verify_one(
            reader,
            &cfg_entry.citation,
            &cfg_target,
            CommandElementRef::ConfigKey {
                key_path: cfg_entry.key_path.clone(),
            },
        )?;
        verified_citations += 1;
    }

    let mut verified_command = cmd.clone();
    verified_command.citation = Some(cmd_citation.clone());

    Ok(RegisteredCommand {
        command: verified_command,
        discovery_source: DiscoverySource::AgentRegistered,
        verified_citations,
    })
}

fn verify_one(
    reader: &CitationReader,
    citation: &Citation,
    target: &CliAnchorTarget,
    element: CommandElementRef,
) -> Result<(), RegisterCommandError> {
    citation
        .validate()
        .map_err(|err| RegisterCommandError::MalformedCitation {
            element: element.clone(),
            reason: err.to_string(),
        })?;
    let check = verify_cli_citation_with_reader(reader, citation, target);
    if check.passed() {
        Ok(())
    } else {
        Err(RegisterCommandError::CitationRejected {
            element,
            failure: check.failure.unwrap_or(CitationFailure::AnchorMismatch),
        })
    }
}
