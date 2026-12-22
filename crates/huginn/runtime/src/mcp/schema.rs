use huginn_core::{AgentError, Result};
use serde::Deserialize;
use serde_json::{Number, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

const MAX_SCHEMA_BYTES: usize = 16 * 1024;
const MAX_ARGUMENT_BYTES: usize = 16 * 1024;
const MAX_PROPERTIES: usize = 32;
const MAX_PROPERTY_NAME_BYTES: usize = 64;
const MAX_DESCRIPTION_BYTES: usize = 1024;
const MAX_PROPERTY_DESCRIPTION_BYTES: usize = 512;
const MAX_TITLE_BYTES: usize = 128;
const MAX_SCHEMA_ID_BYTES: usize = 256;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum PropertyType {
    String,
    Integer,
    Number,
    Boolean,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawInputSchema {
    #[serde(rename = "type")]
    schema_type: String,
    #[serde(default)]
    properties: BTreeMap<String, RawPropertySchema>,
    #[serde(default)]
    required: Vec<String>,
    #[serde(
        default = "default_additional_properties",
        rename = "additionalProperties"
    )]
    additional_properties: bool,
    #[serde(default, deserialize_with = "present_value")]
    description: Option<String>,
    #[serde(default, deserialize_with = "present_value")]
    title: Option<String>,
    #[serde(default, rename = "$schema", deserialize_with = "present_value")]
    schema_dialect: Option<String>,
    #[serde(default, rename = "$id", deserialize_with = "present_value")]
    schema_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPropertySchema {
    #[serde(rename = "type")]
    property_type: PropertyType,
    #[serde(default, rename = "minLength", deserialize_with = "present_value")]
    min_length: Option<usize>,
    #[serde(default, rename = "maxLength", deserialize_with = "present_value")]
    max_length: Option<usize>,
    #[serde(default, deserialize_with = "present_value")]
    minimum: Option<Number>,
    #[serde(default, deserialize_with = "present_value")]
    maximum: Option<Number>,
    #[serde(default, deserialize_with = "present_value")]
    description: Option<String>,
    #[serde(default, deserialize_with = "present_value")]
    title: Option<String>,
}

// Missing fields use Option's default; present fields must deserialize as T.
fn present_value<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Clone)]
struct CompiledProperty {
    property_type: PropertyType,
    min_length: Option<usize>,
    max_length: Option<usize>,
    minimum: Option<Number>,
    maximum: Option<Number>,
}

#[derive(Clone)]
pub(super) struct InputSchema {
    properties: BTreeMap<String, CompiledProperty>,
    required: BTreeSet<String>,
    additional_properties: bool,
}

impl InputSchema {
    pub(super) fn compile(value: &Value) -> Result<Self> {
        if serde_json::to_vec(value)?.len() > MAX_SCHEMA_BYTES {
            return Err(schema_error());
        }
        let raw: RawInputSchema =
            serde_json::from_value(value.clone()).map_err(|_| schema_error())?;
        if raw.schema_type != "object"
            || raw.properties.len() > MAX_PROPERTIES
            || !valid_annotation(raw.description.as_deref(), MAX_DESCRIPTION_BYTES)
            || !valid_annotation(raw.title.as_deref(), MAX_TITLE_BYTES)
            || !valid_annotation(raw.schema_id.as_deref(), MAX_SCHEMA_ID_BYTES)
        {
            return Err(schema_error());
        }
        if raw.schema_dialect.as_deref().is_some_and(|dialect| {
            !matches!(
                dialect,
                "http://json-schema.org/draft-07/schema#"
                    | "https://json-schema.org/draft/2020-12/schema"
            )
        }) {
            return Err(schema_error());
        }

        let mut properties = BTreeMap::new();
        for (name, property) in raw.properties {
            if name.is_empty()
                || name.len() > MAX_PROPERTY_NAME_BYTES
                || name.chars().any(char::is_control)
                || !valid_annotation(
                    property.description.as_deref(),
                    MAX_PROPERTY_DESCRIPTION_BYTES,
                )
                || !valid_annotation(property.title.as_deref(), MAX_TITLE_BYTES)
                || !valid_property_bounds(&property)
            {
                return Err(schema_error());
            }
            properties.insert(
                name,
                CompiledProperty {
                    property_type: property.property_type,
                    min_length: property.min_length,
                    max_length: property.max_length,
                    minimum: property.minimum,
                    maximum: property.maximum,
                },
            );
        }
        let mut required = BTreeSet::new();
        for name in raw.required {
            if !properties.contains_key(&name) || !required.insert(name) {
                return Err(schema_error());
            }
        }

        Ok(Self {
            properties,
            required,
            additional_properties: raw.additional_properties,
        })
    }

    pub(super) fn validate_arguments(&self, arguments: &Value) -> Result<()> {
        let object = arguments.as_object().ok_or_else(arguments_error)?;
        if serde_json::to_vec(arguments)?.len() > MAX_ARGUMENT_BYTES
            || self.required.iter().any(|name| !object.contains_key(name))
            || (!self.additional_properties
                && object
                    .keys()
                    .any(|name| !self.properties.contains_key(name)))
        {
            return Err(arguments_error());
        }
        for (name, value) in object {
            let Some(property) = self.properties.get(name) else {
                continue;
            };
            let valid = match property.property_type {
                PropertyType::String => value.as_str().is_some_and(|text| {
                    let length = text.chars().count();
                    property.min_length.is_none_or(|minimum| length >= minimum)
                        && property.max_length.is_none_or(|maximum| length <= maximum)
                }),
                PropertyType::Integer => within_integer_bounds(value, property),
                PropertyType::Number => value.is_number(),
                PropertyType::Boolean => value.is_boolean(),
            };
            if !valid {
                return Err(arguments_error());
            }
        }
        Ok(())
    }
}

fn valid_property_bounds(property: &RawPropertySchema) -> bool {
    let length_bounds = [property.min_length, property.max_length];
    let numeric_bounds = [&property.minimum, &property.maximum];
    let lengths_valid = property
        .min_length
        .is_none_or(|value| value <= MAX_ARGUMENT_BYTES)
        && property
            .max_length
            .is_none_or(|value| value <= MAX_ARGUMENT_BYTES)
        && !matches!(
            (property.min_length, property.max_length),
            (Some(minimum), Some(maximum)) if minimum > maximum
        );
    let integer_bounds_valid = property.minimum.as_ref().is_none_or(is_integer_number)
        && property.maximum.as_ref().is_none_or(is_integer_number)
        && match (&property.minimum, &property.maximum) {
            (Some(minimum), Some(maximum)) => compare_numbers(minimum, maximum)
                .is_some_and(|ordering| ordering != Ordering::Greater),
            _ => true,
        };

    match property.property_type {
        PropertyType::String => numeric_bounds.iter().all(|bound| bound.is_none()) && lengths_valid,
        PropertyType::Integer => length_bounds.iter().all(Option::is_none) && integer_bounds_valid,
        PropertyType::Number => {
            length_bounds.iter().all(Option::is_none)
                && numeric_bounds.iter().all(|bound| bound.is_none())
        }
        PropertyType::Boolean => {
            length_bounds.iter().all(Option::is_none)
                && numeric_bounds.iter().all(|bound| bound.is_none())
        }
    }
}

fn is_integer_number(value: &Number) -> bool {
    value.as_i64().is_some() || value.as_u64().is_some()
}

fn compare_numbers(left: &Number, right: &Number) -> Option<Ordering> {
    match (left.as_i64(), left.as_u64(), right.as_i64(), right.as_u64()) {
        (Some(left), _, Some(right), _) => Some(left.cmp(&right)),
        (_, Some(left), _, Some(right)) => Some(left.cmp(&right)),
        (Some(left), _, _, Some(_)) if left < 0 => Some(Ordering::Less),
        (Some(left), _, _, Some(right)) => Some((left as u64).cmp(&right)),
        (_, Some(_), Some(right), _) if right < 0 => Some(Ordering::Greater),
        (_, Some(left), Some(right), _) => Some(left.cmp(&(right as u64))),
        _ => None,
    }
}

fn within_integer_bounds(value: &Value, property: &CompiledProperty) -> bool {
    let Some(value) = value.as_number().filter(|value| is_integer_number(value)) else {
        return false;
    };
    property.minimum.as_ref().is_none_or(|minimum| {
        compare_numbers(value, minimum).is_some_and(|ordering| ordering != Ordering::Less)
    }) && property.maximum.as_ref().is_none_or(|maximum| {
        compare_numbers(value, maximum).is_some_and(|ordering| ordering != Ordering::Greater)
    })
}

fn default_additional_properties() -> bool {
    true
}

fn valid_annotation(value: Option<&str>, maximum: usize) -> bool {
    value.is_none_or(|value| value.len() <= maximum && !value.chars().any(char::is_control))
}

fn schema_error() -> AgentError {
    AgentError::Tool("MCP input schema is malformed or uses unsupported features".into())
}

fn arguments_error() -> AgentError {
    AgentError::Tool("MCP arguments do not match the advertised input schema".into())
}

#[cfg(test)]
mod tests {
    use super::InputSchema;
    use serde_json::json;

    #[test]
    fn validates_required_types_and_closed_objects_without_coercion() {
        let schema = InputSchema::compile(&json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "minLength": 1},
                "limit": {"type": "integer", "minimum": 1, "maximum": 20}
            },
            "required": ["query"],
            "additionalProperties": false
        }))
        .unwrap();

        assert!(schema
            .validate_arguments(&json!({"query": "search", "limit": 2}))
            .is_ok());
        assert!(schema.validate_arguments(&json!({})).is_err());
        assert!(schema.validate_arguments(&json!({"query": ""})).is_err());
        assert!(schema.validate_arguments(&json!({"query": 2})).is_err());
        assert!(schema
            .validate_arguments(&json!({"query": "search", "limit": 0}))
            .is_err());
        assert!(schema
            .validate_arguments(&json!({"query": "search", "limit": 21}))
            .is_err());
        assert!(schema
            .validate_arguments(&json!({"query": "search", "extra": true}))
            .is_err());
    }

    #[test]
    fn rejects_unknown_keywords_and_unsupported_types() {
        assert!(InputSchema::compile(&json!({
            "type": "object",
            "properties": {"query": {"type": "string", "pattern": ".*"}}
        }))
        .is_err());
        assert!(InputSchema::compile(&json!({
            "type": "object",
            "properties": {"query": {"type": "array"}}
        }))
        .is_err());
        assert!(InputSchema::compile(&json!({
            "type": "object",
            "properties": {"count": {"type": "integer", "minimum": 1.5}}
        }))
        .is_err());
    }

    #[test]
    fn integer_bounds_do_not_round_through_floating_point() {
        let schema = serde_json::from_str(
            r#"{"type":"object","properties":{"count":{"type":"integer","maximum":9007199254740992}}}"#,
        )
        .unwrap();
        let schema = InputSchema::compile(&schema).unwrap();
        let above_maximum = serde_json::from_str(r#"{"count":9007199254740993}"#).unwrap();
        assert!(schema.validate_arguments(&above_maximum).is_err());
    }
}
