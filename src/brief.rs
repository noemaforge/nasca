//! Deterministic per-operation porting briefs (issue #140).
//!
//! The workspace is re-verified through [`crate::app::App`], and the effective
//! kept-pointer-pruned fragments are emitted in memory. Brief generation never
//! reads a previously emitted `openapi.yaml` and never mutates the workspace.
//! JSON is the source of truth; Markdown is a complete projection of each
//! operation's JSON value.

mod closure;
mod generate;
mod manifest;
mod markdown;

pub use closure::operation_schema_closure;
#[cfg(test)]
use closure::raw_operation;
pub use generate::{BriefOptions, BriefResult, generate, operation_slug, run};
pub use manifest::BriefError;
pub use manifest::BriefSource;
pub use manifest::{BRIEF_VERSION, NAMING_MANDATE};
pub use manifest::{BriefManifest, ManifestOperation, RevisionPin};
pub use markdown::BriefBundle;
pub use markdown::{BriefElement, CycleMarker, OperationBrief, SharedSchemaBrief};

#[cfg(test)]
use crate::app::VerifiedContract;
#[cfg(test)]
use crate::core::fragment::Citation;
#[cfg(test)]
use crate::fingerprint::{SchemaShape, fingerprint};
#[cfg(test)]
use crate::io::openapi_emit::PointerEvidence;
#[cfg(test)]
use serde_json::Value;
#[cfg(test)]
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;
