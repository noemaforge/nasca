//! What an exported contract bundle may claim (issue #136).
//!
//! Mirrors `formal/NascaProofs/Bundle.lean`: an export is refused when the
//! contract and its evidence sidecar disagree, and otherwise every source-map
//! row restates one contract element and its sidecar entry. Reading and
//! writing files stay in [`crate::export`].

use std::collections::{BTreeMap, BTreeSet};

/// One element of the contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element<P> {
    /// Canonical pointer.
    pub pointer: P,
    /// The operation the element is part of; `None` for shared components.
    pub owner: Option<P>,
    /// Whether the element must have evidence.
    pub required: bool,
}

/// One entry of the evidence sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<P, G, C> {
    /// Canonical pointer.
    pub pointer: P,
    /// Evidence grade.
    pub grade: G,
    /// Citation, when the entry has one.
    pub citation: Option<C>,
}

/// One row of the source map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row<P, G, C> {
    /// Canonical pointer.
    pub pointer: P,
    /// The operation the element is part of.
    pub owner: Option<P>,
    /// Evidence grade.
    pub grade: G,
    /// Citation, when the entry has one.
    pub citation: Option<C>,
}

/// Entries by pointer. The first entry for a pointer wins.
fn index<P: Ord, G, C>(entries: &[Entry<P, G, C>]) -> BTreeMap<&P, &Entry<P, G, C>> {
    let mut by_pointer = BTreeMap::new();
    for entry in entries {
        by_pointer.entry(&entry.pointer).or_insert(entry);
    }
    by_pointer
}

/// Required elements without an entry.
#[must_use]
pub fn gaps<P: Ord + Clone, G, C>(elements: &[Element<P>], entries: &[Entry<P, G, C>]) -> Vec<P> {
    let by_pointer = index(entries);
    elements
        .iter()
        .filter(|element| element.required && !by_pointer.contains_key(&element.pointer))
        .map(|element| element.pointer.clone())
        .collect()
}

/// Entries for something the contract does not contain.
#[must_use]
pub fn orphans<P: Ord + Clone, G, C>(
    elements: &[Element<P>],
    entries: &[Entry<P, G, C>],
) -> Vec<P> {
    let known: BTreeSet<&P> = elements.iter().map(|element| &element.pointer).collect();
    entries
        .iter()
        .filter(|entry| !known.contains(&entry.pointer))
        .map(|entry| entry.pointer.clone())
        .collect()
}

/// The source map, or `None` when the contract and the sidecar disagree.
#[must_use]
pub fn source_map<P: Ord + Clone, G: Clone, C: Clone>(
    elements: &[Element<P>],
    entries: &[Entry<P, G, C>],
) -> Option<Vec<Row<P, G, C>>> {
    if !gaps(elements, entries).is_empty() || !orphans(elements, entries).is_empty() {
        return None;
    }
    let by_pointer = index(entries);
    Some(
        elements
            .iter()
            .filter_map(|element| {
                by_pointer.get(&element.pointer).map(|entry| Row {
                    pointer: element.pointer.clone(),
                    owner: element.owner.clone(),
                    grade: entry.grade.clone(),
                    citation: entry.citation.clone(),
                })
            })
            .collect(),
    )
}

/// The pointers listed for one operation.
#[must_use]
pub fn operation_pointers<P: PartialEq + Clone, G, C>(
    operation: &P,
    map: &[Row<P, G, C>],
) -> Vec<P> {
    map.iter()
        .filter(|row| row.owner.as_ref() == Some(operation))
        .map(|row| row.pointer.clone())
        .collect()
}

/// The parameters in force for an operation: its own, then those of its path
/// that it does not override. `key` identifies a parameter.
#[must_use]
pub fn effective_parameters<T: Clone, K: Ord>(
    operation: &[T],
    path: &[T],
    key: impl Fn(&T) -> K,
) -> Vec<T> {
    let own: BTreeSet<K> = operation.iter().map(&key).collect();
    let inherited = path
        .iter()
        .filter(|parameter| !own.contains(&key(parameter)));
    operation.iter().chain(inherited).cloned().collect()
}

/// What a path item says under a key, such as `get` or `parameters`. Its layers
/// are the item itself and then what its `$ref` leads to, one after the other:
/// OpenAPI 3.1 lets an item have members beside its `$ref`. The first layer that
/// has the key decides, and the whole value is taken. `find` looks in one layer;
/// it can pass over a value that is not one, such as an empty `get:`.
pub fn member<L, T>(layers: &[L], find: impl Fn(&L) -> Option<T>) -> Option<T> {
    layers.iter().find_map(find)
}

/// The security in force for an operation: its own, `[]` included, or else the
/// document's.
#[must_use]
pub fn effective_security<T>(operation: Option<T>, document: Option<T>) -> Option<T> {
    operation.or(document)
}

/// What names an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name<P> {
    /// `METHOD /path`, unique among operations.
    pub route: P,
    /// `operationId`.
    pub id: Option<P>,
}

/// The key of each operation in `operations.json`: its id when no other
/// operation has the same id or is called that, and its route otherwise. No two
/// operations share a key.
#[must_use]
pub fn operation_keys<P: Ord + Clone>(names: &[Name<P>]) -> Vec<P> {
    let routes: BTreeSet<&P> = names.iter().map(|name| &name.route).collect();
    let mut uses: BTreeMap<&P, usize> = BTreeMap::new();
    for id in names.iter().filter_map(|name| name.id.as_ref()) {
        *uses.entry(id).or_default() += 1;
    }
    names
        .iter()
        .map(|name| match &name.id {
            Some(id) if uses[id] == 1 && !routes.contains(id) => id.clone(),
            _ => name.route.clone(),
        })
        .collect()
}
