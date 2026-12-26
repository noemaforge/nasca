//! `nasca review-security`: name the parameters, headers and fields of a
//! contract that look sensitive (issue #145).
//!
//! The rules are data: `schemas/security-dictionary-v1.json`, and those of a
//! person in [`DEFAULT_OVERRIDES_FILE`]. Matching is in
//! [`crate::core::security`]. A finding is a guess about a cited element. It is
//! not written to the contract or its evidence, and nothing depends on it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::fingerprint::resolve_local_ref;
use crate::core::fragment::Citation;
use crate::core::security::{
    Category, Classification, Confidence, Decision, Dictionary, Element, Entry, Kind, Override,
    Rule, Selector, classify, review, spelling, words,
};
use crate::export::{ExportError, ExportSource, SourceMapEntry, all_operations, build};
use crate::io::pointer::{append_token, schema_pointer};
use crate::sarif::{SarifFinding, SarifLevel};

/// Overrides read from the repository root when no other file is named.
pub const DEFAULT_OVERRIDES_FILE: &str = "security-overrides.toml";

const DICTIONARY_JSON: &str = include_str!("../schemas/security-dictionary-v1.json");

/// Why a review was not made.
#[derive(Debug)]
pub enum SecurityReviewError {
    /// The contract could not be read.
    Export(ExportError),
    /// The overrides file could not be read.
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: std::io::Error,
    },
    /// The overrides file is not valid.
    Overrides {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// The dictionary in this build is not valid.
    Dictionary(serde_json::Error),
}

impl SecurityReviewError {
    /// Stable error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Export(err) => err.code(),
            Self::Io { .. } => "io_error",
            Self::Overrides { .. } => "invalid_overrides",
            Self::Dictionary(_) => "json_error",
        }
    }
}

impl std::fmt::Display for SecurityReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Export(err) => err.fmt(f),
            Self::Io { path, source } => write!(f, "failed to read {}: {source}", path.display()),
            Self::Overrides { path, message } => {
                write!(
                    f,
                    "invalid security overrides {}: {message}",
                    path.display()
                )
            }
            Self::Dictionary(err) => write!(f, "invalid security dictionary: {err}"),
        }
    }
}

impl std::error::Error for SecurityReviewError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Export(err) => Some(err),
            Self::Io { source, .. } => Some(source),
            Self::Overrides { .. } => None,
            Self::Dictionary(err) => Some(err),
        }
    }
}

/// The dictionary that Nasca ships.
///
/// # Errors
///
/// When the embedded file is not valid, which the tests rule out.
pub fn built_in_dictionary() -> Result<Dictionary, serde_json::Error> {
    serde_json::from_str(DICTIONARY_JSON)
}

// ---------------------------------------------------------------------------
// Overrides
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OverridesDocument {
    #[serde(default, rename = "override")]
    overrides: Vec<OverrideEntry>,
    #[serde(default, rename = "rule")]
    rules: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideEntry {
    pointer: Option<String>,
    name: Option<String>,
    sensitive: bool,
    category: Option<Category>,
    confidence: Option<Confidence>,
    reason: String,
}

/// The dictionary and a person's changes to it.
#[derive(Debug, Clone)]
pub struct Rules {
    /// The shipped rules and then those of the file.
    pub dictionary: Dictionary,
    /// The decisions of the file.
    pub overrides: Vec<Override>,
    /// Why each decision was made, in the order of `overrides`.
    pub reasons: Vec<String>,
    /// The file, if there is one.
    pub file: Option<PathBuf>,
}

impl Rules {
    /// Read `path`, or [`DEFAULT_OVERRIDES_FILE`] in `repo` if it exists.
    ///
    /// # Errors
    ///
    /// When a named file does not exist, or the file is not valid.
    pub fn load(repo: &Path, path: Option<&Path>) -> Result<Self, SecurityReviewError> {
        let mut rules = Self {
            dictionary: built_in_dictionary().map_err(SecurityReviewError::Dictionary)?,
            overrides: Vec::new(),
            reasons: Vec::new(),
            file: None,
        };
        let file = repo.join(path.unwrap_or(Path::new(DEFAULT_OVERRIDES_FILE)));
        match std::fs::read_to_string(&file) {
            Ok(text) => {
                rules
                    .add(&text)
                    .map_err(|message| SecurityReviewError::Overrides {
                        path: file.clone(),
                        message,
                    })?;
                rules.file = Some(file);
            }
            Err(err) if path.is_none() && err.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(SecurityReviewError::Io { path: file, source }),
        }
        Ok(rules)
    }

    fn add(&mut self, text: &str) -> Result<(), String> {
        let document: OverridesDocument = toml::from_str(text).map_err(|err| err.to_string())?;
        for rule in document.rules {
            let rule = checked_rule(rule)?;
            if self
                .dictionary
                .rules
                .iter()
                .any(|known| known.id == rule.id)
            {
                return Err(format!("there is already a rule with the id {:?}", rule.id));
            }
            self.dictionary.rules.push(rule);
        }
        let mut seen = BTreeSet::new();
        for entry in document.overrides {
            let (entry, reason) = checked_override(entry)?;
            let key = match &entry.selector {
                Selector::Pointer(pointer) => (true, pointer.clone()),
                Selector::Name(name) => (false, spelling(name)),
            };
            if !seen.insert(key) {
                return Err(format!(
                    "two overrides are about {}",
                    describe(&entry.selector)
                ));
            }
            self.overrides.push(entry);
            self.reasons.push(reason);
        }
        Ok(())
    }

    fn reason(&self, applied: &Override) -> String {
        self.overrides
            .iter()
            .position(|entry| entry == applied)
            .and_then(|index| self.reasons.get(index))
            .cloned()
            .unwrap_or_default()
    }
}

fn describe(selector: &Selector) -> String {
    match selector {
        Selector::Pointer(pointer) => format!("the pointer {pointer:?}"),
        Selector::Name(name) => format!("the name {name:?}"),
    }
}

/// A rule whose names are spelled as [`words`] leaves them.
fn checked_rule(mut rule: Rule) -> Result<Rule, String> {
    let id = &rule.id;
    if id.is_empty()
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(format!(
            "the rule id {id:?} is not made of lowercase letters, digits and dashes"
        ));
    }
    if rule.names.is_empty() && rule.stems.is_empty() && rule.formats.is_empty() {
        return Err(format!("rule {id:?} has no names, stems or formats"));
    }
    for name in [&mut rule.names, &mut rule.stems, &mut rule.except]
        .into_iter()
        .flatten()
    {
        let spelled = spelling(name);
        if spelled.is_empty() {
            return Err(format!(
                "rule {:?} has the name {name:?}, which has no letters or digits",
                rule.id
            ));
        }
        *name = spelled;
    }
    Ok(rule)
}

fn checked_override(entry: OverrideEntry) -> Result<(Override, String), String> {
    let selector = match (entry.pointer, entry.name) {
        (Some(pointer), None) => Selector::Pointer(pointer),
        (None, Some(name)) if spelling(&name).is_empty() => {
            return Err(format!(
                "an override has the name {name:?}, which has no letters or digits"
            ));
        }
        (None, Some(name)) => Selector::Name(name),
        _ => return Err("an override needs either `pointer` or `name`".to_owned()),
    };
    let what = describe(&selector);
    let decision = match (entry.sensitive, entry.category, entry.confidence) {
        (false, None, None) => Decision::NotSensitive,
        (true, Some(category), Some(confidence)) => Decision::Sensitive {
            category,
            confidence,
        },
        (false, ..) => {
            return Err(format!(
                "the override for {what} is not sensitive, so it has no `category` or `confidence`"
            ));
        }
        (true, ..) => {
            return Err(format!(
                "the override for {what} is sensitive, so it needs `category` and `confidence`"
            ));
        }
    };
    if entry.reason.trim().is_empty() {
        return Err(format!("the override for {what} has an empty `reason`"));
    }
    Ok((Override { selector, decision }, entry.reason))
}

// ---------------------------------------------------------------------------
// Elements
// ---------------------------------------------------------------------------

/// What an element is directly a member of.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Member {
    /// A body.
    Nothing,
    /// The property or header with this name.
    Property(String),
    /// The component schema with this name.
    Schema(String),
}

struct Found {
    owner: Member,
    name: Vec<String>,
    kind: Kind,
    format: Option<String>,
}

struct Walk<'a> {
    contract: &'a Value,
    /// What was found at each pointer. Two media types of one body have the same
    /// pointers.
    found: BTreeMap<String, Vec<Found>>,
    /// Who refers to a component schema, directly or as its items.
    referrers: BTreeMap<String, BTreeSet<Member>>,
}

/// Every element of the contract that carries data, by pointer. Callbacks and
/// webhooks are not read: Nasca does not write them.
#[must_use]
pub(crate) fn elements(
    contract: &Value,
    dictionary: &Dictionary,
    citations: &BTreeMap<String, SourceMapEntry>,
) -> Vec<Element<SourceCitation>> {
    let mut walk = Walk {
        contract,
        found: BTreeMap::new(),
        referrers: BTreeMap::new(),
    };
    for operation in all_operations(contract) {
        let shared = append_token("/paths", &operation.path);
        for (base, parameters) in [
            (&operation.pointer, operation.body.get("parameters")),
            (&shared, operation.path_parameters),
        ] {
            let list = parameters.and_then(Value::as_array);
            for (index, parameter) in list.into_iter().flatten().enumerate() {
                let pointer = append_token(&append_token(base, "parameters"), &index.to_string());
                let parameter = resolve_local_ref(contract, parameter, 0);
                let name = parameter.get("name").and_then(Value::as_str);
                walk.carrier(&pointer, name.unwrap_or_default(), parameter);
            }
        }
        if let Some(body) = operation.body.get("requestBody") {
            walk.carrier(&append_token(&operation.pointer, "requestBody"), "", body);
        }
        let responses = append_token(&operation.pointer, "responses");
        for (status, response) in members(operation.body, "responses") {
            let response = resolve_local_ref(contract, response, 0);
            let pointer = append_token(&responses, status);
            walk.carrier(&pointer, "", response);
            let headers = append_token(&pointer, "headers");
            for (name, header) in members(response, "headers") {
                walk.carrier(&append_token(&headers, name), name, header);
            }
        }
    }
    if let Some(components) = contract.get("components") {
        for (name, schema) in members(components, "schemas") {
            let pointer = schema_pointer(name);
            // An object is judged by its members, and by those that hold one.
            let own = if walk.is_object(schema) { "" } else { name };
            walk.element(&pointer, &Member::Nothing, own, &[schema]);
            walk.children(&pointer, schema, &Member::Schema(name.clone()));
        }
    }
    walk.finish(dictionary, citations)
}

fn members<'a>(node: &'a Value, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    node.get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
}

const COMBINATIONS: [&str; 3] = ["allOf", "anyOf", "oneOf"];

fn combined(node: &Value) -> impl Iterator<Item = &Value> {
    COMBINATIONS
        .iter()
        .filter_map(|key| node.get(key)?.as_array())
        .flatten()
}

impl<'a> Walk<'a> {
    /// A parameter, a header or a body: its schema is a member of it.
    fn carrier(&mut self, pointer: &str, name: &str, node: &'a Value) {
        let node = resolve_local_ref(self.contract, node, 0);
        let schemas: Vec<&Value> = node
            .get("schema")
            .into_iter()
            .chain(members(node, "content").filter_map(|(_, media)| media.get("schema")))
            .collect();
        self.element(pointer, &Member::Nothing, name, &schemas);
        let member = if name.is_empty() {
            Member::Nothing
        } else {
            Member::Property(name.to_owned())
        };
        for schema in schemas {
            self.children(pointer, schema, &member);
        }
    }

    fn element(&mut self, pointer: &str, owner: &Member, name: &str, schemas: &[&'a Value]) {
        let (kind, formats) = self.facts(schemas);
        let found = self.found.entry(pointer.to_owned()).or_default();
        let mut push = |format| {
            found.push(Found {
                owner: owner.clone(),
                name: words(name),
                kind,
                format,
            });
        };
        if formats.is_empty() {
            push(None);
        }
        for format in formats {
            push(Some(format.to_owned()));
        }
    }

    /// The members of the schema at `pointer`, which `member` names.
    fn children(&mut self, pointer: &str, schema: &'a Value, member: &Member) {
        let reference = schema.get("$ref").and_then(Value::as_str);
        if let Some(name) = reference.and_then(schema_name)
            && *member != Member::Nothing
        {
            self.referrers
                .entry(name)
                .or_default()
                .insert(member.clone());
        }
        for key in ["properties", "$defs"] {
            for (name, property) in members(schema, key) {
                let pointer = append_token(&append_token(pointer, key), name);
                self.element(&pointer, member, name, &[property]);
                self.children(&pointer, property, &Member::Property(name.clone()));
            }
        }
        let mut nameless = Vec::new();
        for key in ["items", "additionalProperties"] {
            if let Some(item) = schema.get(key).filter(|item| item.is_object()) {
                nameless.push((append_token(pointer, key), item));
            }
        }
        for (pattern, item) in members(schema, "patternProperties") {
            nameless.push((
                append_token(&append_token(pointer, "patternProperties"), pattern),
                item,
            ));
        }
        let listed = |key: &str| {
            let items = schema.get(key).and_then(Value::as_array);
            let base = append_token(pointer, key);
            items
                .into_iter()
                .flatten()
                .enumerate()
                .map(move |(index, item)| (append_token(&base, &index.to_string()), item))
        };
        nameless.extend(listed("prefixItems"));
        for (pointer, item) in nameless {
            self.element(&pointer, member, "", &[item]);
            self.children(&pointer, item, member);
        }
        for (pointer, part) in COMBINATIONS.into_iter().flat_map(listed) {
            self.children(&pointer, part, member);
        }
    }

    /// Every schema that these are made of: what they refer to and combine.
    fn parts(&self, schemas: &[&'a Value]) -> Vec<&'a Value> {
        let mut parts: Vec<&Value> = Vec::new();
        let mut left = schemas.to_vec();
        while let Some(schema) = left.pop() {
            if parts.iter().any(|part| std::ptr::eq(*part, schema)) {
                continue;
            }
            parts.push(schema);
            left.push(resolve_local_ref(self.contract, schema, 0));
            left.extend(combined(schema));
        }
        parts
    }

    fn facts(&self, schemas: &[&'a Value]) -> (Kind, BTreeSet<&'a str>) {
        let parts = self.parts(schemas);
        let types = types_of(&parts);
        let only = |of: &[&str]| !types.is_empty() && types.iter().all(|kind| of.contains(kind));
        let kind = if only(&["boolean"]) {
            Kind::Flag
        } else if only(&["integer", "number"]) {
            Kind::Number
        } else {
            Kind::Text
        };
        let formats = parts
            .iter()
            .filter_map(|part| part.get("format")?.as_str())
            .collect();
        (kind, formats)
    }

    fn is_object(&self, schema: &'a Value) -> bool {
        let parts = self.parts(&[schema]);
        types_of(&parts).contains("object")
            || parts.iter().any(|part| part.get("properties").is_some())
    }

    /// The words of what `member` stands for: itself, and for a component schema
    /// everything that refers to it.
    fn owners(&self, member: &Member) -> Vec<Vec<String>> {
        let mut seen = vec![member];
        let mut next = 0;
        while let Some(member) = seen.get(next).copied() {
            next += 1;
            if let Member::Schema(name) = member {
                for referrer in self.referrers.get(name).into_iter().flatten() {
                    if !seen.contains(&referrer) {
                        seen.push(referrer);
                    }
                }
            }
        }
        seen.into_iter()
            .filter_map(|member| match member {
                Member::Nothing => None,
                Member::Property(name) | Member::Schema(name) => Some(words(name)),
            })
            .collect()
    }

    fn finish(
        self,
        dictionary: &Dictionary,
        citations: &BTreeMap<String, SourceMapEntry>,
    ) -> Vec<Element<SourceCitation>> {
        let mut owners: BTreeMap<&Member, Vec<Vec<String>>> = BTreeMap::new();
        for found in self.found.values().flatten() {
            if !owners.contains_key(&found.owner) {
                owners.insert(&found.owner, self.owners(&found.owner));
            }
        }
        let mut elements = Vec::new();
        for (pointer, all) in &self.found {
            // Of what is found at one pointer the surest counts.
            let mut best: Option<(Option<Confidence>, Element<SourceCitation>)> = None;
            for found in all {
                let element = Element {
                    pointer: pointer.clone(),
                    owners: owners.get(&found.owner).cloned().unwrap_or_default(),
                    name: found.name.clone(),
                    kind: found.kind,
                    format: found.format.clone(),
                    citation: citations.get(pointer).and_then(SourceCitation::of),
                };
                // Only a choice needs the answer here.
                let sure = if all.len() > 1 {
                    classify(dictionary, &element).map(|class| class.confidence)
                } else {
                    None
                };
                if best.as_ref().is_none_or(|(known, _)| *known < sure) {
                    best = Some((sure, element));
                }
            }
            elements.extend(best.map(|(_, element)| element));
        }
        elements
    }
}

/// The types of these schemas, without `null`.
fn types_of<'a>(parts: &[&'a Value]) -> BTreeSet<&'a str> {
    parts
        .iter()
        .filter_map(|part| part.get("type"))
        .flat_map(|kind| match kind {
            Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
            other => other.as_str().into_iter().collect::<Vec<_>>(),
        })
        .filter(|kind| *kind != "null")
        .collect()
}

/// The component schema that a reference names.
fn schema_name(reference: &str) -> Option<String> {
    let token = reference.strip_prefix("#/components/schemas/")?;
    (!token.contains('/'))
        .then(|| crate::io::pointer::unescape_token(token).ok())
        .flatten()
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

/// Where the source declares an element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceCitation {
    /// Path of the file in the repository.
    pub file: String,
    /// First line.
    pub start_line: u32,
    /// Last line.
    pub end_line: u32,
}

impl SourceCitation {
    fn of(entry: &SourceMapEntry) -> Option<Self> {
        Some(Self {
            file: entry.file.clone()?,
            start_line: entry.start_line?,
            end_line: entry.end_line?,
        })
    }
}

/// An override in the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportedOverride {
    /// The elements that it is about.
    #[serde(flatten)]
    pub selector: Selector,
    /// Why it was made.
    pub reason: String,
}

/// One element in the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportedElement {
    /// Canonical pointer.
    pub pointer: String,
    /// What it seems to hold; absent when it is not sensitive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<Category>,
    /// How sure that is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<Confidence>,
    /// What the dictionary says, also when an override was applied.
    pub dictionary: Option<Classification>,
    /// The override that was applied.
    #[serde(rename = "override")]
    pub applied: Option<ReportedOverride>,
    /// Where the source declares the element.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation: Option<SourceCitation>,
}

/// The result of `nasca review-security`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecurityReport {
    /// Always true: nothing here is a fact about the contract.
    pub advisory: bool,
    /// Version of the shipped dictionary.
    pub dictionary_version: String,
    /// The overrides file, if one was read.
    pub overrides_file: Option<String>,
    /// Number of elements that were looked at.
    pub reviewed: usize,
    /// Sensitive elements with a citation.
    pub findings: Vec<ReportedElement>,
    /// Sensitive elements without one.
    pub uncited: Vec<ReportedElement>,
    /// Elements that an override made, or kept, not sensitive.
    pub dismissed: Vec<ReportedElement>,
    /// Overrides that applied to no element.
    pub unused_overrides: Vec<ReportedOverride>,
}

/// Review the contract of `source`.
///
/// # Errors
///
/// See [`SecurityReviewError`].
pub fn run(source: &ExportSource, rules: &Rules) -> Result<SecurityReport, SecurityReviewError> {
    let bundle = build(source).map_err(SecurityReviewError::Export)?;
    let contract: Value = serde_yaml_ng::from_str(&bundle.openapi).map_err(|err| {
        SecurityReviewError::Export(ExportError::Input(
            crate::standalone::StandaloneError::SpecYaml {
                path: PathBuf::from(crate::app::OPENAPI_FILENAME),
                message: err.to_string(),
            },
        ))
    })?;
    let elements = elements(&contract, &rules.dictionary, &bundle.source_map.elements);
    let reviewed = elements.len();
    let result = review(&rules.dictionary, &rules.overrides, elements);
    let reported = |entry: &Override| ReportedOverride {
        selector: entry.selector.clone(),
        reason: rules.reason(entry),
    };
    let element = |entry: Entry, citation| ReportedElement {
        pointer: entry.pointer,
        category: entry.verdict.outcome.map(|(category, _)| category),
        confidence: entry.verdict.outcome.map(|(_, confidence)| confidence),
        applied: entry.verdict.applied.as_ref().map(reported),
        dictionary: entry.verdict.dictionary,
        citation,
    };
    Ok(SecurityReport {
        advisory: true,
        dictionary_version: rules.dictionary.version.clone(),
        overrides_file: rules.file.as_ref().map(|file| file.display().to_string()),
        reviewed,
        findings: result
            .findings
            .into_iter()
            .map(|finding| element(finding.entry, Some(finding.citation)))
            .collect(),
        uncited: result
            .uncited
            .into_iter()
            .map(|entry| element(entry, None))
            .collect(),
        dismissed: result
            .dismissed
            .into_iter()
            .map(|entry| element(entry, None))
            .collect(),
        unused_overrides: result.unused.iter().map(reported).collect(),
    })
}

impl ReportedElement {
    /// Why the element is listed: the override, or the rule that matched.
    #[must_use]
    pub fn because(&self) -> String {
        match (&self.applied, &self.dictionary) {
            (Some(applied), _) => format!(
                "override for {}: {}",
                describe(&applied.selector),
                applied.reason
            ),
            (None, Some(found)) => format!(
                "rule {}, by {}",
                found.rule,
                match found.basis {
                    crate::core::security::Basis::Name => "name",
                    crate::core::security::Basis::Format => "format",
                }
            ),
            (None, None) => String::new(),
        }
    }
}

impl SecurityReport {
    /// The sensitive elements, cited or not, as SARIF findings. None is an
    /// error.
    #[must_use]
    pub fn sarif(&self) -> Vec<SarifFinding> {
        self.findings
            .iter()
            .chain(&self.uncited)
            .filter_map(|element| {
                let (category, confidence) = (element.category?, element.confidence?);
                let level = match confidence {
                    Confidence::Low => SarifLevel::Note,
                    Confidence::Medium | Confidence::High => SarifLevel::Warning,
                };
                let citation = element.citation.as_ref().map(|citation| Citation {
                    file: citation.file.clone(),
                    start_line: citation.start_line,
                    end_line: citation.end_line,
                    snippet: String::new(),
                });
                let missing = if citation.is_some() {
                    ""
                } else {
                    "; no source citation recorded"
                };
                let message = format!(
                    "{} looks sensitive: {}, {} confidence ({}){missing}",
                    element.pointer,
                    category.as_str(),
                    confidence.as_str(),
                    element.because()
                );
                let id = format!("nasca/security/{}", category.as_str());
                let mut finding = SarifFinding::new(id, level, message)
                    .with_pointer(element.pointer.clone())
                    .with_citation(citation.as_ref())
                    .with_property("advisory", json!(true))
                    .with_property("confidence", json!(confidence))
                    .with_property("dictionary", json!(element.dictionary));
                if let Some(applied) = &element.applied {
                    finding = finding.with_property("override", json!(applied));
                }
                Some(finding)
            })
            .collect()
    }

    /// The report for a person.
    #[must_use]
    pub fn human(&self) -> String {
        use std::fmt::Write as _;
        let mut out = format!(
            "{} of {} element(s) look sensitive ({} without a citation)\n",
            self.findings.len() + self.uncited.len(),
            self.reviewed,
            self.uncited.len()
        );
        for element in self.findings.iter().chain(&self.uncited) {
            let (Some(category), Some(confidence)) = (element.category, element.confidence) else {
                continue;
            };
            let place = element.citation.as_ref().map_or_else(
                || "no citation".to_owned(),
                |citation| {
                    format!(
                        "{}:{}-{}",
                        citation.file, citation.start_line, citation.end_line
                    )
                },
            );
            let _ = writeln!(
                out,
                "  {:<6} {:<9} {}  {place}  ({})",
                confidence.as_str(),
                category.as_str(),
                element.pointer,
                element.because()
            );
        }
        if !self.dismissed.is_empty() {
            let _ = writeln!(out, "not sensitive by override: {}", self.dismissed.len());
            for element in &self.dismissed {
                let _ = writeln!(out, "  {}  ({})", element.pointer, element.because());
            }
        }
        if !self.unused_overrides.is_empty() {
            let _ = writeln!(
                out,
                "overrides that applied to nothing: {}",
                self.unused_overrides.len()
            );
            for entry in &self.unused_overrides {
                let _ = writeln!(out, "  {}  ({})", describe(&entry.selector), entry.reason);
            }
        }
        let _ = writeln!(
            out,
            "Advisory: these are guesses from names and formats (dictionary {}), not facts about \
             the contract.",
            self.dictionary_version
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::standalone::contract_elements;

    /// The walk that decides what needs evidence and the one here agree on the
    /// pointers of the elements that carry data.
    #[test]
    fn every_element_with_data_is_reviewed() {
        let text = r##"
paths:
  /a~b/{id}:
    get:
      parameters: [{name: id, in: path, schema: {type: string}}]
      requestBody: {content: {a/b: {schema: {type: array, items: {properties: {x: {}}}}}}}
      responses:
        "200":
          headers: {X-A: {schema: {type: object, properties: {y: {items: {}}}}}}
          content: {a/b: {schema: {properties: {z/z: {properties: {w: {}}}}}}}
x-static-fallback:
  method: GET
  path: /*
  responses: {"200": {content: {a/b: {schema: {properties: {f: {}}}}}}}
components: {schemas: {S: {properties: {p: {type: array, items: {type: string}}}}, T: {type: string}}}
"##;
        let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).expect("yaml");
        let contract = serde_json::to_value(&yaml).expect("json");
        let dictionary = built_in_dictionary().expect("dictionary");
        let found: Vec<String> = elements(&contract, &dictionary, &BTreeMap::new())
            .into_iter()
            .map(|element| element.pointer)
            .collect();
        let expected: Vec<String> = contract_elements(&yaml)
            .into_iter()
            .filter(|element| !matches!(element.kind, "operation" | "security"))
            .map(|element| element.pointer)
            .collect();
        assert!(expected.len() > 12, "{expected:?}");
        assert_eq!(found, expected);
    }

    #[test]
    fn the_shipped_rules_are_valid_as_rules_of_a_person() {
        let dictionary = built_in_dictionary().expect("dictionary");
        let mut ids = BTreeSet::new();
        for rule in dictionary.rules {
            assert_eq!(checked_rule(rule.clone()), Ok(rule.clone()));
            assert!(ids.insert(rule.id));
        }
    }

    #[test]
    fn schemas_that_refer_to_each_other_end() {
        let contract = json!({
            "paths": {},
            "components": {"schemas": {
                "A": {"$ref": "#/components/schemas/B"},
                "B": {"$ref": "#/components/schemas/A"},
                "C": {"allOf": [{"$ref": "#/components/schemas/C"}],
                      "properties": {"number": {"$ref": "#/components/schemas/C"}}},
            }},
        });
        let dictionary = built_in_dictionary().expect("dictionary");
        assert_eq!(elements(&contract, &dictionary, &BTreeMap::new()).len(), 4);
    }
}
