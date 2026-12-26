//! `nasca review-security`: name the parameters, headers and fields of a
//! contract that look sensitive (issue #145).
//!
//! The rules are data: `schemas/security-dictionary-v1.json`, and those of a
//! person in [`DEFAULT_OVERRIDES_FILE`]. Matching is in
//! [`crate::core::security`]. A finding is a guess about a cited element. It is
//! not written to the contract or its evidence, and nothing depends on it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::fingerprint::{local_target, resolve_local_ref};
use crate::core::fragment::Citation;
use crate::core::security::{
    Category, Classification, Confidence, Decision, Dictionary, Element, Entry, Kind, Override,
    Rule, Selector, classify, override_for, review, spelling, words,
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
    if rule.formats.iter().any(String::is_empty) {
        return Err(format!("rule {id:?} has an empty format"));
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
        (Some(pointer), None) if !pointer.starts_with('/') => {
            return Err(format!(
                "the override pointer {pointer:?} does not start with `/`"
            ));
        }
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

/// One way to read the element at a pointer.
#[derive(PartialEq, Eq, Hash)]
struct Found {
    /// The scope that the element is a member of.
    scope: usize,
    name: Vec<String>,
    kind: Kind,
    format: Option<String>,
}

/// What the members of a schema are members of: a property, a component schema or
/// a body, together with its items and the schemas that it combines.
#[derive(Default)]
struct Scope {
    /// Its name; empty for a body.
    name: String,
    /// The scopes that refer to a schema in this one.
    referrers: BTreeSet<usize>,
}

struct Walk<'a> {
    contract: &'a Value,
    /// What was found at each pointer. Two media types of one body have the same
    /// pointers.
    found: BTreeMap<String, Vec<Found>>,
    scopes: Vec<Scope>,
    /// The scopes that a schema was visited in.
    visited: HashMap<*const Value, Vec<usize>>,
    /// The schemas that a scope refers to.
    references: Vec<(usize, *const Value)>,
    /// The types that a schema allows, as far as they are known.
    types: HashMap<*const Value, Option<u8>>,
    /// Whether a schema has fields.
    with_members: HashMap<*const Value, bool>,
}

/// Every element of the contract that carries data, by pointer. Callbacks and
/// webhooks are not read: Nasca does not write them.
#[must_use]
pub(crate) fn elements(
    contract: &Value,
    rules: &Rules,
    citations: &BTreeMap<String, SourceMapEntry>,
) -> Vec<Element<SourceCitation>> {
    let mut walk = Walk {
        contract,
        found: BTreeMap::new(),
        // The scope of what is a member of nothing.
        scopes: vec![Scope::default()],
        visited: HashMap::new(),
        references: Vec::new(),
        types: HashMap::new(),
        with_members: HashMap::new(),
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
            walk.shared(&schema_pointer(name), 0, name, schema);
        }
    }
    walk.finish(rules, citations)
}

fn members<'a>(node: &'a Value, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    node.get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
}

fn list<'a>(node: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    node.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// How far references are followed for a type.
const MAX_TYPE_DEPTH: usize = 64;

const FLAG: u8 = 1;
const NUMBER: u8 = 2;
const TEXT: u8 = 4;
const NULL: u8 = 8;

/// The types that the keyword `type` allows; `None` when it is absent.
fn stated_types(schema: &Value) -> Option<u8> {
    let bit = |name: &Value| match name.as_str() {
        Some("boolean") => FLAG,
        Some("integer" | "number") => NUMBER,
        Some("null") => NULL,
        _ => TEXT,
    };
    match schema.get("type")? {
        Value::Array(names) => Some(names.iter().map(bit).fold(0, |all, one| all | one)),
        name => Some(bit(name)),
    }
}

impl<'a> Walk<'a> {
    fn scope(&mut self, name: &str) -> usize {
        self.scopes.push(Scope {
            name: name.to_owned(),
            referrers: BTreeSet::new(),
        });
        self.scopes.len() - 1
    }

    /// The schema that `schema` refers to, one step.
    fn target(&self, schema: &'a Value) -> Option<&'a Value> {
        local_target(self.contract, schema.get("$ref")?.as_str()?)
    }

    /// A parameter, a header or a body: its schema is a member of it.
    fn carrier(&mut self, pointer: &str, name: &str, node: &'a Value) {
        let node = resolve_local_ref(self.contract, node, 0);
        let schemas: Vec<&Value> = node
            .get("schema")
            .into_iter()
            .chain(members(node, "content").filter_map(|(_, media)| media.get("schema")))
            .collect();
        self.element(pointer, 0, name, None);
        let scope = self.scope(name);
        for schema in schemas {
            self.element(pointer, 0, name, Some(schema));
            self.children(pointer, schema, scope);
        }
    }

    /// A schema that is declared to be referred to. One with members is judged
    /// by them, and by the fields that hold it, not by its own name.
    fn shared(&mut self, pointer: &str, scope: usize, name: &str, schema: &'a Value) {
        let own = if self.has_members(schema) { "" } else { name };
        self.element(pointer, scope, own, Some(schema));
        let scope = self.scope(name);
        self.children(pointer, schema, scope);
    }

    fn element(&mut self, pointer: &str, scope: usize, name: &str, schema: Option<&'a Value>) {
        let mut names = vec![words(name)];
        let mut formats = BTreeSet::new();
        let mut kind = Kind::Text;
        if let Some(schema) = schema {
            kind = match self.types(schema, 0).map(|types| types & !NULL) {
                Some(FLAG) => Kind::Flag,
                Some(NUMBER) => Kind::Number,
                _ => Kind::Text,
            };
            for part in self.parts(schema) {
                formats.extend(part.get("format").and_then(Value::as_str));
                // `current: Password` is a password.
                if let Some(target) = self.target(part)
                    && let Some(name) = part.get("$ref").and_then(shared_name)
                    && !self.has_members(target)
                {
                    names.push(words(&name));
                }
            }
        }
        let formats: Vec<Option<String>> = if formats.is_empty() {
            vec![None]
        } else {
            formats
                .into_iter()
                .map(|format| Some(format.to_owned()))
                .collect()
        };
        let found = self.found.entry(pointer.to_owned()).or_default();
        for (index, name) in names.into_iter().enumerate() {
            for format in &formats {
                found.push(Found {
                    // The name of a schema stands for itself.
                    scope: if index == 0 { scope } else { 0 },
                    name: name.clone(),
                    kind,
                    format: format.clone(),
                });
            }
        }
    }

    /// The members of the schema at `pointer`, which are those of `scope`.
    fn children(&mut self, pointer: &str, schema: &'a Value, scope: usize) {
        self.visited
            .entry(std::ptr::from_ref(schema))
            .or_default()
            .push(scope);
        if let Some(target) = self.target(schema) {
            self.references.push((scope, std::ptr::from_ref(target)));
        }
        for (name, property) in members(schema, "properties") {
            let pointer = append_token(&append_token(pointer, "properties"), name);
            self.element(&pointer, scope, name, Some(property));
            let inner = self.scope(name);
            self.children(&pointer, property, inner);
        }
        // A pattern such as `^password$` has the words of the names it is for.
        for (pattern, property) in members(schema, "patternProperties") {
            let pointer = append_token(&append_token(pointer, "patternProperties"), pattern);
            self.element(&pointer, scope, pattern, Some(property));
            let inner = if words(pattern).is_empty() {
                scope
            } else {
                self.scope(pattern)
            };
            self.children(&pointer, property, inner);
        }
        for key in ["$defs", "definitions"] {
            for (name, shared) in members(schema, key) {
                let pointer = append_token(&append_token(pointer, key), name);
                self.shared(&pointer, 0, name, shared);
            }
        }
        let numbered = |key: &str| {
            let base = append_token(pointer, key);
            list(schema, key)
                .enumerate()
                .map(move |(index, part)| (append_token(&base, &index.to_string()), part))
                .collect::<Vec<_>>()
        };
        let single = |key: &str| {
            schema
                .get(key)
                .filter(|part| part.is_object())
                .map(|part| (append_token(pointer, key), part))
        };
        let items = [
            "items",
            "additionalItems",
            "unevaluatedItems",
            "contains",
            "additionalProperties",
            "unevaluatedProperties",
            "propertyNames",
            "contentSchema",
        ];
        for (pointer, item) in ["prefixItems", "items"]
            .into_iter()
            .flat_map(numbered)
            .chain(items.into_iter().filter_map(single))
        {
            self.element(&pointer, scope, "", Some(item));
            self.children(&pointer, item, scope);
        }
        let dependent = append_token(pointer, "dependentSchemas");
        for (pointer, part) in ["allOf", "anyOf", "oneOf"]
            .into_iter()
            .flat_map(numbered)
            .chain(["if", "then", "else", "not"].into_iter().filter_map(single))
            .chain(
                members(schema, "dependentSchemas")
                    .map(|(name, part)| (append_token(&dependent, name), part)),
            )
        {
            self.children(&pointer, part, scope);
        }
    }

    /// Every schema that this one is made of: what it refers to and combines.
    fn parts(&self, schema: &'a Value) -> Vec<&'a Value> {
        let mut seen = HashSet::new();
        let mut parts = Vec::new();
        let mut left = vec![schema];
        while let Some(schema) = left.pop() {
            if !seen.insert(std::ptr::from_ref(schema)) {
                continue;
            }
            parts.push(schema);
            left.extend(self.target(schema));
            for key in ["allOf", "anyOf", "oneOf"] {
                left.extend(list(schema, key));
            }
            left.extend(["then", "else"].iter().filter_map(|key| schema.get(key)));
        }
        parts
    }

    /// The types that a schema allows; `None` when it does not say, or says so
    /// only for some alternatives. Unknown is the safe answer: booleans and
    /// numbers are less often sensitive than text.
    fn types(&mut self, schema: &'a Value, depth: usize) -> Option<u8> {
        if depth > MAX_TYPE_DEPTH {
            return None;
        }
        let key = std::ptr::from_ref(schema);
        if let Some(known) = self.types.get(&key) {
            return *known;
        }
        // The answer inside a cycle.
        self.types.insert(key, None);
        let mut all = vec![stated_types(schema)];
        if let Some(target) = self.target(schema) {
            all.push(self.types(target, depth + 1));
        }
        for part in list(schema, "allOf") {
            all.push(self.types(part, depth + 1));
        }
        for key in ["anyOf", "oneOf"] {
            if schema.get(key).is_some() {
                let mut any = Some(0);
                for part in list(schema, key) {
                    let part = self.types(part, depth + 1);
                    any = any.zip(part).map(|(any, part)| any | part);
                }
                all.push(any);
            }
        }
        let types = all.into_iter().flatten().reduce(|all, one| all & one);
        self.types.insert(key, types);
        types
    }

    fn has_members(&mut self, schema: &'a Value) -> bool {
        let key = std::ptr::from_ref(schema);
        if let Some(known) = self.with_members.get(&key) {
            return *known;
        }
        let found = self
            .parts(schema)
            .iter()
            .any(|part| members(part, "properties").next().is_some());
        self.with_members.insert(key, found);
        found
    }

    /// The names of a scope and of every scope that refers to it.
    fn owners(&self, scope: usize) -> Vec<Vec<String>> {
        let mut seen = BTreeSet::from([scope]);
        let mut left = vec![scope];
        let mut owners = Vec::new();
        while let Some(scope) = left.pop() {
            let Some(scope) = self.scopes.get(scope) else {
                continue;
            };
            let name = words(&scope.name);
            if !name.is_empty() && !owners.contains(&name) {
                owners.push(name);
            }
            left.extend(scope.referrers.iter().filter(|scope| seen.insert(**scope)));
        }
        owners
    }

    fn finish(
        mut self,
        rules: &Rules,
        citations: &BTreeMap<String, SourceMapEntry>,
    ) -> Vec<Element<SourceCitation>> {
        for (from, target) in std::mem::take(&mut self.references) {
            for scope in self.visited.get(&target).into_iter().flatten() {
                if let Some(scope) = self.scopes.get_mut(*scope) {
                    scope.referrers.insert(from);
                }
            }
        }
        let mut owners: HashMap<usize, Vec<Vec<String>>> = HashMap::new();
        // Aliases of one schema are read in the same ways, so each is judged once.
        let mut judged: HashMap<&Found, Option<Confidence>> = HashMap::new();
        let mut elements = Vec::new();
        for (pointer, found) in &self.found {
            // Dropping repeats often leaves one, and one needs no choice.
            let mut seen = HashSet::new();
            let found: Vec<&Found> = found.iter().filter(|found| seen.insert(*found)).collect();
            let citation = citations.get(pointer).and_then(SourceCitation::of);
            let mut element = |found: &Found| Element {
                pointer: pointer.clone(),
                owners: owners
                    .entry(found.scope)
                    .or_insert_with(|| self.owners(found.scope))
                    .clone(),
                name: found.name.clone(),
                kind: found.kind,
                format: found.format.clone(),
                citation: citation.clone(),
            };
            if let [only] = found.as_slice() {
                elements.push(element(only));
                continue;
            }
            // Of several readings the surest counts, but when an override applies
            // to some, then the surest of those that the first one applies to.
            let applied: Vec<Option<&Override>> = found
                .iter()
                .map(|found| override_for(&rules.overrides, pointer, &found.name))
                .collect();
            let first = applied.iter().flatten().next();
            let mut best: Option<(Option<Confidence>, &Found)> = None;
            for (found, applied) in found.iter().copied().zip(&applied) {
                if applied.as_ref() != first {
                    continue;
                }
                let sure = *judged.entry(found).or_insert_with(|| {
                    classify(&rules.dictionary, &element(found)).map(|found| found.confidence)
                });
                if best.as_ref().is_none_or(|(known, _)| *known < sure) {
                    best = Some((sure, found));
                }
            }
            elements.extend(best.map(|(_, found)| element(found)));
        }
        elements
    }
}

/// The name of the shared schema that a `$ref` leads to.
fn shared_name(reference: &Value) -> Option<String> {
    let (parent, name) = reference.as_str()?.rsplit_once('/')?;
    ["/schemas", "/$defs", "/definitions"]
        .iter()
        .any(|end| parent.ends_with(end))
        .then(|| crate::io::pointer::unescape_token(name).ok())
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
    let elements = elements(&contract, rules, &bundle.source_map.elements);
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
        let mut lines = vec![format!(
            "{} of {} element(s) look sensitive ({} without a citation)",
            self.findings.len() + self.uncited.len(),
            self.reviewed,
            self.uncited.len()
        )];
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
            lines.push(format!(
                "  {:<6} {:<9} {}  {place}  ({})",
                confidence.as_str(),
                category.as_str(),
                element.pointer,
                element.because()
            ));
        }
        if !self.dismissed.is_empty() {
            lines.push(format!(
                "not sensitive by override: {}",
                self.dismissed.len()
            ));
            for element in &self.dismissed {
                lines.push(format!("  {}  ({})", element.pointer, element.because()));
            }
        }
        if !self.unused_overrides.is_empty() {
            lines.push(format!(
                "overrides that applied to nothing: {}",
                self.unused_overrides.len()
            ));
            for entry in &self.unused_overrides {
                lines.push(format!(
                    "  {}  ({})",
                    describe(&entry.selector),
                    entry.reason
                ));
            }
        }
        lines.push(format!(
            "Advisory: these are guesses from names and formats (dictionary {}), not facts about \
             the contract.",
            self.dictionary_version
        ));
        lines.iter().map(|line| one_line(line) + "\n").collect()
    }
}

/// Names come from the contract: none may start a line or move the cursor.
fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            line.extend(c.escape_unicode());
        } else {
            line.push(c);
        }
    }
    line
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
        let found: Vec<String> = elements(&contract, &shipped(), &BTreeMap::new())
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
        assert_eq!(elements(&contract, &shipped(), &BTreeMap::new()).len(), 4);
    }

    fn shipped() -> Rules {
        Rules::load(Path::new("/nonexistent"), None).expect("rules")
    }

    /// The pointers of the sensitive elements.
    fn sensitive(contract: &Value, rules: &Rules) -> Vec<String> {
        let elements = elements(contract, rules, &BTreeMap::new());
        review(&rules.dictionary, &rules.overrides, elements)
            .uncited
            .into_iter()
            .map(|entry| entry.pointer)
            .collect()
    }

    /// Component schemas, and the sensitive pointers below them.
    fn check(schemas: Value, expected: &[&str]) {
        let contract = json!({"paths": {}, "components": {"schemas": schemas}});
        let found = sensitive(&contract, &shipped());
        let expected: Vec<String> = expected
            .iter()
            .map(|pointer| format!("/components/schemas/{pointer}"))
            .collect();
        assert_eq!(found, expected, "{contract:#}");
    }

    #[test]
    fn no_keyword_hides_a_member() {
        let secret = json!({"properties": {"password": {"type": "string"}}});
        for key in [
            "items",
            "additionalItems",
            "unevaluatedItems",
            "contains",
            "additionalProperties",
            "unevaluatedProperties",
            "propertyNames",
            "contentSchema",
            "if",
            "then",
            "else",
            "not",
        ] {
            check(
                json!({"A": {key: secret}}),
                &[&format!("A/{key}/properties/password")],
            );
        }
        for key in ["prefixItems", "items", "allOf", "anyOf", "oneOf"] {
            check(
                json!({"A": {key: [{}, secret]}}),
                &[&format!("A/{key}/1/properties/password")],
            );
        }
        for key in [
            "properties",
            "patternProperties",
            "$defs",
            "definitions",
            "dependentSchemas",
        ] {
            check(
                json!({"A": {key: {"a/b~c": secret}}}),
                &[&format!("A/{key}/a~1b~0c/properties/password")],
            );
        }
    }

    #[test]
    fn a_member_is_judged_with_everything_that_holds_it() {
        let number = json!({"properties": {"number": {"type": "string"}}});
        let card = |holder: Value| json!({"A": holder, "X~/": number});
        let refer = json!({"$ref": "#/components/schemas/X~0~1"});
        for holder in [
            refer.clone(),
            json!({"items": refer}),
            json!({"additionalProperties": refer}),
            json!({"oneOf": [refer, {"type": "null"}]}),
            json!({"items": {"allOf": [refer]}}),
        ] {
            check(
                card(json!({"properties": {"cards": holder}})),
                &["X~0~1/properties/number"],
            );
        }
        check(card(json!({"properties": {"things": refer}})), &[]);
        // Through an alias, and through a shared schema that is no component.
        check(
            json!({
                "A": {"properties": {"card": {"$ref": "#/components/schemas/B"}}},
                "B": {"$ref": "#/components/schemas/C/$defs/D"},
                "C": {"$defs": {"D": number}},
            }),
            &["C/$defs/D/properties/number"],
        );
        check(
            json!({
                "A": {"properties": {"card": {"$ref": "#/components/schemas/B/properties/in"}}},
                "B": {"properties": {"in": number}},
            }),
            &["B/properties/in/properties/number"],
        );
    }

    #[test]
    fn a_schema_without_members_is_judged_by_its_name() {
        check(
            json!({
                "Credentials": {"type": "object"},
                "Secrets": {"type": "object", "additionalProperties": {"type": "string"}},
                "Passwords": {"type": "array", "items": {"type": "string"}},
                "Token": {"properties": {"id": {"type": "string"}}},
            }),
            &["Credentials", "Passwords", "Secrets"],
        );
        // And so is everything that refers to it.
        let refer = json!({"$ref": "#/components/schemas/Password"});
        check(
            json!({
                "A": {"properties": {
                    "current": refer,
                    "maybe": {"anyOf": [refer, {"type": "null"}]},
                    "old": {"type": "array", "items": refer},
                }},
                "Password": {"type": "string"},
            }),
            &[
                "A/properties/current",
                "A/properties/maybe",
                "A/properties/old/items",
                "Password",
            ],
        );
        check(
            json!({"A": {"patternProperties": {"^password$": {"type": "string"}, ".*": {}}}}),
            &["A/patternProperties/^password$"],
        );
    }

    #[test]
    fn only_a_certain_boolean_or_number_is_one() {
        for (schema, found) in [
            (json!({"type": "boolean"}), false),
            (json!({"type": ["null", "boolean"]}), false),
            (
                json!({"anyOf": [{"type": "boolean"}, {"type": "null"}]}),
                false,
            ),
            (
                json!({"allOf": [{"type": "boolean"}, {"description": "x"}]}),
                false,
            ),
            (json!({"$ref": "#/components/schemas/Flag"}), false),
            (json!({"type": ["string", "boolean"]}), true),
            (
                json!({"anyOf": [{"type": "boolean"}, {"type": "string"}]}),
                true,
            ),
            (json!({"anyOf": [{"type": "boolean"}, {}]}), true),
            (
                json!({"oneOf": [{"type": "boolean"}, {"enum": ["x"]}]}),
                true,
            ),
            (
                json!({"oneOf": [{"type": "boolean"}, {"$ref": "other.yaml#/T"}]}),
                true,
            ),
            (json!({}), true),
        ] {
            let expected: &[&str] = if found {
                &["A/properties/password"]
            } else {
                &[]
            };
            check(
                json!({"A": {"properties": {"password": schema}}, "Flag": {"type": "boolean"}}),
                expected,
            );
        }
        // Several tokens are a count only when they are a number.
        let tokens = |schema: Value| json!({"A": {"properties": {"tokens": schema}}});
        check(tokens(json!({"type": "integer"})), &[]);
        check(
            tokens(json!({"anyOf": [{"type": "integer"}, {"const": "a"}]})),
            &["A/properties/tokens"],
        );
    }

    #[test]
    fn operations_are_read_through_their_references() {
        let secret = json!({"schema": {"properties": {"password": {"type": "string"}}}});
        let contract = json!({
            "paths": {"/a": {
                "parameters": [{"$ref": "#/components/parameters/Key"}],
                "post": {
                    "parameters": [
                        {"$ref": "#/components/parameters/Key"},
                        {"name": "card", "in": "query", "content": {"a/b": {"schema": {
                            "properties": {"number": {"type": "string"}},
                        }}}},
                    ],
                    "requestBody": {"$ref": "#/components/requestBodies/Login"},
                    "responses": {"200": {"$ref": "#/components/responses/Done"}},
                },
            }},
            "components": {
                "parameters": {"Key": {"name": "X-API-Key", "in": "header"}},
                "requestBodies": {"Login": {"content": {"a/b": secret}}},
                "headers": {"Token": {"schema": {"type": "string"}}},
                "responses": {"Done": {
                    "headers": {"X-Token": {"$ref": "#/components/headers/Token"}},
                    "content": {"a/b": secret},
                }},
            },
        });
        assert_eq!(
            sensitive(&contract, &shipped()),
            [
                "/paths/POST ~1a/parameters/0",
                "/paths/POST ~1a/parameters/1/properties/number",
                "/paths/POST ~1a/requestBody/properties/password",
                "/paths/POST ~1a/responses/200/headers/X-Token",
                "/paths/POST ~1a/responses/200/properties/password",
                "/paths/~1a/parameters/0",
            ]
        );
    }

    /// `current: Password` has two names. An override for either applies, and
    /// the one for the field's own name goes first.
    #[test]
    fn an_override_for_the_own_name_goes_first() {
        let contract = json!({"paths": {}, "components": {"schemas": {
            "A": {"properties": {"current": {"$ref": "#/components/schemas/Password"}}},
            "Password": {"type": "string"},
        }}});
        let own = "[[override]]\nname = \"current\"\nsensitive = false\nreason = \"r\"\n";
        let shared = "[[override]]\nname = \"password\"\nsensitive = true\n\
                      category = \"pii\"\nconfidence = \"low\"\nreason = \"r\"\n";
        for (text, expected) in [
            (own.to_owned(), &["Password"][..]),
            (shared.to_owned(), &["A/properties/current", "Password"]),
            (format!("{shared}{own}"), &["Password"]),
        ] {
            let mut rules = shipped();
            rules.add(&text).expect("overrides");
            let expected: Vec<String> = expected
                .iter()
                .map(|pointer| format!("/components/schemas/{pointer}"))
                .collect();
            assert_eq!(sensitive(&contract, &rules), expected, "{text}");
        }
    }

    #[test]
    fn a_name_cannot_forge_a_line() {
        assert_eq!(
            one_line("a\u{1b}[2J\n\u{202e}é"),
            "a\\u{1b}[2J\\u{a}\\u{202e}é"
        );
    }
}
