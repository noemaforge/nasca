//! Read-only query views over stored workspace state (issues #130 and #144).
//!
//! These are the functions behind the agent-facing MCP query tools
//! (`nasca_find_operation`, `nasca_impact`, `nasca_unknowns`, `nasca_evidence`,
//! `nasca_changes`, `nasca_find_schema`, `nasca_usages`, and
//! `nasca_citations`). Every query except `nasca_changes` reads
//! `.nasca/state.db` only - tasks and their payloads, verified fragment drafts
//! and kept-element evidence, the append-only drops log, probe runs, and the
//! derived completeness report - and never reads source files or writes to the
//! workspace. Draft elements and `$ref` edges are restricted to pointers
//! present in kept evidence; dropped/unverified draft elements are never
//! surfaced. `nasca_changes` delegates to [`crate::changes::run`], which reads
//! committed git revisions (and, in assembly mode, assembles them in throwaway
//! worktrees) without touching the real workspace.
//!
//! Every result is bounded: list sections are truncated to the requested
//! limit and report the total count plus a `truncated` flag; nested lists such
//! as `matched_properties` are capped at [`MAX_NESTED_ITEMS`] with total and
//! truncation metadata, so an agent always knows what it did not see. Queries
//! use typed filters only (no query DSL).

mod citations;
mod common;
mod impact;
mod operations;
mod schemas;
mod unknowns;
mod usages;

pub use citations::{ChangesQueryResult, CitationsQuery, CitationsResult, citations, citations_in};
pub use common::{QueryInputs, parse_line_range};
pub use impact::{
    ImpactCitation, ImpactCounts, ImpactDependency, ImpactQuery, ImpactRequeue, ImpactResult,
    ImpactRoute, ImpactTaskRef, impact, impact_in,
};
pub use operations::{
    FindOperationQuery, OperationEvidence, OperationMatch, OperationSearchResult, find_operations,
    find_operations_in,
};
pub use schemas::{
    FindSchemaQuery, SchemaMatch, SchemaPropertyMatch, SchemaSearchResult, find_schemas,
    find_schemas_in,
};
pub use unknowns::{
    EvidenceQuery, EvidenceResult, ParkedSchema, UnknownGroup, UnknownsQuery, UnknownsResult,
    UnresolvedMount, evidence, unknowns, unknowns_in,
};
pub use usages::{OperationUsage, UsagesQuery, UsagesResult, usages, usages_in};

/// Upper bound accepted for one query section's `limit`.
pub const MAX_QUERY_LIMIT: usize = 200;

/// Maximum schema-reference nesting followed by [`usages`] before stopping,
/// matching the diff reference-walk discipline in [`crate::changes`].
pub const MAX_USAGE_DEPTH: usize = 32;

/// Maximum nested items retained per result (for example a schema's
/// `matched_properties` list) before setting the matching truncation flag.
pub const MAX_NESTED_ITEMS: usize = 200;
