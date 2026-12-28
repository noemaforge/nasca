//! Route discovery identity and merge rules mirroring
//! `formal/NascaProofs/Discovery.lean`.
//!
//! This module is 100% pure: zero I/O, zero HTTP, zero filesystem access.
//! Every decision function mirrors the Lean model rule-for-rule so that the
//! differential oracle can replay `formal/oracle/Discovery.json` and compare
//! exact values.
//!
//! A canonical route key is a method and a canonical path identity. Raw path
//! strings and their normalisation are Rust's job outside this module; Lean
//! treats the canonical path as an opaque `Nat` identity and Rust mirrors that
//! with [`Path`] = `u64`. Discovery carries no evidence supplied by an adapter
//! itself: [`merge_discovered`] derives evidence from the discovery source
//! alone (`AdapterStatic` -> `Static`, `AgentRegistered` -> `Cited`) and always
//! emits [`GateStatus::Pending`].

use crate::core::evidence::Evidence;

/// HTTP method of a canonical route.
///
/// Mirrors `Method` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
    /// `PUT`.
    Put,
    /// `PATCH`.
    Patch,
    /// `DELETE`.
    Delete,
    /// `HEAD`.
    Head,
    /// `OPTIONS`.
    Options,
}

/// Canonical path identity. Raw path strings and their normalisation are
/// Rust's job; this module keeps only the canonical identity.
///
/// Mirrors `Path := Nat` in `formal/NascaProofs/Discovery.lean`.
pub type Path = u64;

/// Canonical `(Method, Path)` route identity.
///
/// Mirrors `RouteKey` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RouteKey {
    /// HTTP method of the route.
    pub method: Method,
    /// Canonical path identity.
    pub path: Path,
}

/// Where a discovered route came from.
///
/// Mirrors `DiscoverySource` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiscoverySource {
    /// Discovered deterministically by a framework adapter.
    AdapterStatic,
    /// Registered by the citation-gated `register-route` fallback.
    AgentRegistered,
}

/// How the route is served.
///
/// Mirrors `Transport` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    /// Ordinary request/response HTTP.
    Http,
    /// Server-sent events.
    Sse,
    /// WebSocket upgrade.
    Websocket,
    /// SPA/asset static fallback.
    StaticFallback,
}

/// Citation-gate status of a discovered route. Discovery only ever emits
/// `Pending`; only the citation gate may mark a route `Verified`.
///
/// Mirrors `GateStatus` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GateStatus {
    /// Not yet verified by the citation gate.
    Pending,
    /// Verified by the citation gate.
    Verified,
}

/// A route claim from an adapter or from `register-route`.
///
/// Mirrors `Candidate` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Candidate {
    /// Canonical route identity.
    pub key: RouteKey,
    /// Where the claim came from.
    pub source: DiscoverySource,
    /// How the route is served.
    pub transport: Transport,
}

/// A route after discovery merge.
///
/// Mirrors `DiscoveredRoute` in `formal/NascaProofs/Discovery.lean`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DiscoveredRoute {
    /// Canonical route identity.
    pub key: RouteKey,
    /// Where the merged claim came from.
    pub source: DiscoverySource,
    /// How the route is served.
    pub transport: Transport,
    /// Evidence grade derived from the source alone.
    pub evidence: Evidence,
    /// Citation-gate status; discovery always leaves it `Pending`.
    pub gate: GateStatus,
}

impl Method {
    /// Declaration order used only as a deterministic tie-break.
    ///
    /// Mirrors `Method.rank` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn rank(self) -> u32 {
        match self {
            Self::Get => 0,
            Self::Post => 1,
            Self::Put => 2,
            Self::Patch => 3,
            Self::Delete => 4,
            Self::Head => 5,
            Self::Options => 6,
        }
    }
}

impl RouteKey {
    /// Canonical key order: method rank first, then path identity.
    ///
    /// Mirrors `RouteKey.lt` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn lt(self, other: Self) -> bool {
        let a = self.method.rank();
        let b = other.method.rank();
        a < b || (a == b && self.path < other.path)
    }

    /// Non-strict canonical key order.
    ///
    /// Mirrors `RouteKey.le` in `formal/NascaProofs/Discovery.lean`.
    /// Comparing method ranks is equivalent to comparing methods because
    /// `Method::rank` is injective.
    #[must_use]
    pub const fn le(self, other: Self) -> bool {
        self.lt(other) || (self.method.rank() == other.method.rank() && self.path == other.path)
    }
}

impl DiscoverySource {
    /// Source precedence rank: smaller wins (`AdapterStatic` beats
    /// `AgentRegistered`).
    ///
    /// Mirrors `DiscoverySource.rank` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn rank(self) -> u32 {
        match self {
            Self::AdapterStatic => 0,
            Self::AgentRegistered => 1,
        }
    }
}

impl Transport {
    /// Transport tie-break rank; only breaks ties between same-key,
    /// same-source claims so merge is deterministic across adapters.
    ///
    /// Mirrors `Transport.rank` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn rank(self) -> u32 {
        match self {
            Self::Http => 0,
            Self::Sse => 1,
            Self::Websocket => 2,
            Self::StaticFallback => 3,
        }
    }
}

impl Candidate {
    /// Candidate preference rank within one canonical key.
    ///
    /// Mirrors `Candidate.rank` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn rank(self) -> u32 {
        self.source.rank() * 4 + self.transport.rank()
    }

    /// Convert a merged candidate into a discovered route. Discovery never
    /// marks a route gate-verified and never produces `Observed` evidence.
    ///
    /// Mirrors `Candidate.toRoute` in `formal/NascaProofs/Discovery.lean`.
    #[must_use]
    pub const fn to_route(self) -> DiscoveredRoute {
        DiscoveredRoute {
            key: self.key,
            source: self.source,
            transport: self.transport,
            evidence: source_grade(self.source),
            gate: GateStatus::Pending,
        }
    }
}

/// Choose the preferred candidate (lower rank wins; equal rank means the
/// candidates are identical when their keys match).
///
/// Mirrors `pick` in `formal/NascaProofs/Discovery.lean`.
#[must_use]
pub const fn pick(a: Candidate, b: Candidate) -> Candidate {
    if a.rank() <= b.rank() { a } else { b }
}

/// Insert a candidate into a table sorted by canonical key, replacing the
/// existing entry for the same key with the preferred candidate.
///
/// Mirrors `insertSorted` in `formal/NascaProofs/Discovery.lean`.
#[must_use]
pub fn insert_sorted(c: Candidate, table: &[Candidate]) -> Vec<Candidate> {
    let mut out = Vec::with_capacity(table.len() + 1);
    for (index, x) in table.iter().enumerate() {
        if c.key == x.key {
            out.push(pick(c, *x));
            out.extend_from_slice(&table[index + 1..]);
            return out;
        }
        if c.key.le(x.key) {
            out.push(c);
            out.extend_from_slice(&table[index..]);
            return out;
        }
        out.push(*x);
    }
    out.push(c);
    out
}

/// The evidence grade discovery attaches to a route source.
///
/// Mirrors `sourceGrade` in `formal/NascaProofs/Discovery.lean`.
#[must_use]
pub const fn source_grade(source: DiscoverySource) -> Evidence {
    match source {
        DiscoverySource::AdapterStatic => Evidence::Static,
        DiscoverySource::AgentRegistered => Evidence::Cited,
    }
}

/// Canonical candidate merge: fold insertion over the claims.
///
/// Mirrors `mergeCandidates` in `formal/NascaProofs/Discovery.lean`, which
/// folds `insertSorted` from the right over the claim list.
#[must_use]
pub fn merge_candidates(claims: &[Candidate]) -> Vec<Candidate> {
    let mut table = Vec::new();
    for claim in claims.iter().rev() {
        table = insert_sorted(*claim, &table);
    }
    table
}

/// Merge discovered route claims into one canonical route per
/// `(Method, Path)`.
///
/// Mirrors `mergeDiscovered` in `formal/NascaProofs/Discovery.lean`.
#[must_use]
pub fn merge_discovered(claims: &[Candidate]) -> Vec<DiscoveredRoute> {
    merge_candidates(claims)
        .into_iter()
        .map(Candidate::to_route)
        .collect()
}

/// Look up the merged route for a canonical key.
///
/// Mirrors `lookupRoute` in `formal/NascaProofs/Discovery.lean`.
#[must_use]
pub fn lookup_route(key: RouteKey, routes: &[DiscoveredRoute]) -> Option<DiscoveredRoute> {
    routes.iter().copied().find(|route| route.key == key)
}

#[cfg(test)]
mod tests;
