//! Typed MCP tool wrappers over [`crate::app::App`].
//!
//! # Workspace model
//!
//! Every tool operates against the repository root configured when the server
//! starts (`nasca mcp --repo PATH`, default `.`). The server does not hold a
//! long-lived [`App`]: each call opens a fresh connection against the existing
//! `.nasca/state.db` (SQLite WAL with a busy timeout makes concurrent tool
//! calls safe, matching the CLI and parallel subagents). `nasca_init` is the
//! explicit initialization entrypoint: it calls [`App::init`] on the configured
//! root or on an optional `repo` path. `repo` must be a relative path confined
//! to the configured root (absolute paths, `..` traversal, and escaping
//! symlinks are rejected with `invalid_arguments`). Nested relative paths are
//! allowed and initialize a workspace below the configured root, but every
//! other tool always opens the configured root itself, so a nested `repo`
//! initializes a separate workspace that the other tools do not target. Every
//! other tool opens the existing workspace with [`App::open`] and returns a
//! structured `workspace_not_initialized` tool error before touching the
//! filesystem when `.nasca/state.db` does not exist yet.
//!
//! # Error results
//!
//! Tool failures never crash or tear down the server. Handlers return a
//! tool-level MCP error (`isError: true`) whose text and `structuredContent`
//! are the same structured JSON shape the CLI uses on stderr with `--json`:
//! `{"error":{"code":"<kind>","message":"<message>"}}`.

use std::fmt;
use std::path::{Path, PathBuf};

use rmcp::ErrorData;
use rmcp::handler::server::tool::IntoCallToolResult;
use rmcp::model::{CallToolResponse, CallToolResult};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::{
    App, AppError, AssembleResult, CheckResult, DiscoverSummary, NextBatch, ProbeAppResult,
    ProbeOptions, ProbePlanOptions, ProbePlanResult, RegisterRouteInput, RegisterRouteResult,
    RenewResult, Report, SubmitResult,
};
use crate::cli::commands::InitResult;
use crate::core::discovery::Transport;
use crate::core::fragment::Citation;
use crate::explain::{ExplainQuery, Explanation};
use crate::io::probe_runner::{BaseUrlPolicy, RunOptions};
use crate::io::store::{DEFAULT_LEASE_TTL_SECS, MAX_LEASE_TTL_SECS, MIN_LEASE_TTL_SECS, TaskKind};
use crate::io::vimanam::{DEFAULT_VIMANAM_BIN, VimanamOptions};
use crate::query::{
    ChangesQueryResult, CitationsQuery, CitationsResult, EvidenceQuery, EvidenceResult,
    FindOperationQuery, FindSchemaQuery, ImpactQuery, ImpactResult, MAX_QUERY_LIMIT,
    OperationSearchResult, SchemaSearchResult, UnknownsQuery, UnknownsResult, UsagesQuery,
    UsagesResult,
};

mod args_lifecycle;
mod args_query;
mod handlers_lifecycle;
mod handlers_query;
mod types;

pub use args_lifecycle::{
    AssembleArgs, DiscoverArgs, DiscoverSchemas, InitArgs, NextArgs, NextKind, RefreshArgs,
    RegisterRouteArgs, RenewArgs, SubmitArgs, TransportArg,
};
pub use args_query::{
    ChangesArgs, CheckArgs, CitationsArgs, EvidenceArgs, ExplainArgs, FindOperationArgs,
    FindSchemaArgs, ImpactArgs, ProbeArgs, ReportArgs, ServerPolicy, UnknownsArgs, UsagesArgs,
};
pub use handlers_lifecycle::{
    ProbeToolResult, run_assemble, run_check, run_discover, run_init, run_next, run_probe,
    run_refresh, run_register_route, run_renew, run_submit,
};
pub use handlers_query::{
    run_changes, run_citations, run_evidence, run_explain, run_find_operation, run_find_schema,
    run_impact, run_report, run_unknowns, run_usages,
};
use types::*;
pub use types::{
    TOOL_ASSEMBLE, TOOL_CHANGES, TOOL_CHECK, TOOL_CITATIONS, TOOL_DISCOVER, TOOL_EVIDENCE,
    TOOL_EXPLAIN, TOOL_FIND_OPERATION, TOOL_FIND_SCHEMA, TOOL_IMPACT, TOOL_INIT, TOOL_NAMES,
    TOOL_NEXT, TOOL_PROBE, TOOL_REFRESH, TOOL_REGISTER_ROUTE, TOOL_RENEW, TOOL_REPORT, TOOL_SUBMIT,
    TOOL_UNKNOWNS, TOOL_USAGES, ToolError, app_error_code, success_result,
};

#[cfg(test)]
mod tests;
