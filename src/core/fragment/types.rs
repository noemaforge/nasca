use crate::core::probe::PrimType;
use serde::{Deserialize, Serialize};
use std::fmt;

use super::enums::FragmentError;

/// A `file:line` citation with its self-contained source snippet.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Citation {
    /// Repo-relative file path exactly as cited.
    pub file: String,
    /// First cited line, 1-based.
    pub start_line: u32,
    /// Last cited line, 1-based, inclusive.
    pub end_line: u32,
    /// Exact source text at `[start_line..=end_line]`.
    pub snippet: String,
}

impl Citation {
    /// Validate citation presence and basic line-range sanity.
    pub fn validate(&self) -> Result<(), FragmentError> {
        self.validate_at("citation")
    }

    /// Validate citation presence and basic line-range sanity at `pointer`.
    pub fn validate_at(&self, pointer: &str) -> Result<(), FragmentError> {
        if self.file.trim().is_empty() {
            return Err(FragmentError::InvalidCitation {
                pointer: pointer.to_owned(),
                reason: "file must not be empty".to_owned(),
            });
        }
        if self.snippet.is_empty() {
            return Err(FragmentError::InvalidCitation {
                pointer: pointer.to_owned(),
                reason: "snippet must not be empty".to_owned(),
            });
        }
        if self.start_line == 0 {
            return Err(FragmentError::InvalidCitation {
                pointer: pointer.to_owned(),
                reason: "start_line must be >= 1".to_owned(),
            });
        }
        if self.end_line < self.start_line {
            return Err(FragmentError::InvalidCitation {
                pointer: pointer.to_owned(),
                reason: "end_line must be >= start_line".to_owned(),
            });
        }
        Ok(())
    }
}

/// JSON Schema / OpenAPI 3.1 scalar and container types accepted by the
/// contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaType {
    /// JSON string.
    String,
    /// JSON integer.
    Integer,
    /// JSON number (integer or floating point).
    Number,
    /// JSON boolean.
    Boolean,
    /// JSON array.
    Array,
    /// JSON object.
    Object,
    /// JSON null.
    Null,
}

impl SchemaType {
    /// Stable JSON spelling of the schema type.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Array => "array",
            Self::Object => "object",
            Self::Null => "null",
        }
    }

    /// Parse a `schema_type` spelling.
    pub fn parse(value: &str) -> Result<Self, FragmentError> {
        match value {
            "string" => Ok(Self::String),
            "integer" => Ok(Self::Integer),
            "number" => Ok(Self::Number),
            "boolean" => Ok(Self::Boolean),
            "array" => Ok(Self::Array),
            "object" => Ok(Self::Object),
            "null" => Ok(Self::Null),
            other => Err(FragmentError::InvalidSchemaType {
                value: other.to_owned(),
            }),
        }
    }

    /// Map to the probe model's primitive type tag.
    #[must_use]
    pub const fn to_prim_type(self) -> PrimType {
        match self {
            Self::String => PrimType::String,
            Self::Integer => PrimType::Int,
            Self::Number => PrimType::Number,
            Self::Boolean => PrimType::Bool,
            Self::Array => PrimType::Array,
            Self::Object => PrimType::Object,
            Self::Null => PrimType::Null,
        }
    }

    /// Map from the probe model's primitive type tag.
    #[must_use]
    pub const fn from_prim_type(prim: PrimType) -> Self {
        match prim {
            PrimType::String => Self::String,
            PrimType::Int => Self::Integer,
            PrimType::Number => Self::Number,
            PrimType::Bool => Self::Boolean,
            PrimType::Array => Self::Array,
            PrimType::Object => Self::Object,
            PrimType::Null => Self::Null,
        }
    }
}

/// An allowed value of a schema: a string or a number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnumValue {
    /// A string.
    Text(String),
    /// A number.
    Number(serde_json::Number),
}

impl EnumValue {
    /// Whether a schema of this type can have the value.
    #[must_use]
    pub fn fits(&self, schema_type: SchemaType) -> bool {
        match self {
            Self::Text(_) => schema_type == SchemaType::String,
            Self::Number(value) => match schema_type {
                SchemaType::Integer => is_integer(value),
                SchemaType::Number => true,
                _ => false,
            },
        }
    }

    /// The value as JSON.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Text(value) => serde_json::Value::String(value.clone()),
            Self::Number(value) => serde_json::Value::Number(value.clone()),
        }
    }

    /// Whether two values are equal as JSON Schema compares them: `1` is `1.0`.
    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(left), Self::Text(right)) => left == right,
            (Self::Number(left), Self::Number(right)) => {
                left == right
                    || (left.is_f64() || right.is_f64()) && left.as_f64() == right.as_f64()
            }
            _ => false,
        }
    }
}

impl fmt::Display for EnumValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.to_json().fmt(f)
    }
}

pub(super) fn is_integer(value: &serde_json::Number) -> bool {
    value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|value| value.fract() == 0.0)
}

/// A value with the citation of the code that shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cited<T> {
    /// The value.
    pub value: T,
    /// Where the code shows it.
    pub citation: Citation,
}

/// The bounds of a schema, in the order in which they are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bound {
    /// `minimum`
    Minimum,
    /// `maximum`
    Maximum,
    /// `exclusiveMinimum`
    ExclusiveMinimum,
    /// `exclusiveMaximum`
    ExclusiveMaximum,
    /// `minLength`
    MinLength,
    /// `maxLength`
    MaxLength,
    /// `minItems`
    MinItems,
    /// `maxItems`
    MaxItems,
}

impl Bound {
    /// Every bound.
    pub const ALL: [Self; 8] = [
        Self::Minimum,
        Self::Maximum,
        Self::ExclusiveMinimum,
        Self::ExclusiveMaximum,
        Self::MinLength,
        Self::MaxLength,
        Self::MinItems,
        Self::MaxItems,
    ];

    /// The JSON Schema keyword.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Minimum => "minimum",
            Self::Maximum => "maximum",
            Self::ExclusiveMinimum => "exclusiveMinimum",
            Self::ExclusiveMaximum => "exclusiveMaximum",
            Self::MinLength => "minLength",
            Self::MaxLength => "maxLength",
            Self::MinItems => "minItems",
            Self::MaxItems => "maxItems",
        }
    }

    /// Whether a schema of this type can have the bound.
    #[must_use]
    pub const fn fits(self, schema_type: SchemaType) -> bool {
        match self {
            Self::Minimum | Self::Maximum | Self::ExclusiveMinimum | Self::ExclusiveMaximum => {
                matches!(schema_type, SchemaType::Integer | SchemaType::Number)
            }
            Self::MinLength | Self::MaxLength => matches!(schema_type, SchemaType::String),
            Self::MinItems | Self::MaxItems => matches!(schema_type, SchemaType::Array),
        }
    }

    /// Whether the bound counts characters or items.
    const fn counts(self) -> bool {
        !matches!(
            self,
            Self::Minimum | Self::Maximum | Self::ExclusiveMinimum | Self::ExclusiveMaximum
        )
    }
}

/// What the citation of one constraint has to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Constraint {
    /// An allowed value.
    Value(EnumValue),
    /// The regular expression.
    Pattern(String),
    /// A bound.
    Bound(Bound, serde_json::Number),
}

/// The allowed values and the bounds of a schema, each with its own citation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Constraints {
    /// The allowed values (`enum`). They are kept as a whole or not at all.
    #[serde(default, rename = "enum", skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Cited<EnumValue>>,
    /// `minimum`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<Box<Cited<serde_json::Number>>>,
    /// `maximum`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<Box<Cited<serde_json::Number>>>,
    /// `exclusiveMinimum`
    #[serde(
        default,
        alias = "exclusiveMinimum",
        skip_serializing_if = "Option::is_none"
    )]
    pub exclusive_minimum: Option<Box<Cited<serde_json::Number>>>,
    /// `exclusiveMaximum`
    #[serde(
        default,
        alias = "exclusiveMaximum",
        skip_serializing_if = "Option::is_none"
    )]
    pub exclusive_maximum: Option<Box<Cited<serde_json::Number>>>,
    /// `minLength`
    #[serde(default, alias = "minLength", skip_serializing_if = "Option::is_none")]
    pub min_length: Option<Box<Cited<serde_json::Number>>>,
    /// `maxLength`
    #[serde(default, alias = "maxLength", skip_serializing_if = "Option::is_none")]
    pub max_length: Option<Box<Cited<serde_json::Number>>>,
    /// `minItems`
    #[serde(default, alias = "minItems", skip_serializing_if = "Option::is_none")]
    pub min_items: Option<Box<Cited<serde_json::Number>>>,
    /// `maxItems`
    #[serde(default, alias = "maxItems", skip_serializing_if = "Option::is_none")]
    pub max_items: Option<Box<Cited<serde_json::Number>>>,
}

impl Constraints {
    /// Whether nothing is constrained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty() && self.bounds().next().is_none()
    }

    /// One bound.
    #[must_use]
    pub fn bound(&self, bound: Bound) -> Option<&Cited<serde_json::Number>> {
        match bound {
            Bound::Minimum => self.minimum.as_deref(),
            Bound::Maximum => self.maximum.as_deref(),
            Bound::ExclusiveMinimum => self.exclusive_minimum.as_deref(),
            Bound::ExclusiveMaximum => self.exclusive_maximum.as_deref(),
            Bound::MinLength => self.min_length.as_deref(),
            Bound::MaxLength => self.max_length.as_deref(),
            Bound::MinItems => self.min_items.as_deref(),
            Bound::MaxItems => self.max_items.as_deref(),
        }
    }

    /// The place of one bound.
    pub const fn bound_mut(&mut self, bound: Bound) -> &mut Option<Box<Cited<serde_json::Number>>> {
        match bound {
            Bound::Minimum => &mut self.minimum,
            Bound::Maximum => &mut self.maximum,
            Bound::ExclusiveMinimum => &mut self.exclusive_minimum,
            Bound::ExclusiveMaximum => &mut self.exclusive_maximum,
            Bound::MinLength => &mut self.min_length,
            Bound::MaxLength => &mut self.max_length,
            Bound::MinItems => &mut self.min_items,
            Bound::MaxItems => &mut self.max_items,
        }
    }

    /// The bounds that are set.
    pub fn bounds(&self) -> impl Iterator<Item = (Bound, &Cited<serde_json::Number>)> {
        Bound::ALL
            .into_iter()
            .filter_map(|bound| Some((bound, self.bound(bound)?)))
    }

    /// Validate the constraints of a schema of this type at `pointer`.
    pub fn validate_at(&self, pointer: &str, schema_type: SchemaType) -> Result<(), FragmentError> {
        let invalid = |field: &str, reason: String| {
            Err(FragmentError::InvalidConstraint {
                pointer: format!("{pointer}.{field}"),
                reason,
            })
        };
        for (index, value) in self.values.iter().enumerate() {
            let field = format!("enum[{index}]");
            value
                .citation
                .validate_at(&format!("{pointer}.{field}.citation"))?;
            if !value.value.fits(schema_type) {
                return invalid(
                    &field,
                    format!("{} is no {}", value.value, schema_type.as_str()),
                );
            }
            if self.values[..index]
                .iter()
                .any(|other| other.value.same(&value.value))
            {
                return invalid(&field, format!("{} is listed twice", value.value));
            }
        }
        for (bound, value) in self.bounds() {
            let keyword = bound.keyword();
            value
                .citation
                .validate_at(&format!("{pointer}.{keyword}.citation"))?;
            if !bound.fits(schema_type) {
                return invalid(
                    keyword,
                    format!("does not apply to type {}", schema_type.as_str()),
                );
            }
            if bound.counts() && !value.value.is_u64() {
                return invalid(keyword, "must be a whole number of 0 or more".to_owned());
            }
        }
        for (low, high) in [
            (Bound::Minimum, Bound::Maximum),
            (Bound::MinLength, Bound::MaxLength),
            (Bound::MinItems, Bound::MaxItems),
        ] {
            if let (Some(low_value), Some(high_value)) = (self.bound(low), self.bound(high))
                && low_value.value.as_f64() > high_value.value.as_f64()
            {
                return invalid(low.keyword(), format!("is above {}", high.keyword()));
            }
        }
        Ok(())
    }
}
