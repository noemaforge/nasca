use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use crate::io::git_repo::GitRepo;

use super::git::resolve_commit;
use super::scan::span_lines;

use serde::Deserialize;

use super::types::{
    CitationClaim, CitationResult, ClaimEntry, ValidatedClaim, VerifyCitationsError,
    VerifyCitationsOptions,
};

pub(super) struct RawClaimElement {
    value: serde_json::Value,
    duplicate_field: Option<String>,
}

impl<'de> Deserialize<'de> for RawClaimElement {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct RawClaimVisitor;

        impl<'de> serde::de::Visitor<'de> for RawClaimVisitor {
            type Value = RawClaimElement;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON claim value")
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::Bool(value),
                    duplicate_field: None,
                })
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::Number(value.into()),
                    duplicate_field: None,
                })
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::Number(value.into()),
                    duplicate_field: None,
                })
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                let number = serde_json::Number::from_f64(value)
                    .ok_or_else(|| E::custom("invalid JSON number"))?;
                Ok(RawClaimElement {
                    value: serde_json::Value::Number(number),
                    duplicate_field: None,
                })
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::String(value.to_owned()),
                    duplicate_field: None,
                })
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::String(value),
                    duplicate_field: None,
                })
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::Null,
                    duplicate_field: None,
                })
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(RawClaimElement {
                    value: serde_json::Value::Null,
                    duplicate_field: None,
                })
            }

            fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                RawClaimElement::deserialize(deserializer)
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element::<serde_json::Value>()? {
                    values.push(value);
                }
                Ok(RawClaimElement {
                    value: serde_json::Value::Array(values),
                    duplicate_field: None,
                })
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut object = serde_json::Map::new();
                let mut duplicate_field = None;
                while let Some(key) = map.next_key::<String>()? {
                    let value = map.next_value::<serde_json::Value>()?;
                    if object.contains_key(&key) && duplicate_field.is_none() {
                        duplicate_field = Some(key.clone());
                    }
                    object.insert(key, value);
                }
                Ok(RawClaimElement {
                    value: serde_json::Value::Object(object),
                    duplicate_field,
                })
            }
        }

        deserializer.deserialize_any(RawClaimVisitor)
    }
}

pub(super) fn parse_raw_claim_array(
    bytes: &[u8],
    path: &Path,
) -> Result<Vec<RawClaimElement>, VerifyCitationsError> {
    let claims: Vec<RawClaimElement> = match serde_json::from_slice(bytes) {
        Ok(claims) => claims,
        Err(err) => {
            let message = match serde_json::from_slice::<serde_json::Value>(bytes) {
                Ok(value) if !value.is_array() => format!(
                    "claims JSON must be an array, found {}",
                    json_value_type(&value)
                ),
                _ => err.to_string(),
            };
            return Err(VerifyCitationsError::ParseClaims {
                path: path.to_path_buf(),
                message,
            });
        }
    };
    if claims.is_empty() {
        return Err(VerifyCitationsError::ParseClaims {
            path: path.to_path_buf(),
            message: "claims array must not be empty".to_owned(),
        });
    }
    Ok(claims)
}

fn json_value_type(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

pub(super) fn resolve_from(
    repo: &GitRepo,
    options: &VerifyCitationsOptions,
) -> Result<Option<String>, VerifyCitationsError> {
    if !options.relocate_across_files {
        return Ok(None);
    }
    match options.from.as_deref() {
        Some(rev) => resolve_commit(repo, rev).map(Some),
        None => Ok(None),
    }
}

pub(super) fn build_strict_entries(
    repo: &GitRepo,
    options: &VerifyCitationsOptions,
    claims: Vec<CitationClaim>,
    resolved: &mut BTreeMap<String, String>,
) -> Result<Vec<ClaimEntry>, VerifyCitationsError> {
    let mut entries = Vec::with_capacity(claims.len());
    let mut seen_ids = BTreeSet::new();
    for (index, claim) in claims.into_iter().enumerate() {
        validate_claim(&claim, index)?;
        if !seen_ids.insert(claim.id.clone()) {
            return Err(VerifyCitationsError::InvalidClaim {
                index,
                id: Some(claim.id.clone()),
                detail: "duplicate claim id".to_owned(),
            });
        }
        let rev = match claim.rev.as_deref().or(options.rev.as_deref()) {
            Some(rev) => rev.to_owned(),
            None => {
                return Err(VerifyCitationsError::InvalidClaim {
                    index,
                    id: Some(claim.id.clone()),
                    detail: "no revision: set the claim's `rev` or pass --rev".to_owned(),
                });
            }
        };
        let commit = match resolved.get(&rev) {
            Some(commit) => commit.clone(),
            None => {
                let commit = resolve_commit(repo, &rev)?;
                resolved.insert(rev.clone(), commit.clone());
                commit
            }
        };
        entries.push(ClaimEntry::Valid(ValidatedClaim {
            index,
            claim,
            rev,
            commit,
        }));
    }
    Ok(entries)
}

pub(super) fn build_per_claim_entries(
    repo: &GitRepo,
    options: &VerifyCitationsOptions,
    raw_claims: Vec<RawClaimElement>,
    resolved: &mut BTreeMap<String, String>,
) -> Result<Vec<ClaimEntry>, VerifyCitationsError> {
    let mut id_counts: BTreeMap<String, usize> = BTreeMap::new();
    for raw in &raw_claims {
        if let Some(id) = raw.value.get("id").and_then(serde_json::Value::as_str)
            && !id.is_empty()
        {
            *id_counts.entry(id.to_owned()).or_default() += 1;
        }
    }
    let mut entries = Vec::with_capacity(raw_claims.len());
    for (index, raw) in raw_claims.into_iter().enumerate() {
        if let Some(field) = raw.duplicate_field {
            let detail = format!("duplicate field `{field}`");
            entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                index, &raw.value, None, &detail, options,
            )));
            continue;
        }
        if let Some(id) = raw
            .value
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            && id_counts.get(id).copied().unwrap_or(0) > 1
        {
            let detail = VerifyCitationsError::InvalidClaim {
                index,
                id: Some(id.to_owned()),
                detail: "duplicate claim id".to_owned(),
            }
            .to_string();
            entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                index, &raw.value, None, &detail, options,
            )));
            continue;
        }
        let claim = match serde_json::from_value::<CitationClaim>(raw.value.clone()) {
            Ok(claim) => claim,
            Err(err) => {
                let detail = err.to_string();
                entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                    index, &raw.value, None, &detail, options,
                )));
                continue;
            }
        };
        if let Err(err) = validate_claim(&claim, index) {
            let detail = err.to_string();
            entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                index,
                &raw.value,
                Some(&claim),
                &detail,
                options,
            )));
            continue;
        }
        let rev = match claim.rev.as_deref().or(options.rev.as_deref()) {
            Some(rev) => rev.to_owned(),
            None => {
                let detail = VerifyCitationsError::InvalidClaim {
                    index,
                    id: Some(claim.id.clone()),
                    detail: "no revision: set the claim's `rev` or pass --rev".to_owned(),
                }
                .to_string();
                entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                    index,
                    &raw.value,
                    Some(&claim),
                    &detail,
                    options,
                )));
                continue;
            }
        };
        let commit = match resolved.get(&rev) {
            Some(commit) => commit.clone(),
            None => match resolve_commit(repo, &rev) {
                Ok(commit) => {
                    resolved.insert(rev.clone(), commit.clone());
                    commit
                }
                Err(err @ VerifyCitationsError::InvalidGitRef { .. }) => {
                    let detail = err.to_string();
                    entries.push(ClaimEntry::Invalid(invalid_result_from_raw(
                        index,
                        &raw.value,
                        Some(&claim),
                        &detail,
                        options,
                    )));
                    continue;
                }
                Err(err) => return Err(err),
            },
        };
        entries.push(ClaimEntry::Valid(ValidatedClaim {
            index,
            claim,
            rev,
            commit,
        }));
    }
    Ok(entries)
}

fn invalid_result_from_raw(
    index: usize,
    raw: &serde_json::Value,
    claim: Option<&CitationClaim>,
    detail: &str,
    options: &VerifyCitationsOptions,
) -> CitationResult {
    let id = claim
        .map(|claim| claim.id.clone())
        .or_else(|| {
            raw.get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .filter(|id| !id.is_empty());
    let file = claim
        .map(|claim| claim.file.clone())
        .or_else(|| {
            raw.get("file")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .filter(|file| !file.is_empty());
    let rev_present = raw.get("rev").is_some();
    let raw_rev = claim.and_then(|claim| claim.rev.clone()).or_else(|| {
        raw.get("rev")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    });
    let rev = if rev_present || raw_rev.is_some() {
        raw_rev.filter(|rev| !rev.is_empty())
    } else {
        options.rev.clone().filter(|rev| !rev.is_empty())
    };
    let start_line = claim.map(|claim| claim.start_line).or_else(|| {
        raw.get("start_line")
            .and_then(serde_json::Value::as_u64)
            .and_then(|line| u32::try_from(line).ok())
    });
    let end_line = claim.map(|claim| claim.end_line).or_else(|| {
        raw.get("end_line")
            .and_then(serde_json::Value::as_u64)
            .and_then(|line| u32::try_from(line).ok())
    });
    let span_lines = match (start_line, end_line) {
        (Some(start), Some(end)) => span_lines(start, end),
        _ => 0,
    };
    CitationResult {
        id,
        index: Some(index),
        rev,
        commit: None,
        file,
        start_line,
        end_line,
        span_lines,
        valid: false,
        reason: Some("invalidClaim".to_owned()),
        detail: Some(detail.to_owned()),
        relocation: None,
        symbols: None,
        matched_with: None,
        search_skipped: None,
        snippet_over_max_span: false,
    }
}
pub(crate) fn validate_claim(
    claim: &CitationClaim,
    index: usize,
) -> Result<(), VerifyCitationsError> {
    if claim.id.is_empty() {
        return Err(VerifyCitationsError::InvalidClaim {
            index,
            id: None,
            detail: "id must not be empty".to_owned(),
        });
    }
    if claim.file.trim().is_empty() {
        return Err(VerifyCitationsError::InvalidClaim {
            index,
            id: Some(claim.id.clone()),
            detail: "file must not be empty".to_owned(),
        });
    }
    if claim.snippet.is_none() && claim.symbols.is_none() {
        return Err(VerifyCitationsError::InvalidClaim {
            index,
            id: Some(claim.id.clone()),
            detail: "claim must contain at least one of `snippet` or `symbols`".to_owned(),
        });
    }
    if claim.snippet.as_ref().is_some_and(String::is_empty) {
        return Err(VerifyCitationsError::InvalidClaim {
            index,
            id: Some(claim.id.clone()),
            detail: "snippet must not be empty".to_owned(),
        });
    }
    if let Some(symbols) = &claim.symbols {
        if symbols.is_empty() {
            return Err(VerifyCitationsError::InvalidClaim {
                index,
                id: Some(claim.id.clone()),
                detail: "symbols must not be empty".to_owned(),
            });
        }
        for symbol in symbols {
            if !is_valid_symbol(symbol) {
                return Err(VerifyCitationsError::InvalidClaim {
                    index,
                    id: Some(claim.id.clone()),
                    detail: format!(
                        "symbol {symbol:?} must be a non-empty identifier containing only alphanumeric characters or '_', with at least one letter or '_'"
                    ),
                });
            }
        }
    }
    validate_claim_path(&claim.file).map_err(|detail| VerifyCitationsError::InvalidPath {
        index,
        id: claim.id.clone(),
        file: claim.file.clone(),
        detail,
    })
}

pub(super) fn is_valid_symbol(symbol: &str) -> bool {
    !symbol.is_empty()
        && symbol.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
        && symbol.chars().any(|ch| ch.is_alphabetic() || ch == '_')
}

/// Validate a citation path against git tree semantics.
pub(crate) fn validate_claim_path(file: &str) -> Result<(), String> {
    if file.trim().is_empty() {
        return Err("path is empty".to_owned());
    }
    if file.starts_with('/') || Path::new(file).is_absolute() {
        return Err("path must be relative to the repository root".to_owned());
    }
    let bytes = file.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("path must be relative to the repository root".to_owned());
    }
    if file.contains('\\') {
        return Err("path must use '/' separators".to_owned());
    }
    if file.chars().any(char::is_control) {
        return Err("path must not contain control characters".to_owned());
    }
    for component in file.split('/') {
        match component {
            "" => return Err("path must not contain empty components".to_owned()),
            "." => return Err("path must not contain `.` components".to_owned()),
            ".." => return Err("path must not contain `..`".to_owned()),
            _ => {}
        }
    }
    Ok(())
}
