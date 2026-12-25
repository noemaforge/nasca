//! Checking a probe plan against a port's contract, and comparing two probe
//! runs (issue #142).
//!
//! Mirrors `formal/NascaProofs/ProbeReplay.lean`. Reading plans, contracts and
//! workspaces stays in [`crate::port_probe`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// A path segment, of a step or of a contract path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment<T> {
    /// A saved variable in a step, a path parameter in a contract.
    Hole,
    /// Literal text.
    Literal(T),
}

/// What a contract declares for one operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation<T> {
    /// HTTP method.
    pub method: T,
    /// Path segments.
    pub path: Vec<Segment<T>>,
    /// Names of query, header and API-key parameters.
    pub params: Vec<T>,
    /// Exact response statuses.
    pub statuses: Vec<u16>,
    /// Response status classes: 4 is `4XX`.
    pub classes: Vec<u16>,
    /// Whether there is a `default` response.
    pub has_default: bool,
    /// Whether a request body is declared.
    pub has_body: bool,
}

/// What one probe step uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step<T> {
    /// HTTP method.
    pub method: T,
    /// Path segments.
    pub path: Vec<Segment<T>>,
    /// Names of the parameters it sends.
    pub params: Vec<T>,
    /// Statuses it expects.
    pub statuses: Vec<u16>,
    /// Whether it sends a body.
    pub has_body: bool,
}

/// Why a step is not covered by a contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem<T> {
    /// No operation has the step's method and path.
    NoOperation,
    /// The operation does not declare this parameter.
    UndeclaredParam(T),
    /// The operation does not declare this status.
    UndeclaredStatus(u16),
    /// The operation declares no request body.
    UndeclaredBody,
}

fn segment_fits<T: PartialEq>(step: &Segment<T>, contract: &Segment<T>) -> bool {
    match (step, contract) {
        (_, Segment::Hole) => true,
        (Segment::Literal(step), Segment::Literal(contract)) => step == contract,
        (Segment::Hole, Segment::Literal(_)) => false,
    }
}

fn path_fits<T: PartialEq>(step: &[Segment<T>], contract: &[Segment<T>]) -> bool {
    step.len() == contract.len()
        && step
            .iter()
            .zip(contract)
            .all(|(step, contract)| segment_fits(step, contract))
}

/// Index of the operation a step calls. An identical path wins over a
/// parameter: `/nodes/search` is not `/nodes/{id}`.
#[must_use]
pub fn select_operation<T: PartialEq>(
    operations: &[Operation<T>],
    method: &T,
    path: &[Segment<T>],
) -> Option<usize> {
    operations
        .iter()
        .position(|op| op.method == *method && op.path == path)
        .or_else(|| {
            operations
                .iter()
                .position(|op| op.method == *method && path_fits(path, &op.path))
        })
}

fn status_declared<T>(op: &Operation<T>, status: u16) -> bool {
    op.statuses.contains(&status) || op.classes.contains(&(status / 100)) || op.has_default
}

fn step_problems<T: PartialEq + Clone>(
    operations: &[Operation<T>],
    step: &Step<T>,
) -> Vec<Problem<T>> {
    let Some(index) = select_operation(operations, &step.method, &step.path) else {
        return vec![Problem::NoOperation];
    };
    let op = &operations[index];
    let params = step
        .params
        .iter()
        .filter(|name| !op.params.contains(name))
        .cloned()
        .map(Problem::UndeclaredParam);
    let statuses = step
        .statuses
        .iter()
        .filter(|status| !status_declared(op, **status))
        .copied()
        .map(Problem::UndeclaredStatus);
    let body = (step.has_body && !op.has_body).then_some(Problem::UndeclaredBody);
    params.chain(statuses).chain(body).collect()
}

/// Every problem of a plan, with the index of its step. Empty means that the
/// contract covers the plan.
#[must_use]
pub fn plan_problems<T: PartialEq + Clone>(
    operations: &[Operation<T>],
    steps: &[Step<T>],
) -> Vec<(usize, Problem<T>)> {
    steps
        .iter()
        .enumerate()
        .flat_map(|(index, step)| {
            step_problems(operations, step)
                .into_iter()
                .map(move |problem| (index, problem))
        })
        .collect()
}

/// How two runs compare at one element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Agreement {
    /// Both runs observed it, and observed the same.
    Agreement,
    /// Both runs observed it, and observed something different.
    Mismatch,
    /// Only the original's run observed it.
    OriginalOnly,
    /// Only the port's run observed it.
    PortOnly,
    /// Both runs tried, and neither observed anything.
    Unobserved,
}

/// Compare what two runs observed at one element.
#[must_use]
pub fn classify<D: Ord>(original: &BTreeSet<D>, port: &BTreeSet<D>) -> Agreement {
    match (original.is_empty(), port.is_empty()) {
        (true, true) => Agreement::Unobserved,
        (false, true) => Agreement::OriginalOnly,
        (true, false) => Agreement::PortOnly,
        (false, false) if original == port => Agreement::Agreement,
        (false, false) => Agreement::Mismatch,
    }
}

/// Every element either run tried to observe, compared. A key with an empty
/// set is an attempt without an answer.
#[must_use]
pub fn compare<K: Ord + Clone, D: Ord>(
    original: &BTreeMap<K, BTreeSet<D>>,
    port: &BTreeMap<K, BTreeSet<D>>,
) -> BTreeMap<K, Agreement> {
    let nothing = BTreeSet::new();
    original
        .keys()
        .chain(port.keys())
        .map(|key| {
            let result = classify(
                original.get(key).unwrap_or(&nothing),
                port.get(key).unwrap_or(&nothing),
            );
            (key.clone(), result)
        })
        .collect()
}
