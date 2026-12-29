//! Pure abstract CLI contract model mirroring
//! `formal/NascaProofs/CliContract.lean`.
//!
//! Identifiers, names, command paths, config key paths, exit-code categories,
//! schema ids, default values, and prose payloads are opaque `u64`s (or
//! `Vec<u64>` for hierarchical paths).

/// Typed value domain for CLI flags, positional arguments, and config keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueType {
    Bool,
    String,
    Int,
    Float,
    Path,
    EnumVal(Vec<u64>),
}

/// Source supplying an effective option value, ordered by precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueSource {
    Flag,
    Env,
    Config,
    DefaultVal,
}

/// Strict precedence rank (`flag < env < config < defaultVal`).
#[must_use]
pub const fn model_precedence_rank(source: ValueSource) -> u64 {
    match source {
        ValueSource::Flag => 0,
        ValueSource::Env => 1,
        ValueSource::Config => 2,
        ValueSource::DefaultVal => 3,
    }
}

/// Resolve the effective value and winning source from optional values at each
/// precedence layer: `flag` beats `env`, `env` beats `config`, `config` beats
/// `defaultVal`.
#[must_use]
pub const fn model_resolve_effective_value(
    flag_val: Option<u64>,
    env_val: Option<u64>,
    config_val: Option<u64>,
    default_val: Option<u64>,
) -> Option<(ValueSource, u64)> {
    if let Some(v) = flag_val {
        Some((ValueSource::Flag, v))
    } else if let Some(v) = env_val {
        Some((ValueSource::Env, v))
    } else if let Some(v) = config_val {
        Some((ValueSource::Config, v))
    } else if let Some(v) = default_val {
        Some((ValueSource::DefaultVal, v))
    } else {
        None
    }
}

/// Supported configuration file formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Json,
    Toml,
    Yaml,
}

/// Canonical rank for configuration formats.
#[must_use]
pub const fn model_config_format_rank(format: ConfigFormat) -> u64 {
    match format {
        ConfigFormat::Json => 0,
        ConfigFormat::Toml => 1,
        ConfigFormat::Yaml => 2,
    }
}

/// Output channels produced by a CLI command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputChannel {
    Stdout,
    Stderr,
    JsonStdout,
}

/// Canonical rank for output channels.
#[must_use]
pub const fn model_output_channel_rank(channel: OutputChannel) -> u64 {
    match channel {
        OutputChannel::Stdout => 0,
        OutputChannel::Stderr => 1,
        OutputChannel::JsonStdout => 2,
    }
}

/// Specification of a CLI flag/option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagSpec {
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
    pub help_prose: u64,
}

/// Specification of a CLI positional argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionalSpec {
    pub index: u64,
    pub name: u64,
    pub value_type: ValueType,
    pub required: bool,
    pub variadic: bool,
    pub default_val: Option<u64>,
    pub help_prose: u64,
}

/// Specification of a CLI process exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitCodeSpec {
    pub code: u64,
    pub category: u64,
    pub meaning_prose: u64,
}

/// Specification of a configuration key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigKeySpec {
    pub key_path: Vec<u64>,
    pub value_type: ValueType,
    pub required: bool,
    pub default_val: Option<u64>,
    pub description_prose: u64,
}

/// Configuration schema for a CLI contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigSchemaSpec {
    pub formats: Vec<ConfigFormat>,
    pub keys: Vec<ConfigKeySpec>,
}

/// Output schema specification for a command channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputSchemaSpec {
    pub channel: OutputChannel,
    pub schema_id: u64,
    pub description_prose: u64,
}

/// Specification of a CLI command or subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub path: Vec<u64>,
    pub aliases: Vec<u64>,
    pub flags: Vec<FlagSpec>,
    pub positionals: Vec<PositionalSpec>,
    pub exit_codes: Vec<ExitCodeSpec>,
    pub outputs: Vec<OutputSchemaSpec>,
    pub help_prose: u64,
}

/// Top-level abstract CLI contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliContract {
    pub name: u64,
    pub commands: Vec<CommandSpec>,
    pub config: ConfigSchemaSpec,
    pub about_prose: u64,
}

// ---------------------------------------------------------------------------
// Conflict detection
// ---------------------------------------------------------------------------

/// Whether any flag in `flags` with id `src` lists `dst` in its `conflicts`.
#[must_use]
pub fn model_declares_conflict(flags: &[FlagSpec], src: u64, dst: u64) -> bool {
    flags
        .iter()
        .any(|flag| flag.id == src && flag.conflicts.contains(&dst))
}

/// Symmetric conflict relation between two flag ids under `flags`.
#[must_use]
pub fn model_has_conflict(flags: &[FlagSpec], a: u64, b: u64) -> bool {
    model_declares_conflict(flags, a, b) || model_declares_conflict(flags, b, a)
}

/// Whether a list of active flag ids contains any conflicting pair under
/// `flags`.
#[must_use]
pub fn model_active_flags_conflict(flags: &[FlagSpec], active: &[u64]) -> bool {
    active
        .iter()
        .any(|&a| active.iter().any(|&b| model_has_conflict(flags, a, b)))
}

// ---------------------------------------------------------------------------
// Canonical ordering and sorting helpers
// ---------------------------------------------------------------------------

/// Strict order on `u64`.
#[must_use]
pub const fn model_nat_lt(a: u64, b: u64) -> bool {
    a < b
}

/// Lexicographic strict order on `&[u64]`.
#[must_use]
pub fn model_nat_list_lt(a: &[u64], b: &[u64]) -> bool {
    for (&x, &y) in a.iter().zip(b.iter()) {
        if x < y {
            return true;
        }
        if y < x {
            return false;
        }
    }
    a.len() < b.len()
}

/// Lexicographic strict order on `(u64, u64)`.
#[must_use]
pub const fn model_nat_pair_lt(a: (u64, u64), b: (u64, u64)) -> bool {
    if a.0 < b.0 {
        true
    } else if b.0 < a.0 {
        false
    } else {
        a.1 < b.1
    }
}

/// Strict order on [`ConfigFormat`] by canonical rank.
#[must_use]
pub const fn model_config_format_lt(a: ConfigFormat, b: ConfigFormat) -> bool {
    model_config_format_rank(a) < model_config_format_rank(b)
}

/// Insert into a key-sorted slice under `lt`, preserving equal-key order.
pub fn model_insert_by_order<T: Clone, K>(
    lt: impl Fn(&K, &K) -> bool,
    key: impl Fn(&T) -> K,
    item: &T,
    items: &[T],
) -> Vec<T> {
    let item_key = key(item);
    let mut out = Vec::with_capacity(items.len() + 1);
    let mut inserted = false;
    for head in items {
        if !inserted && lt(&item_key, &key(head)) {
            out.push(item.clone());
            inserted = true;
        }
        out.push(head.clone());
    }
    if !inserted {
        out.push(item.clone());
    }
    out
}

/// Deterministic right-fold insertion sort by ascending key under `lt`.
pub fn model_sort_by_order<T: Clone, K>(
    lt: impl Fn(&K, &K) -> bool,
    key: impl Fn(&T) -> K,
    items: &[T],
) -> Vec<T> {
    items.iter().rev().fold(Vec::new(), |acc, item| {
        model_insert_by_order(&lt, &key, item, &acc)
    })
}

/// Insert into a strictly sorted, duplicate-free slice under `lt`.
pub fn model_insert_unique_by_order<T: Clone>(
    lt: impl Fn(&T, &T) -> bool,
    item: &T,
    items: &[T],
) -> Vec<T> {
    let mut out = Vec::with_capacity(items.len() + 1);
    let mut handled = false;
    for head in items {
        if !handled {
            if lt(item, head) {
                out.push(item.clone());
                out.push(head.clone());
                handled = true;
                continue;
            }
            if !lt(head, item) {
                out.push(head.clone());
                handled = true;
                continue;
            }
        }
        out.push(head.clone());
    }
    if !handled {
        out.push(item.clone());
    }
    out
}

/// Deterministic right-fold sort and deduplication under a strict linear order
/// `lt`.
pub fn model_sort_unique_by_order<T: Clone>(lt: impl Fn(&T, &T) -> bool, items: &[T]) -> Vec<T> {
    items.iter().rev().fold(Vec::new(), |acc, item| {
        model_insert_unique_by_order(&lt, item, &acc)
    })
}

/// Sort and deduplicate a slice of `u64`s.
#[must_use]
pub fn model_sort_unique_nat(items: &[u64]) -> Vec<u64> {
    model_sort_unique_by_order(|a, b| model_nat_lt(*a, *b), items)
}

/// Sort and deduplicate a slice of [`ConfigFormat`]s by canonical rank.
#[must_use]
pub fn model_sort_unique_formats(formats: &[ConfigFormat]) -> Vec<ConfigFormat> {
    model_sort_unique_by_order(|a, b| model_config_format_lt(*a, *b), formats)
}
