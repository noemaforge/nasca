//! Tokens and lookup forms for [`crate::core::param_key`] (issue #162).
//!
//! Outside the formal model, which states what this module owes it (see
//! `formal/NascaProofs/ParamKey.lean`). Three passes:
//!
//! 1. [`scan`] reads the comment-stripped text into [`Raw`] tokens;
//! 2. [`write_out_destructuring`] turns `{ max: limit } = req.query` into
//!    `limit = req.query.max`, and [`write_out_blood`] does the like for the
//!    calls and attributes of Blood's `pkg/http`;
//! 3. [`classify`] finds the binders and the ends of statements.
//!
//! [`anchors`] then builds the forms of the language, including one for each
//! variable that holds a record of parameters, and asks the model.

mod bindings;
mod classify;
mod header;
mod records;
mod scan;

pub use self::bindings::{ConstBinding, ConstRhs, ExtractedBindings, extract_const_bindings};
pub use self::classify::anchors;
pub use self::header::{
    HeaderUse, cookie_anchors, cookie_anchors_with, header_anchors, header_anchors_with,
};
pub use self::records::Syntax;
