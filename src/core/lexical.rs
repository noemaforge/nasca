//! Comment and string rules for files without a dedicated lexer.
//!
//! Mirrors `formal/NascaProofs/Lexical.lean` rule for rule. Rust,
//! JavaScript/TypeScript, Go and Python have their own lexers in
//! `io::citation_reader`; every other file is scanned with the rules of its
//! language [`Family`], chosen from the file name ([`family_of`]).
//!
//! [`scan_text`] blanks comments, triple-quoted text and strings that span
//! lines. What the citation gate relies on, all proved in the model:
//!
//! - a comment, a triple-quoted text, a string that spans lines and a heredoc
//!   open only when their terminator occurs later in the file; otherwise the
//!   opener is ordinary code. Except in OCaml and F#, a block comment or a
//!   heredoc therefore always ends before the file does. PHP's `?>` and the
//!   whole-line sections of Ruby and Perl may run to the end;
//! - a quote is carried to the next line only where the language allows it
//!   ([`Rules::spans`], [`Rules::verbatim`], [`Rules::sigils`]);
//! - text in a string that spans lines is blank, comment markers included;
//! - a line-comment marker cuts the line even inside an ordinary string, so
//!   commented text never survives as code (fail closed).
//!
//! These rules do not make a misread token impossible. An opener that is not
//! one in the real language can still pair with a terminator below it, and
//! then hides the lines between them.
//!
//! [`string_spans`] finds the string literals left in already scanned text;
//! it uses the same quote rules and is not part of the model.

mod lexemes;
mod literals;
mod rules;
mod scanner;

pub use self::literals::{Span, string_span_at, string_spans};
pub use self::rules::{
    BlockRule, Family, Heredocs, Hole, QuoteMode, RawStyle, Rules, Sections, Triple, family_of,
    name_stem, rules_of,
};
pub use self::scanner::scan_text;

#[cfg(test)]
mod tests;
