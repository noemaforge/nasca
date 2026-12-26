//! The fence in front of every request that Nasca sends to an API (issue #150).
//!
//! Mirrors the first section of `formal/NascaProofs/Serve.lean`. An ordinary
//! probe step, a negative step and a tool of `nasca serve` are its three callers.
//! Parsing a URL stays in [`crate::io::probe_runner`].

use std::net::{Ipv4Addr, Ipv6Addr};

/// The host of a request. What a name resolves to is not looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host<'a> {
    /// A name.
    Name(&'a str),
    /// An IPv4 address.
    V4(Ipv4Addr),
    /// An IPv6 address.
    V6(Ipv6Addr),
}

/// Whether a host is this machine: `localhost`, `127.0.0.1` or `::1`.
#[must_use]
pub fn is_local(host: Host<'_>) -> bool {
    match host {
        Host::Name(name) => name.eq_ignore_ascii_case("localhost"),
        Host::V4(address) => address == Ipv4Addr::LOCALHOST,
        Host::V6(address) => address == Ipv6Addr::LOCALHOST,
    }
}

/// Who wants to send a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    /// An ordinary step of a probe plan, which a person wrote.
    Step,
    /// A step that sends invalid input.
    Negative,
    /// An agent, through a tool of `nasca serve`.
    Tool,
}

/// What a person has allowed. The default allows nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Grant {
    /// `--allow-remote`.
    pub allow_remote: bool,
    /// `--confirm-remote`.
    pub confirm_remote: bool,
    /// Methods other than `GET` for made-up input and for agents.
    pub mutations: bool,
}

/// Why a request is not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Another machine, without `--allow-remote`.
    RemoteNotAllowed,
    /// Another machine, without `--confirm-remote`.
    RemoteNotConfirmed,
    /// Not a `GET`, without the opt-in.
    Mutation,
}

/// Whether a host may be reached; `None` is yes.
#[must_use]
pub fn host_refusal(host: Host<'_>, grant: Grant) -> Option<Refusal> {
    if is_local(host) {
        None
    } else if !grant.allow_remote {
        Some(Refusal::RemoteNotAllowed)
    } else if !grant.confirm_remote {
        Some(Refusal::RemoteNotConfirmed)
    } else {
        None
    }
}

/// Whether a method, in capitals, may be used; `None` is yes.
#[must_use]
pub fn method_refusal(caller: Caller, method: &str, grant: Grant) -> Option<Refusal> {
    if caller == Caller::Step || method == "GET" || grant.mutations {
        None
    } else {
        Some(Refusal::Mutation)
    }
}

/// Whether a request may be sent; `None` is yes.
#[must_use]
pub fn fence(caller: Caller, host: Host<'_>, method: &str, grant: Grant) -> Option<Refusal> {
    host_refusal(host, grant).or_else(|| method_refusal(caller, method, grant))
}
