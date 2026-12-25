//! When a signed bundle is accepted (issue #146).
//!
//! Mirrors `formal/NascaProofs/BundleTrust.lean`. Cryptography, the canonical
//! bytes that are signed, walking the directory and reading key files stay in
//! [`crate::signing`].

use std::collections::BTreeMap;

/// Everything in a manifest that is signed: all of it but the signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body<N, D, R> {
    /// Digest of every other file of the bundle, by name.
    pub files: BTreeMap<N, D>,
    /// The rest of the manifest.
    pub rest: R,
}

/// A manifest's signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature<I, S> {
    /// Id of the key that made it.
    pub key_id: I,
    /// The signature itself.
    pub value: S,
}

/// One entry of the consumer's trusted-key file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKey<I, K> {
    /// Key id.
    pub id: I,
    /// Public key.
    pub key: K,
}

/// The judgement of a bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict<N, I> {
    /// The manifest has no signature.
    Unsigned,
    /// No single trusted key has this id.
    UnknownKey(I),
    /// The signature is not valid under the trusted key.
    BadSignature(I),
    /// The manifest is authentic, but the directory is not what it lists.
    Contents {
        /// Key that signed the manifest.
        key_id: I,
        /// Listed files that are missing or have other contents.
        mismatched: Vec<N>,
        /// Files that the manifest does not list.
        extra: Vec<N>,
    },
    /// Signed by a trusted key, and complete.
    Accepted(I),
}

/// Listed files that the directory lacks, or holds with other contents.
#[must_use]
pub fn mismatched<N: Ord + Clone, D: PartialEq>(
    listed: &BTreeMap<N, D>,
    directory: &BTreeMap<N, D>,
) -> Vec<N> {
    listed
        .iter()
        .filter(|(name, digest)| directory.get(name) != Some(digest))
        .map(|(name, _)| name.clone())
        .collect()
}

/// Files in the directory that the manifest does not list.
#[must_use]
pub fn extra<N: Ord + Clone, D>(listed: &BTreeMap<N, D>, directory: &BTreeMap<N, D>) -> Vec<N> {
    directory
        .keys()
        .filter(|name| !listed.contains_key(name))
        .cloned()
        .collect()
}

/// The trusted key with an id; `None` when no entry has it, or several do.
fn trusted_key<'a, I: PartialEq, K>(trusted: &'a [TrustedKey<I, K>], id: &I) -> Option<&'a K> {
    let mut found = trusted.iter().filter(|entry| entry.id == *id);
    let first = found.next()?;
    found.next().is_none().then_some(&first.key)
}

/// Judge a bundle. The signature comes first, so nothing is said about the
/// contents on the word of an unauthenticated manifest.
#[must_use]
pub fn judge<N: Ord + Clone, D: PartialEq, R, I: PartialEq + Clone, K, S>(
    valid: impl Fn(&K, &Body<N, D, R>, &S) -> bool,
    trusted: &[TrustedKey<I, K>],
    body: &Body<N, D, R>,
    signature: Option<&Signature<I, S>>,
    directory: &BTreeMap<N, D>,
) -> Verdict<N, I> {
    let Some(signature) = signature else {
        return Verdict::Unsigned;
    };
    let key_id = signature.key_id.clone();
    let Some(key) = trusted_key(trusted, &key_id) else {
        return Verdict::UnknownKey(key_id);
    };
    if !valid(key, body, &signature.value) {
        return Verdict::BadSignature(key_id);
    }
    let mismatched = mismatched(&body.files, directory);
    let extra = extra(&body.files, directory);
    if mismatched.is_empty() && extra.is_empty() {
        Verdict::Accepted(key_id)
    } else {
        Verdict::Contents {
            key_id,
            mismatched,
            extra,
        }
    }
}

/// Exit code of a verdict: only an accepted bundle is `0`.
#[must_use]
pub const fn exit_code<N, I>(verdict: &Verdict<N, I>) -> i32 {
    match verdict {
        Verdict::Accepted(_) => 0,
        _ => 1,
    }
}
