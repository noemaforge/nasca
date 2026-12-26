//! Which operations of a contract an agent can call (issue #150).
//!
//! Mirrors `formal/NascaProofs/Serve.lean`; its fence is in
//! [`crate::core::fence`]. Schemas, arguments, credentials, HTTP and MCP stay in
//! `crate::serve` and `crate::mcp::serve`.

use std::collections::HashSet;

use crate::core::fence::{Caller, Grant, Host, Refusal, fence, method_refusal};

/// The tool that says what is served, in either form.
pub const ABOUT_TOOL: &str = "nasca_api";

/// The tool that calls any operation.
pub const GENERIC_TOOL: &str = "call_api";

const NAME_LIMIT: usize = 64;

/// An operation of the contract. Keys are those of a bundle's operation index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    /// Its `operationId`, or `METHOD /path`.
    pub key: String,
    /// In capitals.
    pub method: String,
    /// Path template.
    pub path: String,
    /// Whether it is one request with one response.
    pub http: bool,
}

/// What an agent sees, besides [`ABOUT_TOOL`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Surface {
    /// One tool for each operation, with its name.
    Tools(Vec<(String, Operation)>),
    /// One tool that calls any of these.
    Generic(Vec<Operation>),
}

/// What a call leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome<'a> {
    /// There is no such tool or operation.
    Unknown,
    /// The fence refuses it.
    Refused(Refusal),
    /// The request of this operation may be sent.
    Sent(&'a Operation),
}

/// MCP clients take names of ASCII letters, digits, `_` and `-`.
fn legal_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_LIMIT
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// Whether a key can be the name of a tool as it is.
fn usable(key: &str) -> bool {
    legal_name(key) && ![ABOUT_TOOL, GENERIC_TOOL].contains(&key)
}

/// A name made of the method and the path: `get_users_id` for `GET /users/{id}`.
fn slug(operation: &Operation) -> String {
    let text = format!(
        "{}_{}",
        operation.method.to_ascii_lowercase(),
        operation.path
    );
    let mut name = String::new();
    let mut gap = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            if gap {
                name.push('_');
            }
            gap = false;
            name.push(c);
        } else {
            gap = true;
        }
    }
    name.truncate(56);
    name
}

/// The first of `base`, `base_2`, `base_3` and so on that is not taken.
fn free_name(taken: &HashSet<String>, base: String) -> String {
    if !taken.contains(&base) {
        return base;
    }
    (2..taken.len() + 3)
        .map(|number| format!("{base}_{number}"))
        .find(|name| !taken.contains(name))
        .unwrap_or(base)
}

/// Name the operations. One with a usable `operationId` has that name, whatever
/// the others are called.
fn named(operations: Vec<Operation>) -> Vec<(String, Operation)> {
    let mut taken: HashSet<String> = [ABOUT_TOOL, GENERIC_TOOL].map(str::to_owned).into();
    taken.extend(
        operations
            .iter()
            .filter(|operation| usable(&operation.key))
            .map(|operation| operation.key.clone()),
    );
    operations
        .into_iter()
        .map(|operation| {
            if usable(&operation.key) {
                return (operation.key.clone(), operation);
            }
            let name = free_name(&taken, slug(&operation));
            taken.insert(name.clone());
            (name, operation)
        })
        .collect()
}

fn distinct(named: &[(String, Operation)]) -> bool {
    let mut seen = HashSet::from([ABOUT_TOOL]);
    named
        .iter()
        .all(|(name, _)| legal_name(name) && seen.insert(name))
}

/// Split the operations into those that are offered and those that are not, each
/// in the order of their keys.
#[must_use]
pub fn split(grant: Grant, mut operations: Vec<Operation>) -> (Vec<Operation>, Vec<Operation>) {
    operations.sort_by(|a, b| a.key.cmp(&b.key));
    operations.into_iter().partition(|operation| {
        operation.http && method_refusal(Caller::Tool, &operation.method, grant).is_none()
    })
}

/// One tool for each of the `offered` operations, or one for all of them when they
/// are more than `threshold`.
#[must_use]
pub fn surface(threshold: usize, offered: Vec<Operation>) -> Surface {
    if offered.len() > threshold {
        return Surface::Generic(offered);
    }
    let named = named(offered);
    if distinct(&named) {
        Surface::Tools(named)
    } else {
        Surface::Generic(named.into_iter().map(|(_, operation)| operation).collect())
    }
}

/// Answer a call of `tool`. `operation` is the key that [`GENERIC_TOOL`] takes. The
/// fence is asked again, whatever the surface offers.
#[must_use]
pub fn call<'a>(
    grant: Grant,
    host: Host<'_>,
    surface: &'a Surface,
    tool: &str,
    operation: Option<&str>,
) -> Outcome<'a> {
    let found = match surface {
        Surface::Tools(named) => named
            .iter()
            .find(|(name, _)| name == tool)
            .map(|(_, operation)| operation),
        Surface::Generic(operations) if tool == GENERIC_TOOL => operations
            .iter()
            .find(|entry| Some(entry.key.as_str()) == operation),
        Surface::Generic(_) => None,
    };
    let Some(found) = found else {
        return Outcome::Unknown;
    };
    match fence(Caller::Tool, host, &found.method, grant) {
        Some(reason) => Outcome::Refused(reason),
        None => Outcome::Sent(found),
    }
}
