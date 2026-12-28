//! Tokens for [`crate::core::constraint`] (issues #159 and #164).
//!
//! Outside the formal model, which states what this module owes it (see
//! `formal/NascaProofs/Constraint.lean`). Three passes: [`scan`] reads the
//! comment-stripped text, [`Members`] finds the declarations of enum members,
//! and [`Lexer`] labels the numbers.

mod anchors;
mod lexer;
mod members;
mod scan;

pub use self::anchors::{Language, bound_anchors, pattern_anchors, value_anchors};
pub use self::members::serde_variant;
pub use self::scan::python_text;

#[cfg(test)]
use self::scan::*;
#[cfg(test)]
use crate::core::fragment::{Bound, EnumValue};

#[cfg(test)]
mod tests;
