//! I/O boundary: storage, citation checks, OpenAPI emission, probing, and
//! the external Vimanam CLI.

pub mod bundle_dir;
pub mod citation_reader;
pub mod file_probe;
pub mod git_repo;
pub(crate) mod go_lex;
pub(crate) mod js_lex;
pub mod openapi_emit;
pub mod pointer;
pub(crate) mod probe_negative;
pub mod probe_plan;
pub mod probe_runner;
pub mod program_path;
pub mod sha256;
pub mod sqlite_probe;
pub mod sse_probe;
pub mod store;
pub mod strict_json;
pub mod vimanam;
