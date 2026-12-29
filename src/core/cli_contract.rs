//! Pure CLI contract, canonical structural fingerprinting, and port-gate
//! models (issue #217).
//!
//! Mirrors `formal/NascaProofs/{CliContract,CliFingerprint,CliPortGate}.lean`:
//! - [`model`]: abstract `Nat`-indexed contract representation, option
//!   precedence (`flag < env < config < defaultVal`), symmetric flag conflict
//!   detection, and deterministic canonical ordering/deduplication helpers.
//! - [`schema`]: concrete serde-serializable [`CliContractDoc`] (`"1.0"`) for
//!   commands, flags, positionals, exit codes, output channels, and config
//!   schemas with [`crate::core::fragment::Citation`] provenance.
//! - [`fingerprint`]: prose-stripped, permutation-invariant canonicalization,
//!   structured diffing, and SHA-256 hashing for both the abstract model and
//!   concrete [`CliContractDoc`].
//! - [`port_gate`]: scoped CLI port-gate decisions reusing
//!   [`crate::core::port_gate`] (`skew > missing evidence > structural drift`,
//!   exit codes `5`, `4`, `3`, `0`).
//!
//! Core-purity note: this module performs zero filesystem, network, or process
//! I/O. Like `crate::core::fingerprint`, it imports only the pure, in-memory
//! `crate::io::sha256::sha256_hex` helper.

mod fingerprint;
mod model;
mod port_gate;
mod schema;

pub use self::fingerprint::{
    CLI_FINGERPRINT_VERSION, CliCommandFingerprint, CliConfigKeyFingerprint,
    CliConfigSchemaFingerprint, CliContractFingerprint, CliDelta, CliDeltaTarget,
    CliExitCodeFingerprint, CliFingerprint, CliFingerprintDelta, CliFingerprintTarget,
    CliFlagFingerprint, CliOutputFingerprint, CliPositionalFingerprint, CommandView, ConfigKeyView,
    ConfigSchemaView, ExitCodeView, FlagView, OutputView, PositionalView, cli_contract_fingerprint,
    cli_fingerprint_sha256, diff_cli_contract_fingerprints, model_canonical_command,
    model_canonical_config_key, model_canonical_config_schema, model_canonical_exit_code,
    model_canonical_flag, model_canonical_output, model_canonical_positional,
    model_canonical_value_type, model_cli_fingerprint, model_diff_cli_fingerprints,
    model_find_command_by_path, model_find_config_key_by_path, model_has_command_path,
    model_has_config_key_path, model_output_view_lt, model_sort_commands, model_sort_config_keys,
    model_sort_exit_codes, model_sort_flags, model_sort_positionals, model_sort_unique_outputs,
};
pub use self::model::{
    CliContract, CommandSpec, ConfigFormat, ConfigKeySpec, ConfigSchemaSpec, ExitCodeSpec,
    FlagSpec, OutputChannel, OutputSchemaSpec, PositionalSpec, ValueSource, ValueType,
    model_active_flags_conflict, model_config_format_lt, model_config_format_rank,
    model_declares_conflict, model_has_conflict, model_insert_by_order,
    model_insert_unique_by_order, model_nat_list_lt, model_nat_lt, model_nat_pair_lt,
    model_output_channel_rank, model_precedence_rank, model_resolve_effective_value,
    model_sort_by_order, model_sort_unique_by_order, model_sort_unique_formats,
    model_sort_unique_nat,
};
pub use self::port_gate::{
    CliDocPortEvidence, CliPortEvidence, cli_doc_evidence_gap, cli_doc_port_gate,
    cli_doc_port_gate_from_docs, cli_doc_uncovered, model_cli_delta_allowed,
    model_cli_deltas_allowed, model_cli_drift_fails, model_cli_evidence_gap,
    model_cli_port_gate_pass, model_cli_uncovered, model_count_cli_class,
    model_scope_cli_fingerprint, scope_cli_contract_fingerprint,
};
pub use self::schema::{
    CLI_CONTRACT_VERSION, CliCommandDoc, CliConfigFormat, CliConfigKeyDoc, CliConfigSchemaDoc,
    CliContractDoc, CliExitCodeDoc, CliFlagDoc, CliOutputChannel, CliOutputDoc, CliPositionalDoc,
    CliValueType,
};
pub use crate::core::fingerprint::FingerprintDeltaClass;
pub use crate::core::port_gate::{
    FingerprintSkew, GateDecision, PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PORT_EXIT_SKEW,
    PortFailureClass, PortFlags, PortGrade,
};

#[cfg(test)]
mod tests;
