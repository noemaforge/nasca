//! Differential oracle replay for `formal/oracle/*.json`.
//!
//! Run via `cargo test --lib formal_oracle`.
//!
//! The committed oracle JSON files are embedded at compile time with
//! `include_str!`, so the tests never read the filesystem at runtime and do not
//! depend on the current working directory. This module contains test-only
//! code; the runtime core stays free of I/O and external dependencies.

#[cfg(test)]
mod tests;
