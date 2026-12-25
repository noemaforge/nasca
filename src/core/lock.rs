//! When a contract still matches its lockfile (issue #146).
//!
//! Mirrors `formal/NascaProofs/Lock.lean`. Hashing, parsing the lockfile and
//! reading the pinned files stay in [`crate::lock`].

use crate::core::port_gate::{PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PORT_EXIT_SKEW};

/// What a lockfile records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock<D> {
    /// Digest of the contract.
    pub spec: D,
    /// Digest of the evidence sidecar without its provenance.
    pub evidence: D,
    /// Fingerprint version of the Nasca that wrote the lock.
    pub fingerprint_version: u32,
    /// Provenance, never compared.
    pub commit: Option<D>,
    /// Provenance, never compared.
    pub nasca_version: D,
}

/// The files being checked. `None` is a file that is missing or unreadable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Working<D> {
    /// Digest of the contract.
    pub spec: Option<D>,
    /// Digest of the evidence sidecar without its provenance.
    pub evidence: Option<D>,
    /// Fingerprint version of the running Nasca.
    pub fingerprint_version: u32,
}

/// The lockfile as found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockState<D> {
    /// There is no lockfile.
    Absent,
    /// Unreadable, malformed, or of an unknown format version.
    Invalid,
    /// A usable lockfile.
    Present(Lock<D>),
}

/// One thing that differs from the lockfile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drift {
    /// The running Nasca uses another fingerprint version.
    FingerprintVersion,
    /// The evidence sidecar differs.
    Evidence,
    /// The contract differs.
    Spec,
}

/// Result of comparing the working files with the lockfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// There is no lockfile, and none was demanded.
    NotLocked,
    /// Everything is as pinned.
    Matched,
    /// There is no lockfile, and `--locked` demanded one.
    MissingLock,
    /// The lockfile cannot be used.
    InvalidLock,
    /// What differs, in order of failure priority. Never empty.
    Drifted(Vec<Drift>),
}

/// The lock over the working files; `None` when one is missing.
#[must_use]
pub fn write_lock<D: Clone>(
    working: &Working<D>,
    commit: Option<D>,
    nasca_version: D,
) -> Option<Lock<D>> {
    Some(Lock {
        spec: working.spec.clone()?,
        evidence: working.evidence.clone()?,
        fingerprint_version: working.fingerprint_version,
        commit,
        nasca_version,
    })
}

/// Everything that differs, in order of failure priority.
#[must_use]
pub fn drifts<D: PartialEq>(lock: &Lock<D>, working: &Working<D>) -> Vec<Drift> {
    let mut drifts = Vec::new();
    if working.fingerprint_version != lock.fingerprint_version {
        drifts.push(Drift::FingerprintVersion);
    }
    if working.evidence.as_ref() != Some(&lock.evidence) {
        drifts.push(Drift::Evidence);
    }
    if working.spec.as_ref() != Some(&lock.spec) {
        drifts.push(Drift::Spec);
    }
    drifts
}

/// Compare the working files with the lockfile. `required` is `--locked`.
#[must_use]
pub fn check_lock<D: PartialEq>(
    required: bool,
    state: &LockState<D>,
    working: &Working<D>,
) -> Outcome {
    match state {
        LockState::Absent if required => Outcome::MissingLock,
        LockState::Absent => Outcome::NotLocked,
        LockState::Invalid => Outcome::InvalidLock,
        LockState::Present(lock) => {
            let drifts = drifts(lock, working);
            if drifts.is_empty() {
                Outcome::Matched
            } else {
                Outcome::Drifted(drifts)
            }
        }
    }
}

/// Exit code of an outcome: the port gate's codes for a drift, and `1` when
/// the lockfile itself is the problem.
#[must_use]
pub fn exit_code(outcome: &Outcome) -> i32 {
    match outcome {
        Outcome::NotLocked | Outcome::Matched => 0,
        Outcome::MissingLock | Outcome::InvalidLock => 1,
        Outcome::Drifted(drifts) => match drifts.first() {
            Some(Drift::Spec) => PORT_EXIT_DRIFT,
            Some(Drift::Evidence) => PORT_EXIT_EVIDENCE_MISSING,
            Some(Drift::FingerprintVersion) => PORT_EXIT_SKEW,
            None => 1,
        },
    }
}

/// Exit code of a command that has its own result and a lock result.
#[must_use]
pub fn combined_exit(own: i32, outcome: &Outcome) -> i32 {
    match exit_code(outcome) {
        0 => own,
        code => code,
    }
}
