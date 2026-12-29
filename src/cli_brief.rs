//! Deterministic per-command CLI port briefs (issue #219).
//!
//! Reads a concrete [`crate::core::cli_contract::CliContractDoc`] (`"1.0"`),
//! derives each command's prose-free `acceptance_checklist` directly from
//! [`crate::core::cli_contract::cli_contract_fingerprint`], optionally attaches
//! repo-confined source excerpts for each citation, and emits a deterministic
//! bundle containing:
//!
//! - `commands/<slug>.json` — canonical [`CliPortBrief`] source of truth
//! - `commands/<slug>.md` — readable Markdown projection
//! - `README.md` — index across selected commands
//! - `probe-plan-template.toml` — ready-to-edit TOML `[[step]]` template
//! - `manifest.json` — [`CliBriefManifest`] scoping `CliPortGate`

mod generate;
mod manifest;
mod markdown;

pub use generate::{
    CLI_ENV_PRECEDENCE, CliBriefOptions, CliBriefResult, CliEnvBinding, CliExcerptStatus,
    CliPortBrief, CliSourceExcerpt, generate, run,
};
pub use manifest::{
    CLI_BRIEF_VERSION, CliBriefEntry, CliBriefError, CliBriefManifest, command_slug,
};
pub use markdown::{CliBriefBundle, render_index_markdown};

#[cfg(test)]
mod tests;
