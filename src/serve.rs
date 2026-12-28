//! `nasca serve`: call the operations of a contract through MCP (issue #150).
//!
//! [`crate::core::serve`] decides which operations are offered and what a call
//! leads to, and [`crate::core::fence`] whether its request may be sent. This
//! module reads the contract, describes the arguments of each operation, and makes
//! the request. `crate::mcp::serve` is the MCP side.
//!
//! Arguments cannot change the method, the origin or the path template of an
//! operation: a path argument is one encoded segment, only parameters of the
//! contract are taken, none sets the host, the framing, the credentials or another
//! method, and redirects are not followed.
//!
//! Prose of the contract (summaries and descriptions) is not shown, as in
//! [`crate::context`]: an agent could take it for instructions.

mod api;
mod contract;
mod endpoint;
mod types;

pub use api::Api;
pub use types::{Answer, CallError, ServeError, ServeOptions, ServeSource, ToolText};
pub use types::{DEFAULT_BASE_URL, DEFAULT_TOOL_THRESHOLD, TOKEN_VARIABLE};
