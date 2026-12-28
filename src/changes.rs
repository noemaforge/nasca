//! Evidence-aware contract change report between two git revisions
//! (issue #107).
//!
//! `nasca changes --from <ref> [--to <ref>]` compares the OpenAPI contract at
//! two committed revisions and classifies every difference as **breaking**,
//! **review**, or **non-breaking**. Unlike a plain structural diff, every
//! change is joined to the Nasca evidence recorded for the affected element on
//! both sides (`evidence.json`), so a reviewer sees the grade and the
//! `file:line` citation that supported the element before, and the source
//! location that supports it now.
//!
//! # Where the two contracts come from
//!
//! - **Committed spec (`--spec PATH`):** the spec at `PATH` and its sibling
//!   `evidence.json` are read from each revision with `git show`. This is
//!   read-only, needs no workspace, and is the mode a CI job uses when the
//!   assembled contract is committed.
//! - **Workspace assembly (default):** each revision is materialized into a
//!   throwaway `git worktree` under `.scratch/`, the workspace database is
//!   copied in with a transactionally consistent SQLite `VACUUM INTO` backup,
//!   and `assemble` re-verifies the stored fragments against that revision's
//!   source tree. Fragments whose citations cannot be verified at a revision
//!   are dropped there exactly as a normal assembly would drop them, and the
//!   report records the drop/requeue counts per side.
//!
//! Only committed revisions are compared. A dirty working tree is reported as
//! a warning and never read.
//!
//! # Structural diff
//!
//! When the configured `vimanam` binary provides `diff`, its JSON change
//! records are used for the structural comparison (the same configurable
//! binary selection as `nasca check`: explicit `--vimanam`, then
//! `NASCA_VIMANAM_BIN`, then `PATH`). Vimanam is external and optional, so the
//! command always has a built-in Nasca diff to fall back to; a missing or
//! incompatible binary is a warning, never an error. Both engines operate on
//! the same two contract documents, so the evidence join is identical.
//!
//! # Evidence join
//!
//! Each change carries a canonical RFC 6901 pointer (the spelling defined in
//! [`crate::io::pointer`]). The evidence lookup tries the exact pointer, then
//! the pointer with trailing schema keywords stripped (`type`, `required`,
//! `format`, ...), so a changed property type still finds the property's
//! evidence. Nothing is invented: when no element matches, the report says so
//! by omitting the field.

mod diff;
mod evidence;
mod load;
mod port;
mod report;
mod run;
mod schema_diff;
mod types;
mod vimanam;

pub use crate::core::port_gate::{
    FingerprintSkew, PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PORT_EXIT_SKEW, PortFailureClass,
    PortGrade, exit_code_class,
};
pub use evidence::EvidenceElement;
pub use report::{Change, ChangeReport, EvidenceCitation, EvidenceRef, PortGateSummary};
pub use run::run;
pub use types::{
    ChangeProfile, ChangeSummary, ChangesError, ChangesOptions, DEFAULT_TO_REF, ENGINE_NASCA,
    ENGINE_VIMANAM, EVIDENCE_FILENAME, ReportMode, RevisionInfo, Severity, SideInfo, Sides,
};

#[cfg(test)]
use diff::{Operations, SpecView, native_diff, normalized_path};
#[cfg(test)]
use evidence::{attach_evidence, lookup_evidence, strip_schema_keywords};
#[cfg(test)]
use schema_diff::schemas_equivalent;
#[cfg(test)]
use serde_json::{Value, json};
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use vimanam::{VimanamDiffDocument, map_vimanam_changes, parse_vimanam_diff};

#[cfg(test)]
mod tests;
