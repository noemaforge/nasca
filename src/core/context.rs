//! What a budgeted contract view shows and leaves out (issue #147).
//!
//! Mirrors `formal/NascaProofs/Context.lean`. The text of the lines and
//! markers, and the order of the schemas, are made in [`crate::context`].

use std::collections::BTreeMap;

use super::bundle::Entry;

/// One printed line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line<P> {
    /// Characters, the newline included.
    pub cost: usize,
    /// The contract element whose evidence the line shows.
    pub pointer: Option<P>,
}

/// An operation with its details, or a schema with its fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block<P> {
    /// The operation or schema itself.
    pub head: Line<P>,
    /// Its details or fields.
    pub lines: Vec<Line<P>>,
}

/// What a truncation marker counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    /// Details of the operation with this index.
    Details(usize),
    /// Schemas.
    Schemas,
    /// Fields of the schema with this index.
    Fields(usize),
    /// Attention flags.
    Flags,
}

/// An optional line and the marker that counts it when it is hidden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item<'a, P> {
    /// The marker's group.
    pub group: Group,
    /// The line.
    pub line: &'a Line<P>,
}

/// A contract as lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract<P> {
    /// Cost of the title and the section headings.
    pub base: usize,
    /// Operations in print order. Their heads are always printed.
    pub operations: Vec<Block<P>>,
    /// Schemas, most important first.
    pub schemas: Vec<Block<P>>,
    /// Attention flags, most important first.
    pub flags: Vec<Line<P>>,
}

/// Every optional line, most important first: each operation's first detail,
/// then every second one, and so on; then each schema with its fields; then the
/// flags.
#[must_use]
pub fn items<P>(contract: &Contract<P>) -> Vec<Item<'_, P>> {
    let longest = contract
        .operations
        .iter()
        .map(|block| block.lines.len())
        .max()
        .unwrap_or(0);
    let mut items = Vec::new();
    for rank in 0..longest {
        for (index, block) in contract.operations.iter().enumerate() {
            if let Some(line) = block.lines.get(rank) {
                items.push(Item {
                    group: Group::Details(index),
                    line,
                });
            }
        }
    }
    for (index, block) in contract.schemas.iter().enumerate() {
        items.push(Item {
            group: Group::Schemas,
            line: &block.head,
        });
        items.extend(block.lines.iter().map(|line| Item {
            group: Group::Fields(index),
            line,
        }));
    }
    items.extend(contract.flags.iter().map(|line| Item {
        group: Group::Flags,
        line,
    }));
    items
}

/// The truncation markers of the view with the first `count` optional lines,
/// and the number each one states. The fields of a hidden schema have no marker
/// of their own.
#[must_use]
pub fn markers<P>(contract: &Contract<P>, count: usize) -> BTreeMap<Group, usize> {
    let items = items(contract);
    let (shown, hidden) = items.split_at(count.min(items.len()));
    let schemas = shown
        .iter()
        .filter(|item| item.group == Group::Schemas)
        .count();
    let mut markers = BTreeMap::new();
    for item in hidden {
        if !matches!(item.group, Group::Fields(schema) if schema >= schemas) {
            *markers.entry(item.group).or_insert(0) += 1;
        }
    }
    markers
}

/// The cost of every view, by the number of optional lines it shows.
#[must_use]
pub fn costs<P>(contract: &Contract<P>, marker_cost: impl Fn(Group, usize) -> usize) -> Vec<usize> {
    let items = items(contract);
    let mut lines = contract.base
        + contract
            .operations
            .iter()
            .map(|block| block.head.cost)
            .sum::<usize>()
        + items.iter().map(|item| item.line.cost).sum::<usize>();
    // From the full view, hide one line at a time and keep the markers.
    let mut hidden: BTreeMap<Group, usize> = BTreeMap::new();
    let marker = |group: Group, number: usize| {
        if number == 0 {
            0
        } else {
            marker_cost(group, number)
        }
    };
    let mut marked = 0;
    let mut costs = vec![lines];
    for item in items.iter().rev() {
        lines -= item.line.cost;
        if item.group == Group::Schemas {
            // The schema that is hidden now is the last shown one. Its fields
            // are hidden already, and the schema marker counts it instead.
            let number = hidden.get(&Group::Schemas).copied().unwrap_or(0);
            let schema = contract.schemas.len() - 1 - number;
            let fields = hidden.remove(&Group::Fields(schema)).unwrap_or(0);
            marked -= marker(Group::Fields(schema), fields);
        }
        let number = hidden.entry(item.group).or_insert(0);
        marked -= marker(item.group, *number);
        *number += 1;
        marked += marker(item.group, *number);
        costs.push(lines + marked);
    }
    costs.reverse();
    costs
}

/// How many optional lines to show within `budget`: the most that fit. `None`
/// when no view fits.
#[must_use]
pub fn plan(costs: &[usize], budget: usize) -> Option<usize> {
    costs.iter().rposition(|cost| *cost <= budget)
}

/// The smallest budget that some view fits. It can be less than the cost of the
/// view without optional lines: a marker can cost more than its line.
#[must_use]
pub fn smallest(costs: &[usize]) -> usize {
    costs.iter().copied().min().unwrap_or(0)
}

/// The elements whose lines the view prints, operations first.
fn visible<P>(contract: &Contract<P>, count: usize) -> impl Iterator<Item = &Line<P>> {
    contract.operations.iter().map(|block| &block.head).chain(
        items(contract)
            .into_iter()
            .take(count)
            .map(|item| item.line),
    )
}

/// The citations the view prints, as the evidence sidecar has them.
#[must_use]
pub fn citations<P: PartialEq + Clone + Ord, G, C: Clone>(
    contract: &Contract<P>,
    entries: &[Entry<P, G, C>],
    count: usize,
) -> Vec<(P, C)> {
    let mut by_pointer: BTreeMap<&P, &Entry<P, G, C>> = BTreeMap::new();
    for entry in entries {
        by_pointer.entry(&entry.pointer).or_insert(entry);
    }
    visible(contract, count)
        .filter_map(|line| {
            let pointer = line.pointer.as_ref()?;
            let citation = by_pointer.get(pointer)?.citation.clone()?;
            Some((pointer.clone(), citation))
        })
        .collect()
}
