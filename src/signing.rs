//! Signed bundle manifests (issue #146).
//!
//! The manifest of a bundle (`nasca export`, `nasca port brief`) lists the
//! SHA-256 of every other file. It can carry an ed25519 signature over its own
//! canonical bytes: the manifest exactly as written, without the `signature`
//! member. `nasca verify --bundle` checks both with the consumer's trusted
//! keys. The decisions are in [`crate::core::bundle_trust`].

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signer as _, SigningKey, VerifyingKey};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::brief::BriefManifest;
use crate::core::bundle_trust::{Body, Signature, TrustedKey, Verdict, exit_code, judge};
use crate::export::BundleManifest;
use crate::io::sha256::sha256_hex;

/// Default trusted-key file, at the root of the consuming repository.
pub const TRUSTED_KEYS_FILENAME: &str = "nasca-keys.toml";

const MANIFEST_FILENAME: &str = "manifest.json";
const ALGORITHM: &str = "ed25519";

/// The `signature` member of a manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestSignature {
    /// Always `ed25519`.
    pub algorithm: String,
    /// Id of the signing key, computed from its public key.
    pub key_id: String,
    /// The signature, in hexadecimal.
    pub value: String,
}

/// A manifest that lists its bundle's files and can be signed.
pub trait SignedManifest: Clone + Serialize + DeserializeOwned {
    /// Bundle kind in reports.
    const KIND: &'static str;
    /// Digest of every other file, by path.
    fn files_mut(&mut self) -> &mut BTreeMap<String, String>;
    /// The signature member.
    fn signature_mut(&mut self) -> &mut Option<ManifestSignature>;
    /// Repository name and source commit, for reports.
    fn origin(&self) -> (Option<String>, Option<String>);
}

impl SignedManifest for BundleManifest {
    const KIND: &'static str = "contract";
    fn files_mut(&mut self) -> &mut BTreeMap<String, String> {
        &mut self.files
    }
    fn signature_mut(&mut self) -> &mut Option<ManifestSignature> {
        &mut self.signature
    }
    fn origin(&self) -> (Option<String>, Option<String>) {
        (self.repo.clone(), self.commit.clone())
    }
}

impl SignedManifest for BriefManifest {
    const KIND: &'static str = "portBrief";
    fn files_mut(&mut self) -> &mut BTreeMap<String, String> {
        &mut self.files
    }
    fn signature_mut(&mut self) -> &mut Option<ManifestSignature> {
        &mut self.signature
    }
    fn origin(&self) -> (Option<String>, Option<String>) {
        let commit = Some(self.commit.clone()).filter(|commit| !commit.is_empty());
        (None, commit)
    }
}

/// The bytes of `manifest.json`: two-space JSON, members in declaration order,
/// and a final newline.
#[must_use]
pub fn manifest_json<M: Serialize>(manifest: &M) -> String {
    let mut json = serde_json::to_string_pretty(manifest).unwrap_or_else(|_| "null".to_owned());
    json.push('\n');
    json
}

/// The bytes that are signed: the manifest without its signature.
fn signed_bytes<M: SignedManifest>(manifest: &M) -> String {
    let mut unsigned = manifest.clone();
    *unsigned.signature_mut() = None;
    manifest_json(&unsigned)
}

/// Record the digests of a bundle's files, which drops any signature.
pub fn list_files<M: SignedManifest>(manifest: &mut M, files: &BTreeMap<String, String>) {
    *manifest.files_mut() = files
        .iter()
        .filter(|(name, _)| *name != MANIFEST_FILENAME)
        .map(|(name, contents)| (name.clone(), sha256_hex(contents.as_bytes())))
        .collect();
    *manifest.signature_mut() = None;
}

/// Sign a manifest.
pub fn sign<M: SignedManifest>(manifest: &mut M, key: &SecretKey) {
    let signature = key.0.sign(signed_bytes(manifest).as_bytes());
    *manifest.signature_mut() = Some(ManifestSignature {
        algorithm: ALGORITHM.to_owned(),
        key_id: key.id(),
        value: to_hex(&signature.to_bytes()),
    });
}

/// A failure that is not a verdict about a bundle.
#[derive(Debug)]
pub enum SigningError {
    /// A key file cannot be read, written or parsed.
    Key {
        /// The key file.
        path: PathBuf,
        /// Why.
        message: String,
    },
    /// The directory is not a bundle.
    Bundle {
        /// The offending file or directory.
        path: PathBuf,
        /// Why.
        message: String,
    },
}

impl SigningError {
    /// Stable CLI error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Key { .. } => "invalid_key",
            Self::Bundle { .. } => "invalid_bundle",
        }
    }
}

impl fmt::Display for SigningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, path, message) = match self {
            Self::Key { path, message } => ("key file", path, message),
            Self::Bundle { path, message } => ("bundle", path, message),
        };
        write!(
            f,
            "{what} {}: {message}",
            printable(&path.display().to_string())
        )
    }
}

impl std::error::Error for SigningError {}

/// Text from a repository, bundle or lockfile with control, direction and
/// invisible characters escaped, so that it cannot rewrite the lines around it
/// or hide text in them.
pub(crate) fn printable(text: &str) -> String {
    text.chars()
        .map(|c| {
            let hidden = matches!(
                c,
                '\u{ad}'
                    | '\u{61c}'
                    | '\u{180e}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}'
                    | '\u{feff}'
                    | '\u{e0000}'..='\u{e007f}'
            );
            if c.is_control() || hidden {
                c.escape_unicode().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// A signing key. Its file holds the 32-byte seed in hexadecimal.
pub struct SecretKey(SigningKey);

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretKey({})", self.id())
    }
}

impl SecretKey {
    /// Read a key file.
    ///
    /// # Errors
    ///
    /// [`SigningError::Key`] when it is unreadable or not a key.
    pub fn read(path: &Path) -> Result<Self, SigningError> {
        let error = |message: String| SigningError::Key {
            path: path.to_path_buf(),
            message,
        };
        let text = fs::read_to_string(path).map_err(|err| error(err.to_string()))?;
        let seed = from_hex::<32>(text.trim())
            .ok_or_else(|| error("expected 64 hexadecimal digits".to_owned()))?;
        Ok(Self(SigningKey::from_bytes(&seed)))
    }

    /// Make a key from the system's random source and write it to a new file
    /// that only its owner can read.
    ///
    /// # Errors
    ///
    /// [`SigningError::Key`]; an existing file is never replaced.
    pub fn generate(path: &Path) -> Result<Self, SigningError> {
        let error = |message: String| SigningError::Key {
            path: path.to_path_buf(),
            message,
        };
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|err| error(err.to_string()))?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        options
            .open(path)
            .and_then(|mut file| writeln!(file, "{}", to_hex(&seed)))
            .map_err(|err| error(err.to_string()))?;
        Ok(Self(SigningKey::from_bytes(&seed)))
    }

    /// The public key in hexadecimal.
    #[must_use]
    pub fn public_key(&self) -> String {
        to_hex(self.0.verifying_key().as_bytes())
    }

    /// The key id.
    #[must_use]
    pub fn id(&self) -> String {
        key_id(&self.0.verifying_key())
    }
}

/// The id of a key: the start of the SHA-256 of its public key.
fn key_id(key: &VerifyingKey) -> String {
    format!("{ALGORITHM}:{}", &sha256_hex(key.as_bytes())[..16])
}

fn is_key_id(text: &str) -> bool {
    text.strip_prefix(ALGORITHM)
        .and_then(|rest| rest.strip_prefix(':'))
        .is_some_and(|digits| from_hex::<8>(digits).is_some())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyFile {
    #[serde(default)]
    key: Vec<KeyEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyEntry {
    public_key: String,
    #[serde(default, rename = "comment")]
    _comment: Option<String>,
}

/// Read a trusted-key file.
///
/// # Errors
///
/// [`SigningError::Key`] when it is unreadable, malformed, empty, or lists a
/// key twice.
fn read_trusted(path: &Path) -> Result<Vec<TrustedKey<String, VerifyingKey>>, SigningError> {
    let error = |message: String| SigningError::Key {
        path: path.to_path_buf(),
        message,
    };
    let text = fs::read_to_string(path).map_err(|err| error(err.to_string()))?;
    let file: KeyFile = toml::from_str(&text).map_err(|err| error(err.to_string()))?;
    let mut trusted: Vec<TrustedKey<String, VerifyingKey>> = Vec::new();
    for entry in file.key {
        let key = from_hex::<32>(&entry.public_key)
            .and_then(|bytes| VerifyingKey::from_bytes(&bytes).ok())
            .filter(|key| !key.is_weak())
            .ok_or_else(|| error(format!("{:?} is not a public key", entry.public_key)))?;
        let id = key_id(&key);
        if trusted.iter().any(|known| known.id == id) {
            return Err(error(format!("{id} is listed twice")));
        }
        trusted.push(TrustedKey { id, key });
    }
    if trusted.is_empty() {
        return Err(error("it lists no keys".to_owned()));
    }
    Ok(trusted)
}

/// Result of `nasca verify --bundle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BundleReport {
    /// Bundle directory.
    pub bundle: PathBuf,
    /// `contract` (`nasca export`) or `portBrief` (`nasca port brief`).
    pub kind: &'static str,
    /// `accepted`, `unsigned`, `unknownKey`, `badSignature` or `contents`.
    pub verdict: &'static str,
    /// The key id that the manifest names.
    pub key_id: Option<String>,
    /// Repository in the manifest. Null unless its signature is valid.
    pub repo: Option<String>,
    /// Source commit in the manifest. Null unless its signature is valid.
    pub commit: Option<String>,
    /// Listed files that are missing or changed.
    pub mismatched: Vec<String>,
    /// Files that the manifest does not list.
    pub extra: Vec<String>,
    /// `0` when accepted, else `1`.
    pub exit_code: i32,
}

impl BundleReport {
    /// Human-readable lines.
    #[must_use]
    pub fn render(&self) -> String {
        let key = self.key_id.as_deref().unwrap_or("");
        let mut out = format!("bundle: {}\n", self.kind);
        out.push_str(&match self.verdict {
            "accepted" => format!("accepted: signed by {key}\n"),
            "unsigned" => "refused: the manifest is not signed\n".to_owned(),
            "unknownKey" => format!("refused: {key} is not a trusted key\n"),
            "badSignature" => format!("refused: the signature of {key} does not verify\n"),
            _ => format!("refused: the files are not the ones {key} signed\n"),
        });
        for (label, files) in [
            ("changed or missing", &self.mismatched),
            ("extra", &self.extra),
        ] {
            for file in files {
                out.push_str(&format!("  {label}: {file:?}\n"));
            }
        }
        for (label, value) in [("repository", &self.repo), ("commit", &self.commit)] {
            if let Some(value) = value {
                out.push_str(&format!("{label}: {}\n", printable(value)));
            }
        }
        out
    }
}

/// Check a bundle directory against a trusted-key file.
///
/// # Errors
///
/// [`SigningError`] when the keys or the manifest cannot be read, or the keys
/// are part of the bundle. A bundle that is not trusted is a report, not an
/// error.
pub fn verify_bundle(dir: &Path, trusted_keys: &Path) -> Result<BundleReport, SigningError> {
    let trusted = read_trusted(trusted_keys)?;
    // Keys that arrive with a bundle say nothing about it.
    let resolve = |path: &Path| {
        fs::canonicalize(path).map_err(|err| SigningError::Bundle {
            path: path.to_path_buf(),
            message: err.to_string(),
        })
    };
    if resolve(trusted_keys)?.starts_with(resolve(dir)?) {
        return Err(SigningError::Key {
            path: trusted_keys.to_path_buf(),
            message: "it is inside the bundle; use your own copy of the trusted keys".to_owned(),
        });
    }
    let path = dir.join(MANIFEST_FILENAME);
    let error = |message: String| SigningError::Bundle {
        path: path.clone(),
        message,
    };
    let is_file = fs::symlink_metadata(&path)
        .map_err(|err| error(err.to_string()))?
        .is_file();
    if !is_file {
        return Err(error("not a regular file".to_owned()));
    }
    let text = fs::read_to_string(&path).map_err(|err| error(err.to_string()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|err| error(err.to_string()))?;
    if value.get("brief_version").is_some() {
        verify::<BriefManifest>(dir, &path, &text, &trusted)
    } else {
        verify::<BundleManifest>(dir, &path, &text, &trusted)
    }
}

fn verify<M: SignedManifest>(
    dir: &Path,
    path: &Path,
    text: &str,
    trusted: &[TrustedKey<String, VerifyingKey>],
) -> Result<BundleReport, SigningError> {
    let error = |message: String| SigningError::Bundle {
        path: path.to_path_buf(),
        message: printable(&message),
    };
    let mut manifest: M = serde_json::from_str(text).map_err(|err| error(err.to_string()))?;
    // The signature covers what was parsed, so the file must hold nothing else:
    // no unknown or repeated member, and no other spelling.
    if manifest_json(&manifest) != text {
        return Err(error(
            "not in the form Nasca writes; it was edited, or written by a newer version".to_owned(),
        ));
    }
    if let Some(signature) = manifest.signature_mut()
        && !is_key_id(&signature.key_id)
    {
        return Err(error(format!("{:?} is not a key id", signature.key_id)));
    }
    let body = Body {
        files: manifest.files_mut().clone(),
        rest: signed_bytes(&manifest),
    };
    let origin = manifest.origin();
    let signature = manifest
        .signature_mut()
        .as_ref()
        .map(|signature| Signature {
            key_id: signature.key_id.clone(),
            value: signature.clone(),
        });
    let directory = read_directory(dir)?;
    let verdict = judge(
        |key: &VerifyingKey, body: &Body<String, String, String>, signature: &ManifestSignature| {
            signature.algorithm == ALGORITHM
                && from_hex::<64>(&signature.value).is_some_and(|bytes| {
                    let value = ed25519_dalek::Signature::from_bytes(&bytes);
                    key.verify_strict(body.rest.as_bytes(), &value).is_ok()
                })
        },
        trusted,
        &body,
        signature.as_ref(),
        &directory,
    );
    let exit_code = exit_code(&verdict);
    let mut report = BundleReport {
        bundle: dir.to_path_buf(),
        kind: M::KIND,
        verdict: "unsigned",
        key_id: signature.map(|signature| signature.key_id),
        repo: None,
        commit: None,
        mismatched: Vec::new(),
        extra: Vec::new(),
        exit_code,
    };
    match verdict {
        Verdict::Unsigned => {}
        Verdict::UnknownKey(_) => report.verdict = "unknownKey",
        Verdict::BadSignature(_) => report.verdict = "badSignature",
        Verdict::Contents {
            mismatched, extra, ..
        } => {
            report.verdict = "contents";
            report.mismatched = mismatched;
            report.extra = extra;
            (report.repo, report.commit) = origin;
        }
        Verdict::Accepted(_) => {
            report.verdict = "accepted";
            (report.repo, report.commit) = origin;
        }
    }
    Ok(report)
}

/// The digest of every file below `dir`, by `/`-separated path, except the
/// manifest itself. Anything but files and directories is refused.
pub(crate) fn read_directory(dir: &Path) -> Result<BTreeMap<String, String>, SigningError> {
    let mut files = BTreeMap::new();
    let mut pending = vec![(dir.to_path_buf(), String::new())];
    while let Some((directory, prefix)) = pending.pop() {
        let error = |path: &Path, message: String| SigningError::Bundle {
            path: path.to_path_buf(),
            message,
        };
        let entries = fs::read_dir(&directory).map_err(|err| error(&directory, err.to_string()))?;
        for entry in entries {
            let entry = entry.map_err(|err| error(&directory, err.to_string()))?;
            let path = entry.path();
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| error(&path, "the name is not valid UTF-8".to_owned()))?;
            let name = format!("{prefix}{name}");
            let kind = entry
                .file_type()
                .map_err(|err| error(&path, err.to_string()))?;
            if kind.is_dir() {
                pending.push((path, format!("{name}/")));
            } else if !kind.is_file() {
                return Err(error(&path, "not a regular file".to_owned()));
            } else if name != MANIFEST_FILENAME {
                let bytes = fs::read(&path).map_err(|err| error(&path, err.to_string()))?;
                files.insert(name, sha256_hex(&bytes));
            }
        }
    }
    Ok(files)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Exactly `N` bytes of lowercase hexadecimal, so a value has one spelling.
pub(crate) fn from_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digits = text.as_bytes();
    if digits.len() != 2 * N
        || !digits
            .iter()
            .all(|digit| matches!(digit, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let mut bytes = [0u8; N];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(bytes)
}
