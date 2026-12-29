//! Pure core models, rule-for-rule mirrors of `formal/NascaProofs/`.
//!
//! Everything in this module is pure decision logic: zero I/O, zero HTTP, zero
//! filesystem access. One documented dependency exception: `fingerprint` and
//! `cli_contract` import pure, dependency-free JSON-pointer spelling/escaping
//! and in-memory SHA-256 helpers from `crate::io::{pointer, sha256}`; those
//! helpers perform no I/O and are not part of the I/O layer's runtime behavior.

pub mod brief;
pub mod bundle;
pub mod bundle_trust;
pub mod citation;
pub mod claim_scan;
pub mod cli_anchor;
pub mod cli_contract;
pub mod constraint;
pub mod context;
pub mod dependency;
pub mod discovery;
pub mod evidence;
pub mod fence;
pub mod file_contract;
pub mod fingerprint;
pub mod formal_oracle;
pub mod fragment;
pub mod gap_summary;
pub mod lexical;
pub mod lock;
pub mod merge;
pub mod param_key;
pub mod param_source;
pub mod path_template;
pub mod port_gate;
pub mod portable_regex;
pub mod probe;
pub mod probe_replay;
pub mod repo_scope;
pub mod route_anchor;
pub mod schema_inline;
pub mod schema_places;
pub mod security;
pub mod serve;
pub mod sqlite_contract;
pub mod sse_contract;
pub mod value_source;
