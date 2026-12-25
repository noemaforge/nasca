//! A port may write out a schema that the original refers to (issue #190).
//!
//! Mirrors `formal/NascaProofs/SchemaInline.lean`. Before the port gate looks
//! for differences, [`align_contracts`] aligns the two contracts:
//!
//! - where one side has a reference and the other an inline schema, the
//!   reference is replaced by the schema that it names;
//! - where both have a reference, both stay, so a rename is reported as before;
//! - a schema that only one side declares is dropped if some reference to it was
//!   replaced and no label mentions it.
//!
//! It gives up, with `None`, rather than guess. The contracts are then compared
//! as they were written. [`crate::core::fingerprint`] turns a fingerprint into
//! these schemas and back, as the model's comment asks.

use std::collections::{BTreeMap, BTreeSet};

/// A schema as written. `T` is a name or a key, and `L` everything of a schema
/// that is not a subschema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Schema<T, L> {
    /// A reference to a declared schema.
    Ref(T),
    /// An inline schema.
    Node(L, Fields<T, L>),
}

/// Schemas under keys: the fields of a schema, the declared schemas by name, or
/// the places where operations use a schema.
pub type Fields<T, L> = Vec<(T, Schema<T, L>)>;

/// A contract's declared schemas and the ones its operations use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract<T, L> {
    /// Declared schemas by name.
    pub declared: Fields<T, L>,
    /// Used schemas by place.
    pub uses: Fields<T, L>,
}

/// The work that an alignment may always do before it gives up: one for each
/// schema it visits, and the weight of each label it copies. Schemas that refer
/// to each other can unfold without end, and faster than they nest.
const MIN_WORK: usize = 100_000;
/// How often it may, on top of that, do the work of reading both contracts once.
/// A port that writes out every schema takes about once or twice.
const READINGS: usize = 4;

type Declared<'a, T, L> = BTreeMap<&'a T, &'a Schema<T, L>>;
type Pair<T, L> = (Schema<T, L>, Schema<T, L>);
type FieldsRef<'a, T, L> = (&'a L, &'a [(T, Schema<T, L>)]);

/// The first declaration of each name.
fn index<T: Ord, L>(fields: &[(T, Schema<T, L>)]) -> Declared<'_, T, L> {
    let mut found = BTreeMap::new();
    for (name, schema) in fields {
        found.entry(name).or_insert(schema);
    }
    found
}

/// The inline schema at a place, once a reference is followed. A declaration
/// that is itself a reference is not followed.
fn head<'a, T: Ord, L>(
    declared: &Declared<'a, T, L>,
    schema: &'a Schema<T, L>,
) -> Option<FieldsRef<'a, T, L>> {
    let schema = match schema {
        Schema::Ref(name) => declared.get(name).copied()?,
        node @ Schema::Node(..) => node,
    };
    match schema {
        Schema::Node(label, fields) => Some((label, fields)),
        Schema::Ref(_) => None,
    }
}

fn same_keys<T: PartialEq, L>(left: &[(T, Schema<T, L>)], right: &[(T, Schema<T, L>)]) -> bool {
    left.iter()
        .map(|(key, _)| key)
        .eq(right.iter().map(|(key, _)| key))
}

/// The two sides, the references replaced so far, and the work left.
struct Aligner<'a, T, L> {
    from: Declared<'a, T, L>,
    to: Declared<'a, T, L>,
    work: usize,
    weigh: fn(&L) -> usize,
    replaced: Vec<(bool, &'a T)>,
}

impl<'a, T: Ord + Clone, L: Clone> Aligner<'a, T, L> {
    fn new(
        from: &'a [(T, Schema<T, L>)],
        to: &'a [(T, Schema<T, L>)],
        weigh: fn(&L) -> usize,
    ) -> Self {
        Self {
            from: index(from),
            to: index(to),
            work: MIN_WORK,
            weigh,
            replaced: Vec::new(),
        }
    }

    /// Aligns two places. Gives up when the fuel or the work runs out, and on
    /// one name that only one side declares.
    fn align(
        &mut self,
        fuel: usize,
        a: &'a Schema<T, L>,
        b: &'a Schema<T, L>,
    ) -> Option<Pair<T, L>> {
        self.work = self.work.checked_sub(1)?;
        if let (Schema::Ref(name), Schema::Ref(other)) = (a, b) {
            let half_declared =
                name == other && self.from.contains_key(name) != self.to.contains_key(name);
            return (!half_declared).then(|| (a.clone(), b.clone()));
        }
        let fuel = fuel.checked_sub(1)?;
        let (Some((label, fields)), Some((other_label, other_fields))) =
            (head(&self.from, a), head(&self.to, b))
        else {
            return Some((a.clone(), b.clone()));
        };
        let weight = (self.weigh)(label).saturating_add((self.weigh)(other_label));
        self.work = self.work.checked_sub(weight)?;
        match (a, b) {
            (Schema::Ref(name), _) => self.replaced.push((false, name)),
            (_, Schema::Ref(name)) => self.replaced.push((true, name)),
            _ => {}
        }
        let (new, other_new) = self.align_fields(fuel, fields, other_fields)?;
        Some((
            Schema::Node(label.clone(), new),
            Schema::Node(other_label.clone(), other_new),
        ))
    }

    /// Aligns two field lists: by position when the keys are the same, otherwise
    /// the values whose key the other list has too.
    fn align_fields(
        &mut self,
        fuel: usize,
        left: &'a [(T, Schema<T, L>)],
        right: &'a [(T, Schema<T, L>)],
    ) -> Option<(Fields<T, L>, Fields<T, L>)> {
        if same_keys(left, right) {
            let mut new = Vec::with_capacity(left.len());
            let mut other_new = Vec::with_capacity(right.len());
            for ((key, value), (_, other)) in left.iter().zip(right) {
                let (value, other) = self.align(fuel, value, other)?;
                new.push((key.clone(), value));
                other_new.push((key.clone(), other));
            }
            return Some((new, other_new));
        }
        let (in_left, in_right) = (index(left), index(right));
        // Each pair is aligned once. Twice would double the work at every level.
        let mut aligned = BTreeMap::new();
        let mut new = Vec::with_capacity(left.len());
        for (key, value) in left {
            let value = match in_right.get(key) {
                Some(other) => {
                    let (value, other) = self.align(fuel, value, other)?;
                    aligned.entry(key).or_insert(other);
                    value
                }
                None => value.clone(),
            };
            new.push((key.clone(), value));
        }
        let mut other_new = Vec::with_capacity(right.len());
        for (key, value) in right {
            let value = match (aligned.remove(key), in_left.get(key)) {
                (Some(value), _) => value,
                // A key that the list repeats.
                (None, Some(other)) => self.align(fuel, other, value)?.1,
                (None, None) => value.clone(),
            };
            other_new.push((key.clone(), value));
        }
        Some((new, other_new))
    }

    /// Aligns two declarations of one name. A declaration that is a reference
    /// stays one.
    fn align_bodies(
        &mut self,
        fuel: usize,
        a: &'a Schema<T, L>,
        b: &'a Schema<T, L>,
    ) -> Option<Pair<T, L>> {
        match (a, b) {
            (Schema::Ref(_), Schema::Node(..)) | (Schema::Node(..), Schema::Ref(_)) => {
                Some((a.clone(), b.clone()))
            }
            _ => self.align(fuel, a, b),
        }
    }
}

#[cfg(test)]
type Aligned<'a, T, L> = (Option<Pair<T, L>>, Vec<(bool, &'a T)>);

/// Aligns two places, and lists the references that were replaced: `false`
/// marks a name of the original. For the oracle; [`align_contracts`] is the
/// entry point.
#[cfg(test)]
pub(crate) fn align<'a, T: Ord + Clone, L: Clone>(
    from: &'a [(T, Schema<T, L>)],
    to: &'a [(T, Schema<T, L>)],
    fuel: usize,
    a: &'a Schema<T, L>,
    b: &'a Schema<T, L>,
) -> Aligned<'a, T, L> {
    let mut aligner = Aligner::new(from, to, |_| 0);
    let aligned = aligner.align(fuel, a, b);
    (aligned, aligner.replaced)
}

/// The work of visiting every schema once.
fn size<T, L>(fields: &[(T, Schema<T, L>)], weigh: fn(&L) -> usize) -> usize {
    fields.iter().fold(0, |total, (_, schema)| {
        total.saturating_add(match schema {
            Schema::Ref(_) => 1,
            Schema::Node(label, fields) => size(fields, weigh)
                .saturating_add(weigh(label))
                .saturating_add(1),
        })
    })
}

/// Aligns two contracts, or gives up. `mentions` holds every declared name that
/// a label of either contract mentions, and `weigh` tells what copying a label
/// costs, next to the 1 of visiting its schema.
#[must_use]
pub fn align_contracts<T: Ord + Clone, L: Clone>(
    fuel: usize,
    weigh: fn(&L) -> usize,
    mentions: &BTreeSet<T>,
    a: &Contract<T, L>,
    b: &Contract<T, L>,
) -> Option<(Contract<T, L>, Contract<T, L>)> {
    let mut aligner = Aligner::new(&a.declared, &b.declared, weigh);
    for fields in [&a.declared, &a.uses, &b.declared, &b.uses] {
        let size = size(fields, weigh).saturating_mul(READINGS);
        aligner.work = aligner.work.saturating_add(size);
    }
    let (uses, other_uses) = aligner.align_fields(fuel, &a.uses, &b.uses)?;
    let mut shared = BTreeMap::new();
    for (name, body) in &a.declared {
        if let Some(other) = aligner.to.get(name).copied() {
            shared.insert(name, aligner.align_bodies(fuel, body, other)?);
        }
    }
    let replaced: BTreeSet<(bool, &T)> = aligner.replaced.into_iter().collect();
    let stays = |side: bool, name: &T| mentions.contains(name) || !replaced.contains(&(side, name));
    let mut declared = Vec::new();
    for (name, body) in &a.declared {
        match shared.get(name) {
            Some((body, _)) => declared.push((name.clone(), body.clone())),
            None if stays(false, name) => declared.push((name.clone(), body.clone())),
            None => {}
        }
    }
    let mut other_declared = Vec::new();
    for (name, body) in &b.declared {
        match shared.get(name) {
            Some((_, body)) => other_declared.push((name.clone(), body.clone())),
            None if stays(true, name) => other_declared.push((name.clone(), body.clone())),
            None => {}
        }
    }
    Some((
        Contract { declared, uses },
        Contract {
            declared: other_declared,
            uses: other_uses,
        },
    ))
}
