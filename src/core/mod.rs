//! Pure core models, rule-for-rule mirrors of `formal/NascaProofs/`.
//!
//! Everything in this module is 100% pure: zero I/O, zero HTTP, zero
//! filesystem access.

pub mod brief;
pub mod citation;
pub mod dependency;
pub mod discovery;
pub mod evidence;
pub mod fingerprint;
pub mod formal_oracle;
pub mod fragment;
pub mod merge;
pub mod path_template;
pub mod port_gate;
pub mod probe;
