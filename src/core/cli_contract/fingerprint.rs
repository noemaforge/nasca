//! Canonical structural fingerprinting and classified diffing for CLI
//! contracts.
//!
//! The `model_*` types and functions mirror
//! `formal/NascaProofs/CliFingerprint.lean` rule-for-rule. The `cli_contract_*`
//! types and functions apply the same prose-stripped, permutation-invariant
//! canonicalization to concrete [`CliContractDoc`] values and add
//! deterministic SHA-256 hashing via [`crate::io::sha256::sha256_hex`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::fingerprint::FingerprintDeltaClass;
use crate::io::sha256::sha256_hex;

use super::model::{
    CliContract, CommandSpec, ConfigFormat, ConfigKeySpec, ConfigSchemaSpec, ExitCodeSpec,
    FlagSpec, OutputChannel, OutputSchemaSpec, PositionalSpec, ValueType, model_nat_list_lt,
    model_nat_lt, model_nat_pair_lt, model_output_channel_rank, model_sort_by_order,
    model_sort_unique_by_order, model_sort_unique_formats, model_sort_unique_nat,
};
use super::schema::{
    CliCommandDoc, CliConfigFormat, CliConfigKeyDoc, CliConfigSchemaDoc, CliContractDoc,
    CliExitCodeDoc, CliFlagDoc, CliOutputChannel, CliOutputDoc, CliPositionalDoc, CliValueType,
};

/// Current concrete CLI structural fingerprint version.
pub const CLI_FINGERPRINT_VERSION: u64 = 1;

// ---------------------------------------------------------------------------
// Abstract model mirror (`formal/NascaProofs/CliFingerprint.lean`)
// ---------------------------------------------------------------------------

/// Canonicalize a [`ValueType`] by sorting and deduplicating enum values.
#[must_use]
pub fn model_canonical_value_type(value_type: &ValueType) -> ValueType {
    match value_type {
        ValueType::EnumVal(values) => ValueType::EnumVal(model_sort_unique_nat(values)),
        other => other.clone(),
    }
}

/// Canonical structural view of a CLI flag (prose stripped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagView {
    pub id: u64,
    pub short_name: Option<u64>,
    pub long_name: Option<u64>,
    pub aliases: Vec<u64>,
    pub value_type: ValueType,
    pub default_val: Option<u64>,
    pub repeatable: bool,
    pub required: bool,
    pub conflicts: Vec<u64>,
    pub env_var: Option<u64>,
    pub config_key: Option<Vec<u64>>,
}

/// Canonical structural view of a positional argument (prose stripped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionalView {
    pub index: u64,
    pub name: u64,
    pub value_type: ValueType,
    pub required: bool,
    pub variadic: bool,
    pub default_val: Option<u64>,
}

/// Canonical structural view of an exit code (prose stripped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitCodeView {
    pub code: u64,
    pub category: u64,
}

/// Canonical structural view of a command output schema (prose stripped).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputView {
    pub channel: OutputChannel,
    pub schema_id: u64,
}

/// Canonical structural view of a config key (prose stripped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigKeyView {
    pub key_path: Vec<u64>,
    pub value_type: ValueType,
    pub required: bool,
    pub default_val: Option<u64>,
}

/// Canonical structural view of a configuration schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigSchemaView {
    pub formats: Vec<ConfigFormat>,
    pub keys: Vec<ConfigKeyView>,
}

/// Canonical structural view of a CLI command (prose stripped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandView {
    pub path: Vec<u64>,
    pub aliases: Vec<u64>,
    pub flags: Vec<FlagView>,
    pub positionals: Vec<PositionalView>,
    pub exit_codes: Vec<ExitCodeView>,
    pub outputs: Vec<OutputView>,
}

/// Canonical structural fingerprint of an abstract CLI contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliFingerprint {
    pub version: u64,
    pub name: u64,
    pub commands: Vec<CommandView>,
    pub config: ConfigSchemaView,
}

/// Strict order on [`OutputView`] by `(output_channel_rank, schema_id)`.
#[must_use]
pub const fn model_output_view_lt(a: OutputView, b: OutputView) -> bool {
    model_nat_pair_lt(
        (model_output_channel_rank(a.channel), a.schema_id),
        (model_output_channel_rank(b.channel), b.schema_id),
    )
}

/// Canonical flag projection (prose stripped).
#[must_use]
pub fn model_canonical_flag(flag: &FlagSpec) -> FlagView {
    FlagView {
        id: flag.id,
        short_name: flag.short_name,
        long_name: flag.long_name,
        aliases: model_sort_unique_nat(&flag.aliases),
        value_type: model_canonical_value_type(&flag.value_type),
        default_val: flag.default_val,
        repeatable: flag.repeatable,
        required: flag.required,
        conflicts: model_sort_unique_nat(&flag.conflicts),
        env_var: flag.env_var,
        config_key: flag.config_key.clone(),
    }
}

/// Canonical positional projection (prose stripped).
#[must_use]
pub fn model_canonical_positional(pos: &PositionalSpec) -> PositionalView {
    PositionalView {
        index: pos.index,
        name: pos.name,
        value_type: model_canonical_value_type(&pos.value_type),
        required: pos.required,
        variadic: pos.variadic,
        default_val: pos.default_val,
    }
}

/// Canonical exit code projection (prose stripped).
#[must_use]
pub const fn model_canonical_exit_code(ec: &ExitCodeSpec) -> ExitCodeView {
    ExitCodeView {
        code: ec.code,
        category: ec.category,
    }
}

/// Canonical output projection (prose stripped).
#[must_use]
pub const fn model_canonical_output(out: &OutputSchemaSpec) -> OutputView {
    OutputView {
        channel: out.channel,
        schema_id: out.schema_id,
    }
}

/// Canonical config key projection (prose stripped).
#[must_use]
pub fn model_canonical_config_key(key: &ConfigKeySpec) -> ConfigKeyView {
    ConfigKeyView {
        key_path: key.key_path.clone(),
        value_type: model_canonical_value_type(&key.value_type),
        required: key.required,
        default_val: key.default_val,
    }
}

/// Sort flag views by ascending `id`.
#[must_use]
pub fn model_sort_flags(flags: &[FlagView]) -> Vec<FlagView> {
    model_sort_by_order(|a, b| model_nat_lt(*a, *b), |f: &FlagView| f.id, flags)
}

/// Sort positional views by ascending `index`.
#[must_use]
pub fn model_sort_positionals(positionals: &[PositionalView]) -> Vec<PositionalView> {
    model_sort_by_order(
        |a, b| model_nat_lt(*a, *b),
        |p: &PositionalView| p.index,
        positionals,
    )
}

/// Sort exit code views by ascending `code`.
#[must_use]
pub fn model_sort_exit_codes(exit_codes: &[ExitCodeView]) -> Vec<ExitCodeView> {
    model_sort_by_order(
        |a, b| model_nat_lt(*a, *b),
        |e: &ExitCodeView| e.code,
        exit_codes,
    )
}

/// Sort and deduplicate output views by `(output_channel_rank, schema_id)`.
#[must_use]
pub fn model_sort_unique_outputs(outputs: &[OutputView]) -> Vec<OutputView> {
    model_sort_unique_by_order(|a, b| model_output_view_lt(*a, *b), outputs)
}

/// Sort config key views by lexicographic `key_path`.
#[must_use]
pub fn model_sort_config_keys(keys: &[ConfigKeyView]) -> Vec<ConfigKeyView> {
    model_sort_by_order(
        |a: &Vec<u64>, b: &Vec<u64>| model_nat_list_lt(a, b),
        |k: &ConfigKeyView| k.key_path.clone(),
        keys,
    )
}

/// Sort command views by lexicographic `path`.
#[must_use]
pub fn model_sort_commands(commands: &[CommandView]) -> Vec<CommandView> {
    model_sort_by_order(
        |a: &Vec<u64>, b: &Vec<u64>| model_nat_list_lt(a, b),
        |c: &CommandView| c.path.clone(),
        commands,
    )
}

/// Canonical command projection.
#[must_use]
pub fn model_canonical_command(cmd: &CommandSpec) -> CommandView {
    let flags: Vec<FlagView> = cmd.flags.iter().map(model_canonical_flag).collect();
    let positionals: Vec<PositionalView> = cmd
        .positionals
        .iter()
        .map(model_canonical_positional)
        .collect();
    let exit_codes: Vec<ExitCodeView> = cmd
        .exit_codes
        .iter()
        .map(model_canonical_exit_code)
        .collect();
    let outputs: Vec<OutputView> = cmd.outputs.iter().map(model_canonical_output).collect();
    CommandView {
        path: cmd.path.clone(),
        aliases: model_sort_unique_nat(&cmd.aliases),
        flags: model_sort_flags(&flags),
        positionals: model_sort_positionals(&positionals),
        exit_codes: model_sort_exit_codes(&exit_codes),
        outputs: model_sort_unique_outputs(&outputs),
    }
}

/// Canonical config schema projection.
#[must_use]
pub fn model_canonical_config_schema(cfg: &ConfigSchemaSpec) -> ConfigSchemaView {
    let keys: Vec<ConfigKeyView> = cfg.keys.iter().map(model_canonical_config_key).collect();
    ConfigSchemaView {
        formats: model_sort_unique_formats(&cfg.formats),
        keys: model_sort_config_keys(&keys),
    }
}

/// Build the canonical structural fingerprint of an abstract CLI contract at
/// `version`.
#[must_use]
pub fn model_cli_fingerprint(version: u64, contract: &CliContract) -> CliFingerprint {
    let commands: Vec<CommandView> = contract
        .commands
        .iter()
        .map(model_canonical_command)
        .collect();
    CliFingerprint {
        version,
        name: contract.name,
        commands: model_sort_commands(&commands),
        config: model_canonical_config_schema(&contract.config),
    }
}

/// Target element identified by an abstract CLI structural delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliDeltaTarget {
    ContractName(u64),
    Command(Vec<u64>),
    ConfigFormats,
    ConfigKey(Vec<u64>),
}

/// One structural delta between two abstract CLI fingerprints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliDelta {
    pub delta_class: FingerprintDeltaClass,
    pub target: CliDeltaTarget,
}

/// Whether a command path appears in a command list.
#[must_use]
pub fn model_has_command_path(path: &[u64], cmds: &[CommandView]) -> bool {
    cmds.iter().any(|cmd| cmd.path == path)
}

/// First command view matching `path`.
#[must_use]
pub fn model_find_command_by_path<'a>(
    path: &[u64],
    cmds: &'a [CommandView],
) -> Option<&'a CommandView> {
    cmds.iter().find(|cmd| cmd.path == path)
}

/// Whether a config key path appears in a config key list.
#[must_use]
pub fn model_has_config_key_path(key_path: &[u64], keys: &[ConfigKeyView]) -> bool {
    keys.iter().any(|key| key.key_path == key_path)
}

/// First config key view matching `key_path`.
#[must_use]
pub fn model_find_config_key_by_path<'a>(
    key_path: &[u64],
    keys: &'a [ConfigKeyView],
) -> Option<&'a ConfigKeyView> {
    keys.iter().find(|key| key.key_path == key_path)
}

fn model_diff_contract_name(from_name: u64, to_name: u64) -> Vec<CliDelta> {
    if from_name == to_name {
        Vec::new()
    } else {
        vec![CliDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: CliDeltaTarget::ContractName(to_name),
        }]
    }
}

fn model_diff_commands(from_cmds: &[CommandView], to_cmds: &[CommandView]) -> Vec<CliDelta> {
    if from_cmds == to_cmds {
        return Vec::new();
    }
    let mut base = Vec::new();
    for cmd in from_cmds {
        if !model_has_command_path(&cmd.path, to_cmds) {
            base.push(CliDelta {
                delta_class: FingerprintDeltaClass::Missing,
                target: CliDeltaTarget::Command(cmd.path.clone()),
            });
        }
    }
    for cmd in to_cmds {
        if !model_has_command_path(&cmd.path, from_cmds) {
            base.push(CliDelta {
                delta_class: FingerprintDeltaClass::Added,
                target: CliDeltaTarget::Command(cmd.path.clone()),
            });
        }
    }
    for cmd in from_cmds {
        if let Some(candidate) = model_find_command_by_path(&cmd.path, to_cmds)
            && candidate != cmd
        {
            base.push(CliDelta {
                delta_class: FingerprintDeltaClass::Changed,
                target: CliDeltaTarget::Command(cmd.path.clone()),
            });
        }
    }
    if base.is_empty() {
        vec![CliDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: CliDeltaTarget::Command(Vec::new()),
        }]
    } else {
        base
    }
}

fn model_diff_config_formats(
    from_formats: &[ConfigFormat],
    to_formats: &[ConfigFormat],
) -> Vec<CliDelta> {
    if from_formats == to_formats {
        Vec::new()
    } else {
        vec![CliDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: CliDeltaTarget::ConfigFormats,
        }]
    }
}

fn model_diff_config_keys(from_keys: &[ConfigKeyView], to_keys: &[ConfigKeyView]) -> Vec<CliDelta> {
    if from_keys == to_keys {
        return Vec::new();
    }
    let mut base = Vec::new();
    for key in from_keys {
        if !model_has_config_key_path(&key.key_path, to_keys) {
            base.push(CliDelta {
                delta_class: FingerprintDeltaClass::Missing,
                target: CliDeltaTarget::ConfigKey(key.key_path.clone()),
            });
        }
    }
    for key in to_keys {
        if !model_has_config_key_path(&key.key_path, from_keys) {
            base.push(CliDelta {
                delta_class: FingerprintDeltaClass::Added,
                target: CliDeltaTarget::ConfigKey(key.key_path.clone()),
            });
        }
    }
    for key in from_keys {
        if let Some(candidate) = model_find_config_key_by_path(&key.key_path, to_keys)
            && candidate != key
        {
            base.push(CliDelta {
                delta_class: FingerprintDeltaClass::Changed,
                target: CliDeltaTarget::ConfigKey(key.key_path.clone()),
            });
        }
    }
    if base.is_empty() {
        vec![CliDelta {
            delta_class: FingerprintDeltaClass::Changed,
            target: CliDeltaTarget::ConfigKey(Vec::new()),
        }]
    } else {
        base
    }
}

/// Diff two abstract CLI fingerprints deterministically into classified
/// [`CliDelta`]s.
#[must_use]
pub fn model_diff_cli_fingerprints(from: &CliFingerprint, to: &CliFingerprint) -> Vec<CliDelta> {
    let mut deltas = model_diff_contract_name(from.name, to.name);
    deltas.extend(model_diff_commands(&from.commands, &to.commands));
    deltas.extend(model_diff_config_formats(
        &from.config.formats,
        &to.config.formats,
    ));
    deltas.extend(model_diff_config_keys(&from.config.keys, &to.config.keys));
    deltas
}

// ---------------------------------------------------------------------------
// Concrete CliContractDoc canonical fingerprinting, SHA-256, and diffing
// ---------------------------------------------------------------------------

/// Canonical structural view of a concrete flag (prose and citations stripped).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliFlagFingerprint {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub value_type: CliValueType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    pub repeatable: bool,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_key: Option<Vec<String>>,
}

/// Canonical structural view of a concrete positional argument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliPositionalFingerprint {
    pub index: usize,
    pub name: String,
    pub value_type: CliValueType,
    pub required: bool,
    pub variadic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
}

/// Canonical structural view of a concrete exit code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliExitCodeFingerprint {
    pub code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

/// Canonical structural view of a concrete command output schema.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CliOutputFingerprint {
    pub channel: CliOutputChannel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_id: Option<String>,
}

/// Canonical structural view of a concrete config key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliConfigKeyFingerprint {
    pub key_path: Vec<String>,
    pub value_type: CliValueType,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
}

/// Canonical structural view of a concrete configuration schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliConfigSchemaFingerprint {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<CliConfigFormat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<CliConfigKeyFingerprint>,
}

/// Canonical structural view of a concrete command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliCommandFingerprint {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<CliFlagFingerprint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub positionals: Vec<CliPositionalFingerprint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exit_codes: Vec<CliExitCodeFingerprint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<CliOutputFingerprint>,
}

/// Canonical structural fingerprint of a concrete [`CliContractDoc`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliContractFingerprint {
    pub version: u64,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CliCommandFingerprint>,
    pub config: CliConfigSchemaFingerprint,
}

/// Target element identified by a concrete CLI structural delta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "target", rename_all = "snake_case")]
pub enum CliFingerprintTarget {
    ContractName(String),
    Command(Vec<String>),
    ConfigFormats,
    ConfigKey(Vec<String>),
}

/// One structural delta between two concrete CLI contract fingerprints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliFingerprintDelta {
    pub class: FingerprintDeltaClass,
    pub target: CliFingerprintTarget,
}

fn sort_unique_strings(values: &[String]) -> Vec<String> {
    values
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn canonical_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (key, val) in map {
                sorted.insert(key.clone(), canonical_json_value(val));
            }
            let mut out = serde_json::Map::new();
            for (key, val) in sorted {
                out.insert(key, val);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json_value).collect()),
        other => other.clone(),
    }
}

fn canonical_cli_value_type(value_type: &CliValueType) -> CliValueType {
    match value_type {
        CliValueType::Enum(values) => CliValueType::Enum(sort_unique_strings(values)),
        other => other.clone(),
    }
}

fn canonical_cli_flag(flag: &CliFlagDoc) -> CliFlagFingerprint {
    CliFlagFingerprint {
        id: flag.canonical_id(),
        short: flag.short.clone(),
        long: flag.long.clone(),
        aliases: sort_unique_strings(&flag.aliases),
        value_type: canonical_cli_value_type(&flag.value_type),
        default: flag.default.as_ref().map(canonical_json_value),
        repeatable: flag.repeatable,
        required: flag.required,
        conflicts: sort_unique_strings(&flag.conflicts),
        env_var: flag.env_var.clone(),
        config_key: flag.config_key.clone(),
    }
}

fn canonical_cli_positional(pos: &CliPositionalDoc) -> CliPositionalFingerprint {
    CliPositionalFingerprint {
        index: pos.index,
        name: pos.name.clone(),
        value_type: canonical_cli_value_type(&pos.value_type),
        required: pos.required,
        variadic: pos.variadic,
        default: pos.default.as_ref().map(canonical_json_value),
    }
}

fn canonical_cli_exit_code(ec: &CliExitCodeDoc) -> CliExitCodeFingerprint {
    CliExitCodeFingerprint {
        code: ec.code,
        category: ec.category.clone(),
    }
}

fn canonical_cli_output(out: &CliOutputDoc) -> CliOutputFingerprint {
    CliOutputFingerprint {
        channel: out.channel,
        schema_id: out.schema_id.clone(),
    }
}

fn canonical_cli_config_key(key: &CliConfigKeyDoc) -> CliConfigKeyFingerprint {
    CliConfigKeyFingerprint {
        key_path: key.key_path.clone(),
        value_type: canonical_cli_value_type(&key.value_type),
        required: key.required,
        default: key.default.as_ref().map(canonical_json_value),
    }
}

fn canonical_cli_command(cmd: &CliCommandDoc) -> CliCommandFingerprint {
    let mut flags: Vec<CliFlagFingerprint> = cmd.flags.iter().map(canonical_cli_flag).collect();
    flags.sort_by(|a, b| a.id.cmp(&b.id));

    let mut positionals: Vec<CliPositionalFingerprint> = cmd
        .positionals
        .iter()
        .map(canonical_cli_positional)
        .collect();
    positionals.sort_by_key(|p| p.index);

    let mut exit_codes: Vec<CliExitCodeFingerprint> =
        cmd.exit_codes.iter().map(canonical_cli_exit_code).collect();
    exit_codes.sort_by_key(|e| e.code);

    let mut outputs: Vec<CliOutputFingerprint> =
        cmd.outputs.iter().map(canonical_cli_output).collect();
    outputs.sort_by(|a, b| {
        (a.channel.rank(), a.schema_id.as_deref()).cmp(&(b.channel.rank(), b.schema_id.as_deref()))
    });
    outputs.dedup();

    CliCommandFingerprint {
        path: cmd.path.clone(),
        aliases: sort_unique_strings(&cmd.aliases),
        flags,
        positionals,
        exit_codes,
        outputs,
    }
}

fn canonical_cli_config_schema(cfg: &CliConfigSchemaDoc) -> CliConfigSchemaFingerprint {
    let mut formats = cfg.formats.clone();
    formats.sort_by_key(|f| f.rank());
    formats.dedup();

    let mut keys: Vec<CliConfigKeyFingerprint> =
        cfg.keys.iter().map(canonical_cli_config_key).collect();
    keys.sort_by(|a, b| a.key_path.cmp(&b.key_path));

    CliConfigSchemaFingerprint { formats, keys }
}

/// Build the canonical, prose-insensitive, permutation-invariant structural
/// fingerprint of a concrete [`CliContractDoc`].
#[must_use]
pub fn cli_contract_fingerprint(doc: &CliContractDoc) -> CliContractFingerprint {
    let mut commands: Vec<CliCommandFingerprint> =
        doc.commands.iter().map(canonical_cli_command).collect();
    commands.sort_by(|a, b| a.path.cmp(&b.path));

    CliContractFingerprint {
        version: CLI_FINGERPRINT_VERSION,
        name: doc.name.clone(),
        commands,
        config: canonical_cli_config_schema(&doc.config),
    }
}

/// Lowercase hex SHA-256 digest of a canonical [`CliContractFingerprint`].
///
/// The canonical JSON representation has deterministically ordered structs,
/// maps, and arrays, so prose edits and collection permutations yield the exact
/// same digest.
#[must_use]
pub fn cli_fingerprint_sha256(fp: &CliContractFingerprint) -> String {
    let json = serde_json::to_vec(fp).expect("CliContractFingerprint always serializes to JSON");
    sha256_hex(&json)
}

/// Diff two concrete [`CliContractFingerprint`]s into deterministic,
/// classified structural deltas.
#[must_use]
pub fn diff_cli_contract_fingerprints(
    from: &CliContractFingerprint,
    to: &CliContractFingerprint,
) -> Vec<CliFingerprintDelta> {
    let mut deltas = Vec::new();
    if from.name != to.name {
        deltas.push(CliFingerprintDelta {
            class: FingerprintDeltaClass::Changed,
            target: CliFingerprintTarget::ContractName(to.name.clone()),
        });
    }
    if from.commands != to.commands {
        let mut cmd_deltas = Vec::new();
        for cmd in &from.commands {
            if !to.commands.iter().any(|c| c.path == cmd.path) {
                cmd_deltas.push(CliFingerprintDelta {
                    class: FingerprintDeltaClass::Missing,
                    target: CliFingerprintTarget::Command(cmd.path.clone()),
                });
            }
        }
        for cmd in &to.commands {
            if !from.commands.iter().any(|c| c.path == cmd.path) {
                cmd_deltas.push(CliFingerprintDelta {
                    class: FingerprintDeltaClass::Added,
                    target: CliFingerprintTarget::Command(cmd.path.clone()),
                });
            }
        }
        for cmd in &from.commands {
            if let Some(candidate) = to.commands.iter().find(|c| c.path == cmd.path)
                && candidate != cmd
            {
                cmd_deltas.push(CliFingerprintDelta {
                    class: FingerprintDeltaClass::Changed,
                    target: CliFingerprintTarget::Command(cmd.path.clone()),
                });
            }
        }
        if cmd_deltas.is_empty() {
            deltas.push(CliFingerprintDelta {
                class: FingerprintDeltaClass::Changed,
                target: CliFingerprintTarget::Command(Vec::new()),
            });
        } else {
            deltas.extend(cmd_deltas);
        }
    }
    if from.config.formats != to.config.formats {
        deltas.push(CliFingerprintDelta {
            class: FingerprintDeltaClass::Changed,
            target: CliFingerprintTarget::ConfigFormats,
        });
    }
    if from.config.keys != to.config.keys {
        let mut key_deltas = Vec::new();
        for key in &from.config.keys {
            if !to.config.keys.iter().any(|k| k.key_path == key.key_path) {
                key_deltas.push(CliFingerprintDelta {
                    class: FingerprintDeltaClass::Missing,
                    target: CliFingerprintTarget::ConfigKey(key.key_path.clone()),
                });
            }
        }
        for key in &to.config.keys {
            if !from.config.keys.iter().any(|k| k.key_path == key.key_path) {
                key_deltas.push(CliFingerprintDelta {
                    class: FingerprintDeltaClass::Added,
                    target: CliFingerprintTarget::ConfigKey(key.key_path.clone()),
                });
            }
        }
        for key in &from.config.keys {
            if let Some(candidate) = to.config.keys.iter().find(|k| k.key_path == key.key_path)
                && candidate != key
            {
                key_deltas.push(CliFingerprintDelta {
                    class: FingerprintDeltaClass::Changed,
                    target: CliFingerprintTarget::ConfigKey(key.key_path.clone()),
                });
            }
        }
        if key_deltas.is_empty() {
            deltas.push(CliFingerprintDelta {
                class: FingerprintDeltaClass::Changed,
                target: CliFingerprintTarget::ConfigKey(Vec::new()),
            });
        } else {
            deltas.extend(key_deltas);
        }
    }
    deltas
}
