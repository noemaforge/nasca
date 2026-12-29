//! Nasca: draw the lines on the ground; Vimanam flies over them.
//!
//! Library crate backing the `nasca` binary. The module tree mirrors the
//! three-layer architecture:
//!
//! - [`core`]: pure, rule-for-rule mirrors of the Lean models in `formal/`
//! - [`accuracy`]: pure scoring of an assembled contract against a
//!   hand-written expected contract (ground-truth benchmarks)
//! - [`adapters`]: framework-specific static discovery
//! - [`io`]: storage, citation checks, OpenAPI emission, probing, Vimanam CLI
//! - [`app`]: shared service layer over `.nasca/state.db`
//! - [`policy`]: policy thresholds, stable violation reasons, and baselines
//! - [`doctor`]: read-only repository and integration readiness checks
//! - [`cli`] and [`mcp`]: co-equal interfaces over [`app::App`]

pub mod accuracy;
pub mod adapters;
pub mod app;
pub mod brief;
pub mod changes;
pub mod citations;
pub mod cli;
pub mod cli_adapters;
pub mod cli_brief;
pub mod cli_probe;
pub mod completeness;
pub mod context;
pub mod core;
pub use crate::core::fingerprint;
pub mod demo;
pub mod doctor;
pub mod examples;
pub mod explain;
pub mod explorer;
pub mod export;
pub mod io;
pub mod lock;
pub mod mcp;
pub mod path_parameters;
pub mod policy;
pub mod port_probe;
pub mod query;
pub mod sarif;
pub mod security_review;
pub mod semantic_checks;
pub mod serve;
pub mod signing;
pub mod standalone;
pub mod type_mismatch;
pub mod verify_citations;
