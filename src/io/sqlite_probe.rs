//! Cross-runtime SQLite database introspection, declarative TOML probe plans,
//! and differential comparison runner (issue #221).
//!
//! Uses the already-bundled `rusqlite` crate for read-only database inspection
//! and executes configured runtime commands directly as argv arrays (never
//! through `sh -c`).

mod inspect;
mod plan;
mod runner;

pub use self::inspect::{
    SqliteInspection, SqliteLedgerConfig, SqliteQueryRows, inspect_database, query_rows,
    quote_sqlite_ident,
};
pub use self::plan::{
    SQLITE_PROBE_PLAN_VERSION, SqliteProbePlan, SqliteProbeQuery, SqliteRuntimeCommand,
    load_sqlite_probe_plan,
};
pub use self::runner::{
    CONNECTION_SCOPED_PRAGMA_NOTE, SqliteCompareOptions, SqliteCompareReport,
    SqliteCrossRuntimeLeg, SqliteProbeError, SqliteQueryResult, compare_databases,
    run_sqlite_probe_plan,
};
