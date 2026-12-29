//! Concrete serde-serializable CLI contract schema (`cli_contract_version: "1.0"`).
//!
//! Represents a CLI's commands, subcommand hierarchies, flags, positional
//! arguments, exit codes, output channels, and configuration schema with
//! [`Citation`] provenance on structural elements.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::fragment::Citation;

use super::model::{ConfigFormat, OutputChannel};

/// Current concrete CLI contract document schema version.
pub const CLI_CONTRACT_VERSION: &str = "1.0";

/// Typed value domain for concrete CLI flags, positionals, and config keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliValueType {
    Bool,
    String,
    Int,
    Float,
    Path,
    Enum(Vec<String>),
}

/// Supported configuration file format in concrete CLI contracts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CliConfigFormat {
    Json,
    Toml,
    Yaml,
}

impl CliConfigFormat {
    /// Canonical sort rank matching [`super::model::model_config_format_rank`].
    #[must_use]
    pub const fn rank(self) -> u64 {
        match self {
            Self::Json => 0,
            Self::Toml => 1,
            Self::Yaml => 2,
        }
    }

    /// Convert to the abstract model enum.
    #[must_use]
    pub const fn to_model(self) -> ConfigFormat {
        match self {
            Self::Json => ConfigFormat::Json,
            Self::Toml => ConfigFormat::Toml,
            Self::Yaml => ConfigFormat::Yaml,
        }
    }
}

/// Output channel produced by a concrete CLI command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliOutputChannel {
    Stdout,
    Stderr,
    JsonStdout,
}

impl CliOutputChannel {
    /// Canonical sort rank matching [`super::model::model_output_channel_rank`].
    #[must_use]
    pub const fn rank(self) -> u64 {
        match self {
            Self::Stdout => 0,
            Self::Stderr => 1,
            Self::JsonStdout => 2,
        }
    }

    /// Convert to the abstract model enum.
    #[must_use]
    pub const fn to_model(self) -> OutputChannel {
        match self {
            Self::Stdout => OutputChannel::Stdout,
            Self::Stderr => OutputChannel::Stderr,
            Self::JsonStdout => OutputChannel::JsonStdout,
        }
    }
}

/// Concrete specification of a CLI flag/option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliFlagDoc {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub value_type: CliValueType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default)]
    pub repeatable: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_key: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

impl CliFlagDoc {
    /// Deterministic structural identifier for sorting and diffing.
    #[must_use]
    pub fn canonical_id(&self) -> String {
        if let Some(long) = &self.long {
            format!("--{long}")
        } else if let Some(short) = &self.short {
            format!("-{short}")
        } else if let Some(alias) = self.aliases.iter().min() {
            alias.clone()
        } else {
            String::new()
        }
    }
}

/// Concrete specification of a CLI positional argument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliPositionalDoc {
    pub index: usize,
    pub name: String,
    pub value_type: CliValueType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub variadic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

/// Concrete specification of a CLI process exit code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliExitCodeDoc {
    pub code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meaning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

/// Concrete output schema specification for a command channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliOutputDoc {
    pub channel: CliOutputChannel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

/// Concrete specification of a CLI command or subcommand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliCommandDoc {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<CliFlagDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub positionals: Vec<CliPositionalDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exit_codes: Vec<CliExitCodeDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<CliOutputDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

/// Concrete specification of a configuration key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliConfigKeyDoc {
    pub key_path: Vec<String>,
    pub value_type: CliValueType,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<Citation>,
}

/// Concrete configuration schema for a CLI contract.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliConfigSchemaDoc {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<CliConfigFormat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<CliConfigKeyDoc>,
}

/// Top-level concrete CLI contract document (`cli_contract_version: "1.0"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliContractDoc {
    pub cli_contract_version: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CliCommandDoc>,
    #[serde(default)]
    pub config: CliConfigSchemaDoc,
}

impl CliContractDoc {
    /// Construct a new v1.0 CLI contract document with empty commands and
    /// config schema.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            cli_contract_version: CLI_CONTRACT_VERSION.to_owned(),
            name: name.into(),
            about: None,
            commands: Vec::new(),
            config: CliConfigSchemaDoc::default(),
        }
    }

    /// Validate contract version, non-empty name, and any present citations.
    ///
    /// # Errors
    ///
    /// Returns a human-readable message when the version is unsupported, the
    /// CLI name is empty, or an attached citation is malformed.
    pub fn validate(&self) -> Result<(), String> {
        if self.cli_contract_version != CLI_CONTRACT_VERSION {
            return Err(format!(
                "unsupported cli_contract_version {:?}: expected {:?}",
                self.cli_contract_version, CLI_CONTRACT_VERSION
            ));
        }
        if self.name.trim().is_empty() {
            return Err("CLI contract name must not be empty".to_owned());
        }
        for (cmd_idx, cmd) in self.commands.iter().enumerate() {
            let cmd_ptr = format!("commands[{cmd_idx}]");
            validate_opt_citation(cmd.citation.as_ref(), &format!("{cmd_ptr}.citation"))?;
            for (flag_idx, flag) in cmd.flags.iter().enumerate() {
                validate_opt_citation(
                    flag.citation.as_ref(),
                    &format!("{cmd_ptr}.flags[{flag_idx}].citation"),
                )?;
            }
            for (pos_idx, pos) in cmd.positionals.iter().enumerate() {
                validate_opt_citation(
                    pos.citation.as_ref(),
                    &format!("{cmd_ptr}.positionals[{pos_idx}].citation"),
                )?;
            }
            for (ec_idx, ec) in cmd.exit_codes.iter().enumerate() {
                validate_opt_citation(
                    ec.citation.as_ref(),
                    &format!("{cmd_ptr}.exit_codes[{ec_idx}].citation"),
                )?;
            }
            for (out_idx, out) in cmd.outputs.iter().enumerate() {
                validate_opt_citation(
                    out.citation.as_ref(),
                    &format!("{cmd_ptr}.outputs[{out_idx}].citation"),
                )?;
            }
        }
        for (key_idx, key) in self.config.keys.iter().enumerate() {
            validate_opt_citation(
                key.citation.as_ref(),
                &format!("config.keys[{key_idx}].citation"),
            )?;
        }
        Ok(())
    }
}

fn validate_opt_citation(citation: Option<&Citation>, pointer: &str) -> Result<(), String> {
    if let Some(citation) = citation {
        citation
            .validate_at(pointer)
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}
