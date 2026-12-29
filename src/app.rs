//! Shared service layer backing both the CLI and the stdio MCP server.
//!
//! # Task payloads
//!
//! Discovery enqueues Phase 1.5 schema tasks before Phase 2 route tasks. The
//! `tasks` table preserves insertion order (`rowid`) and `Store::claim_batch`
//! orders by `rowid`; writing schema tasks first means an unfiltered claim
//! sees schema tasks before route tasks, and `next` can additionally claim
//! with `Some(TaskKind::Schema)` before falling back to
//! `Some(TaskKind::Route)` for strict kind priority.
//!
//! Each task's `payload_json` is a typed [`TaskPayload`] carrying
//! self-contained source spans (file, line range, snippet), handler/route
//! citation context, nearby struct/schema spans, and the verified `$ref`
//! schema index. [`build_claim_payload`] turns a claimed [`Task`] into the
//! uniform [`ClaimPayload`] returned by `next`.

mod assemble;
mod assemble_io;
mod assemble_plan;
mod check;
pub mod cli_register;
mod dependencies;
mod discover;
mod error;
mod payload_types;
mod probe;
mod probe_evidence;
mod proposals;
mod prune;
mod refresh;
mod refresh_plan;
mod report;
mod reverify;
mod task_builders;
mod tasks;
mod types;
mod workspace;

pub use crate::adapters::{DiscoverOptions, SchemaSelection};
pub use crate::completeness::{
    CompletenessReport, CompletenessRow, CompletenessStatus, CompletenessTally,
};
pub use crate::io::vimanam::{HygieneFinding, VimanamOptions};
pub use crate::semantic_checks::{
    Confidence, DeriveShape, FINDING_NULLABILITY_MISMATCH, FINDING_RENAME_MISMATCH,
    FINDING_REQUEST_RESPONSE_SWAP, FINDING_STATUS_CODE_MISMATCH, SemanticCheckKind,
    SemanticFinding, SemanticFindingReport,
};
pub use crate::type_mismatch::{
    FINDING_TYPE_MISMATCH, TypeMismatch, TypeMismatchReport, derive_type_mismatches,
};
pub use assemble::{
    AssembleCounts, AssembleOptions, AssembleResult, DropSummary, EVIDENCE_FILENAME,
    FragmentEvidence, KeptElementRecord, OPENAPI_FILENAME, ObservedReset, REASON_DEPENDENCY_STALE,
    StaleCitation, VerifiedContract, VerifyResult,
};
pub use assemble_io::{DEFAULT_API_VERSION, DEFAULT_OPENAPI_TITLE};
pub use error::AppError;
pub use payload_types::{
    CLAIM_PRIORITY_KINDS, NASCA_VERSION, PayloadError, RequeuePayload, RouteTaskInput,
    RouteTaskPayload, SchemaIndexEntry, SchemaTaskInput, SchemaTaskPayload, SourceSpan,
    TaskSourceSpans,
};
pub use probe::{
    NegativeCounts, ProbeAppResult, ProbeOptions, ProbePlanOptions, ProbePlanResult,
    ProbePlanSource,
};
pub(crate) use refresh::resolve_git_commit;
pub use refresh::{
    REASON_DEPENDENCY_CHANGED, REASON_REMOVED_SINCE, REASON_SOURCE_CHANGED, RefreshOptions,
    RefreshSummary,
};
pub(crate) use report::task_requeue_reason;
pub use task_builders::{
    ClaimPayload, TaskPayload, build_claim_payload, build_claim_payload_with_schema_index,
    build_route_task, build_route_tasks, build_schema_task, build_schema_tasks,
    enqueue_discovery_tasks, schema_index_from_verified_fragments, verified_fragment_from_draft,
    verified_fragment_from_draft_with_provenance,
};
pub use tasks::{RenewResult, SubmitResult};
pub use types::{
    CheckResult, CheckStatus, DependencyStats, DiscoverSummary, DropRate, EvidenceMix,
    HygieneStats, NextBatch, ProbeRunReport, ProbeStats, Rate, RegisterRouteInput,
    RegisterRouteResult, Report, RouteCoverage, SchemaCoverage, TaskCounts,
};
pub(crate) use workspace::git_command;
pub use workspace::{App, GitExcludeStatus, InitOutcome, exclude_workspace_from_git};

#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use std::fs;
#[cfg(test)]
use std::path::{Path, PathBuf};

#[cfg(test)]
use crate::adapters::{AdapterProperty, SecurityHint};
#[cfg(test)]
use crate::core::citation::DropReason;
#[cfg(test)]
use crate::core::dependency::DependencyStatus;
#[cfg(test)]
use crate::core::discovery::{DiscoverySource, Method, Transport};
#[cfg(test)]
use crate::core::evidence::{ElementKind, Evidence};
#[cfg(test)]
use crate::core::fragment::{
    Citation, DraftFragment, FragmentError, FragmentKind, ParameterLocation, RouteFragment,
    SchemaFragment, SourceKind,
};
#[cfg(test)]
use crate::io::pointer::{append_token, route_fragment_pointer, route_pointer, schema_pointer};
#[cfg(test)]
use crate::io::probe_runner::{BaseUrlPolicy, EvidenceUpdate};
#[cfg(test)]
use crate::io::store::{
    CapturedExample, DEFAULT_LEASE_TTL_SECS, Store, StoreError, Task, TaskKind, TaskStatus,
    VerifiedFragment, format_timestamp, unix_now,
};

#[cfg(test)]
use assemble_io::{OutputSnapshot, OutputSnapshotEntry, commit_assembled_outputs};
#[cfg(test)]
use assemble_plan::{
    ApplyAssemblyOutcome, apply_assembly_plan_tx, normalize_stored_route, plan_assembly,
};
#[cfg(test)]
use check::raw_route_identities;
#[cfg(test)]
use dependencies::{anchor_identifier_from_pointer, derive_dependencies};
#[cfg(test)]
use probe_evidence::{apply_evidence_update, apply_probe_updates_tx, build_probe_fixture};
#[cfg(test)]
use workspace::{
    append_exclude_pattern, clear_after_refresh_plan_hook, exclude_file_location, git_head,
    open_exclude_file, set_after_assembly_plan_hook, set_after_refresh_plan_hook,
    set_before_init_meta_tx_hook,
};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod probe_tests;

#[cfg(test)]
mod vimanam_check_tests;

#[cfg(test)]
mod path_template_tests;
