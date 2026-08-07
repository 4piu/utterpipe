//! Validation and canonical digests for the v1 utterance-options schema profile.

use std::collections::HashSet;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;

const SCHEMA_LIMIT: usize = 65_536;
const OPTION_LIMIT: usize = 65_536;
const MAX_SCHEMA_DEPTH: usize = 6;

#[derive(Clone, Debug, Error, Eq, PartialEq)]
#[error("{path}: {message}")]
pub struct SchemaError {
    pub path: String,
    pub message: String,
}

impl SchemaError {
    fn at(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Validates a resolved schema against `utterpipe.utterance-options/1`.
pub fn validate_utterance_schema(schema: &Value) -> Result<(), SchemaError> {
    let encoded = serde_json::to_vec(schema)
        .map_err(|error| SchemaError::at("/", format!("cannot encode schema: {error}")))?;
    if encoded.len() > SCHEMA_LIMIT {
        return Err(SchemaError::at("/", "schema exceeds 65,536 bytes"));
    }
    let root = object(schema, "/")?;
    allow_only(
        root,
        &[
            "$schema",
            "type",
            "additionalProperties",
            "maxProperties",
            "properties",
        ],
        "/",
    )?;
    if root.get("type").and_then(Value::as_str) != Some("object") {
        return Err(SchemaError::at("/type", "must be object"));
    }
    if root.get("$schema").and_then(Value::as_str)
        != Some("https://json-schema.org/draft/2020-12/schema")
    {
        return Err(SchemaError::at(
            "/$schema",
            "must identify JSON Schema Draft 2020-12",
        ));
    }
    if root.get("additionalProperties").and_then(Value::as_bool) != Some(false) {
        return Err(SchemaError::at("/additionalProperties", "must be false"));
    }
    let maximum = bounded_usize(root.get("maxProperties"), "/maxProperties", 64)?;
    let properties = root
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| SchemaError::at("/properties", "must be an object"))?;
    if properties.len() > 64 || properties.len() > maximum {
        return Err(SchemaError::at(
            "/properties",
            "contains too many properties",
        ));
    }
    for (name, property) in properties {
        if !valid_option_name(name) {
            return Err(SchemaError::at(
                format!("/properties/{}", pointer(name)),
                "invalid option name",
            ));
        }
        validate_value_schema(property, &format!("/properties/{}", pointer(name)), 1, true)?;
    }
    Ok(())
}

/// Returns `sha256:<lowercase-hex>` over the RFC 8785 JCS representation.
pub fn utterance_schema_digest(schema: &Value) -> Result<String, SchemaError> {
    validate_utterance_schema(schema)?;
    let canonical = serde_json_canonicalizer::to_vec(schema)
        .map_err(|error| SchemaError::at("/", format!("cannot canonicalize schema: {error}")))?;
    let digest = Sha256::digest(canonical);
    Ok(format!("sha256:{digest:x}"))
}

/// Verifies a provider-returned digest after validating its schema.
pub fn verify_utterance_schema_digest(schema: &Value, expected: &str) -> Result<(), SchemaError> {
    let actual = utterance_schema_digest(schema)?;
    if actual == expected {
        Ok(())
    } else {
        Err(SchemaError::at(
            "/",
            format!("schema digest mismatch: expected {expected}, calculated {actual}"),
        ))
    }
}

/// Validates one per-request options object and returns invalid JSON-pointer paths.
pub fn validate_utterance_options(
    schema: &Value,
    options: &Map<String, Value>,
) -> Result<(), Vec<String>> {
    if validate_utterance_schema(schema).is_err()
        || serde_json::to_vec(options).map_or(true, |encoded| encoded.len() > OPTION_LIMIT)
        || options.len() > 64
    {
        return Err(vec!["/".into()]);
    }
    let properties = schema["properties"].as_object().expect("schema validated");
    let mut invalid = Vec::new();
    for (name, value) in options {
        let path = format!("/{}", pointer(name));
        match properties.get(name) {
            Some(property) if value_matches(property, value, &path, 1, &mut invalid) => {}
            Some(_) => {}
            None => invalid.push(path),
        }
        if invalid.len() == 16 {
            break;
        }
    }
    if invalid.is_empty() {
        Ok(())
    } else {
        Err(invalid)
    }
}

fn validate_value_schema(
    value: &Value,
    path: &str,
    depth: usize,
    top_level: bool,
) -> Result<(), SchemaError> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err(SchemaError::at(path, "schema nesting exceeds six"));
    }
    let schema = object(value, path)?;
    let kind = schema
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| SchemaError::at(format!("{path}/type"), "must name one type"))?;
    let mut allowed = vec![
        "type",
        "enum",
        "default",
        "examples",
        "title",
        "description",
    ];
    match kind {
        "boolean" => {}
        "integer" | "number" => allowed.extend([
            "minimum",
            "maximum",
            "exclusiveMinimum",
            "exclusiveMaximum",
            "multipleOf",
        ]),
        "string" => allowed.extend(["minLength", "maxLength"]),
        "array" => allowed.extend(["items", "minItems", "maxItems", "uniqueItems"]),
        "object" => allowed.extend([
            "properties",
            "required",
            "minProperties",
            "maxProperties",
            "additionalProperties",
        ]),
        _ => return Err(SchemaError::at(format!("{path}/type"), "unsupported type")),
    }
    if top_level {
        allowed.push("x-utterpipe");
    }
    allow_only(schema, &allowed, path)?;

    if let Some(title) = schema.get("title") {
        annotation(title, &format!("{path}/title"), 80)?;
    }
    if let Some(description) = schema.get("description") {
        annotation(description, &format!("{path}/description"), 512)?;
    }
    if top_level {
        if !schema.contains_key("title") || !schema.contains_key("description") {
            return Err(SchemaError::at(
                path,
                "top-level option needs title and description",
            ));
        }
        validate_extension(schema.get("x-utterpipe"), &format!("{path}/x-utterpipe"))?;
    }

    match kind {
        "integer" | "number" => validate_number_schema(schema, path)?,
        "string" => {
            let maximum =
                bounded_usize(schema.get("maxLength"), &format!("{path}/maxLength"), 4_096)?;
            if optional_nonnegative(schema.get("minLength"), &format!("{path}/minLength"))?
                .is_some_and(|minimum| minimum > maximum)
            {
                return Err(SchemaError::at(path, "minLength exceeds maxLength"));
            }
        }
        "array" => {
            let maximum = bounded_usize(schema.get("maxItems"), &format!("{path}/maxItems"), 64)?;
            if optional_nonnegative(schema.get("minItems"), &format!("{path}/minItems"))?
                .is_some_and(|minimum| minimum > maximum)
            {
                return Err(SchemaError::at(path, "minItems exceeds maxItems"));
            }
            if let Some(unique) = schema.get("uniqueItems")
                && !unique.is_boolean()
            {
                return Err(SchemaError::at(
                    format!("{path}/uniqueItems"),
                    "must be boolean",
                ));
            }
            let items = schema
                .get("items")
                .ok_or_else(|| SchemaError::at(format!("{path}/items"), "is required"))?;
            validate_value_schema(items, &format!("{path}/items"), depth + 1, false)?;
        }
        "object" => validate_object_schema(schema, path, depth)?,
        _ => {}
    }

    if let Some(values) = schema.get("enum") {
        let values = values
            .as_array()
            .ok_or_else(|| SchemaError::at(format!("{path}/enum"), "must be an array"))?;
        if values.is_empty() || values.len() > 256 {
            return Err(SchemaError::at(
                format!("{path}/enum"),
                "must contain 1 to 256 values",
            ));
        }
        for (index, value) in values.iter().enumerate() {
            if values[..index].contains(value) {
                return Err(SchemaError::at(
                    format!("{path}/enum"),
                    "must contain unique values",
                ));
            }
            validate_annotation_value(schema, value, path)?;
        }
    }
    if let Some(default) = schema.get("default") {
        validate_annotation_value(schema, default, path)?;
    }
    if let Some(examples) = schema.get("examples") {
        let examples = examples
            .as_array()
            .ok_or_else(|| SchemaError::at(format!("{path}/examples"), "must be an array"))?;
        if examples.len() > 4 {
            return Err(SchemaError::at(
                format!("{path}/examples"),
                "has more than four values",
            ));
        }
        for example in examples {
            validate_annotation_value(schema, example, path)?;
        }
    }
    Ok(())
}

fn validate_number_schema(schema: &Map<String, Value>, path: &str) -> Result<(), SchemaError> {
    for name in ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"] {
        if let Some(value) = schema.get(name) {
            finite_number(Some(value), &format!("{path}/{name}"))?;
        }
    }
    let effective_bound = |inclusive: &str, exclusive: &str, lower: bool| {
        let mut values = [(inclusive, false), (exclusive, true)]
            .into_iter()
            .filter_map(|(name, exclusive)| {
                schema
                    .get(name)
                    .and_then(Value::as_f64)
                    .map(|number| (number, exclusive))
            });
        let first = values.next()?;
        Some(values.fold(first, |current, candidate| {
            let candidate_wins = if lower {
                candidate.0 > current.0
            } else {
                candidate.0 < current.0
            };
            if candidate_wins {
                candidate
            } else if candidate.0 == current.0 {
                (current.0, current.1 || candidate.1)
            } else {
                current
            }
        }))
    };
    let lower = effective_bound("minimum", "exclusiveMinimum", true).ok_or_else(|| {
        SchemaError::at(format!("{path}/minimum"), "finite lower bound is required")
    })?;
    let upper = effective_bound("maximum", "exclusiveMaximum", false).ok_or_else(|| {
        SchemaError::at(format!("{path}/maximum"), "finite upper bound is required")
    })?;
    if lower.0 > upper.0 || lower.0 == upper.0 && (lower.1 || upper.1) {
        return Err(SchemaError::at(path, "numeric bounds are reversed"));
    }
    if let Some(multiple) = schema.get("multipleOf")
        && finite_number(Some(multiple), &format!("{path}/multipleOf"))? <= 0.0
    {
        return Err(SchemaError::at(
            format!("{path}/multipleOf"),
            "must be positive",
        ));
    }
    Ok(())
}

fn validate_object_schema(
    schema: &Map<String, Value>,
    path: &str,
    depth: usize,
) -> Result<(), SchemaError> {
    if schema.get("additionalProperties").and_then(Value::as_bool) != Some(false) {
        return Err(SchemaError::at(
            format!("{path}/additionalProperties"),
            "must be false",
        ));
    }
    let maximum = bounded_usize(
        schema.get("maxProperties"),
        &format!("{path}/maxProperties"),
        32,
    )?;
    let minimum = optional_nonnegative(
        schema.get("minProperties"),
        &format!("{path}/minProperties"),
    )?;
    if minimum.is_some_and(|minimum| minimum > maximum) {
        return Err(SchemaError::at(path, "minProperties exceeds maxProperties"));
    }
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| SchemaError::at(format!("{path}/properties"), "must be an object"))?;
    if properties.len() > maximum {
        return Err(SchemaError::at(
            format!("{path}/properties"),
            "contains too many properties",
        ));
    }
    for (name, property) in properties {
        if !valid_option_name(name) {
            return Err(SchemaError::at(
                format!("{path}/properties/{}", pointer(name)),
                "invalid property name",
            ));
        }
        validate_value_schema(
            property,
            &format!("{path}/properties/{}", pointer(name)),
            depth + 1,
            false,
        )?;
    }
    if let Some(required) = schema.get("required") {
        let required = required
            .as_array()
            .ok_or_else(|| SchemaError::at(format!("{path}/required"), "must be an array"))?;
        let mut seen = HashSet::new();
        for name in required {
            let name = name.as_str().ok_or_else(|| {
                SchemaError::at(format!("{path}/required"), "must contain strings")
            })?;
            if !properties.contains_key(name) || !seen.insert(name) {
                return Err(SchemaError::at(
                    format!("{path}/required"),
                    "must contain unique declared property names",
                ));
            }
        }
    }
    Ok(())
}

fn validate_extension(value: Option<&Value>, path: &str) -> Result<(), SchemaError> {
    let extension = value
        .and_then(Value::as_object)
        .ok_or_else(|| SchemaError::at(path, "is required and must be an object"))?;
    allow_only(
        extension,
        &[
            "default_behavior",
            "use_when",
            "omit_when",
            "unit",
            "effects",
        ],
        path,
    )?;
    for name in ["default_behavior", "use_when", "omit_when"] {
        let value = extension
            .get(name)
            .ok_or_else(|| SchemaError::at(format!("{path}/{name}"), "is required"))?;
        annotation(value, &format!("{path}/{name}"), 512)?;
    }
    if let Some(unit) = extension.get("unit") {
        annotation(unit, &format!("{path}/unit"), 32)?;
    }
    if let Some(effects) = extension.get("effects") {
        let effects = effects
            .as_array()
            .ok_or_else(|| SchemaError::at(format!("{path}/effects"), "must be an array"))?;
        if effects.len() > 8 {
            return Err(SchemaError::at(
                format!("{path}/effects"),
                "has more than eight values",
            ));
        }
        for (index, effect) in effects.iter().enumerate() {
            annotation(effect, &format!("{path}/effects/{index}"), 256)?;
        }
    }
    Ok(())
}

fn validate_annotation_value(
    schema: &Map<String, Value>,
    value: &Value,
    path: &str,
) -> Result<(), SchemaError> {
    let mut invalid = Vec::new();
    if value_matches_map(schema, value, path, 1, &mut invalid) {
        Ok(())
    } else {
        Err(SchemaError::at(
            path,
            "annotation value does not satisfy its schema",
        ))
    }
}

fn value_matches(
    schema: &Value,
    value: &Value,
    path: &str,
    depth: usize,
    invalid: &mut Vec<String>,
) -> bool {
    value_matches_map(
        schema.as_object().expect("schema validated"),
        value,
        path,
        depth,
        invalid,
    )
}

fn value_matches_map(
    schema: &Map<String, Value>,
    value: &Value,
    path: &str,
    depth: usize,
    invalid: &mut Vec<String>,
) -> bool {
    if depth > MAX_SCHEMA_DEPTH
        || schema
            .get("enum")
            .is_some_and(|values| !values.as_array().is_some_and(|v| v.contains(value)))
    {
        invalid.push(path.into());
        return false;
    }
    let valid = match schema.get("type").and_then(Value::as_str) {
        Some("boolean") => value.is_boolean(),
        Some("integer") => value.as_i64().is_some() || value.as_u64().is_some(),
        Some("number") => value.is_number(),
        Some("string") => value.as_str().is_some_and(|text| {
            let length = text.chars().count();
            length >= keyword_usize(schema, "minLength", 0)
                && length <= keyword_usize(schema, "maxLength", usize::MAX)
        }),
        Some("array") => value.as_array().is_some_and(|items| {
            if items.len() < keyword_usize(schema, "minItems", 0)
                || items.len() > keyword_usize(schema, "maxItems", usize::MAX)
            {
                return false;
            }
            if schema.get("uniqueItems").and_then(Value::as_bool) == Some(true)
                && items
                    .iter()
                    .enumerate()
                    .any(|(index, item)| items[..index].contains(item))
            {
                return false;
            }
            let item_schema = &schema["items"];
            items.iter().enumerate().all(|(index, item)| {
                value_matches(
                    item_schema,
                    item,
                    &format!("{path}/{index}"),
                    depth + 1,
                    invalid,
                )
            })
        }),
        Some("object") => value.as_object().is_some_and(|object| {
            let properties = schema["properties"].as_object().expect("schema validated");
            if object.len() < keyword_usize(schema, "minProperties", 0)
                || object.len() > keyword_usize(schema, "maxProperties", usize::MAX)
            {
                return false;
            }
            let required_ok =
                schema
                    .get("required")
                    .and_then(Value::as_array)
                    .is_none_or(|required| {
                        required
                            .iter()
                            .all(|name| name.as_str().is_some_and(|name| object.contains_key(name)))
                    });
            required_ok
                && object.iter().all(|(name, member)| {
                    properties.get(name).is_some_and(|member_schema| {
                        value_matches(
                            member_schema,
                            member,
                            &format!("{path}/{}", pointer(name)),
                            depth + 1,
                            invalid,
                        )
                    })
                })
        }),
        _ => false,
    } && numeric_keywords_match(schema, value);
    if !valid && !invalid.iter().any(|item| item == path) {
        invalid.push(path.into());
    }
    valid
}

fn numeric_keywords_match(schema: &Map<String, Value>, value: &Value) -> bool {
    let Some(number) = value.as_f64() else {
        return true;
    };
    schema
        .get("minimum")
        .and_then(Value::as_f64)
        .is_none_or(|bound| number >= bound)
        && schema
            .get("maximum")
            .and_then(Value::as_f64)
            .is_none_or(|bound| number <= bound)
        && schema
            .get("exclusiveMinimum")
            .and_then(Value::as_f64)
            .is_none_or(|bound| number > bound)
        && schema
            .get("exclusiveMaximum")
            .and_then(Value::as_f64)
            .is_none_or(|bound| number < bound)
        && schema
            .get("multipleOf")
            .and_then(Value::as_f64)
            .is_none_or(|multiple| {
                let quotient = number / multiple;
                (quotient - quotient.round()).abs() <= f64::EPSILON * quotient.abs().max(1.0) * 8.0
            })
}

fn object<'a>(value: &'a Value, path: &str) -> Result<&'a Map<String, Value>, SchemaError> {
    value
        .as_object()
        .ok_or_else(|| SchemaError::at(path, "must be an object"))
}

fn allow_only(
    object: &Map<String, Value>,
    allowed: &[&str],
    path: &str,
) -> Result<(), SchemaError> {
    if let Some(name) = object.keys().find(|name| !allowed.contains(&name.as_str())) {
        return Err(SchemaError::at(
            format!("{path}/{}", pointer(name)),
            "keyword is not allowed by the profile",
        ));
    }
    Ok(())
}

fn bounded_usize(value: Option<&Value>, path: &str, maximum: usize) -> Result<usize, SchemaError> {
    let actual =
        optional_nonnegative(value, path)?.ok_or_else(|| SchemaError::at(path, "is required"))?;
    if actual > maximum {
        Err(SchemaError::at(path, format!("must not exceed {maximum}")))
    } else {
        Ok(actual)
    }
}

fn optional_nonnegative(value: Option<&Value>, path: &str) -> Result<Option<usize>, SchemaError> {
    value
        .map(|value| {
            value
                .as_u64()
                .and_then(|number| usize::try_from(number).ok())
                .ok_or_else(|| SchemaError::at(path, "must be a nonnegative integer"))
        })
        .transpose()
}

fn finite_number(value: Option<&Value>, path: &str) -> Result<f64, SchemaError> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .ok_or_else(|| SchemaError::at(path, "finite numeric bound is required"))
}

fn annotation(value: &Value, path: &str, maximum: usize) -> Result<(), SchemaError> {
    let text = value
        .as_str()
        .ok_or_else(|| SchemaError::at(path, "must be a string"))?;
    let allowed_whitespace = |character: char| matches!(character, '\t' | '\n' | '\r');
    if text.chars().count() > maximum
        || text
            .chars()
            .any(|character| character.is_control() && !allowed_whitespace(character))
        || text.contains("http://")
        || text.contains("https://")
    {
        return Err(SchemaError::at(
            path,
            "annotation is not bounded plain text",
        ));
    }
    Ok(())
}

fn valid_option_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && name.len() <= 64
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn keyword_usize(schema: &Map<String, Value>, name: &str, fallback: usize) -> usize {
    schema
        .get(name)
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(fallback)
}

fn pointer(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn schema() -> Value {
        json!({
            "$schema":"https://json-schema.org/draft/2020-12/schema",
            "type":"object",
            "additionalProperties":false,
            "maxProperties":64,
            "properties":{
                "speed":{
                    "type":"number","minimum":0.5,"maximum":2.0,
                    "title":"Speaking speed","description":"Relative speaking speed.",
                    "x-utterpipe":{
                        "default_behavior":"Omission uses configured speed.",
                        "use_when":"Use for a faster or slower delivery.",
                        "omit_when":"Omit when configured speed is suitable.",
                        "unit":"ratio","effects":["High values may reduce intelligibility."]
                    }
                }
            }
        })
    }

    #[test]
    fn validates_and_digests_profile() {
        let schema = schema();
        validate_utterance_schema(&schema).unwrap();
        let digest = utterance_schema_digest(&schema).unwrap();
        assert_eq!(digest.len(), 71);
        verify_utterance_schema_digest(&schema, &digest).unwrap();
    }

    #[test]
    fn digest_is_independent_of_object_insertion_order() {
        let schema = schema();
        let reordered: Value =
            serde_json::from_str(&serde_json_canonicalizer::to_string(&schema).unwrap()).unwrap();
        assert_eq!(
            utterance_schema_digest(&schema).unwrap(),
            utterance_schema_digest(&reordered).unwrap()
        );
    }

    #[test]
    fn rejects_forbidden_schema_and_invalid_options() {
        let mut schema = schema();
        schema["properties"]["speed"]["$ref"] = json!("#/$defs/speed");
        assert!(validate_utterance_schema(&schema).is_err());

        let schema = self::schema();
        assert!(
            validate_utterance_options(
                &schema,
                &serde_json::from_value(json!({"speed":1.25})).unwrap()
            )
            .is_ok()
        );
        assert_eq!(
            validate_utterance_options(
                &schema,
                &serde_json::from_value(json!({"speed":3.0,"tone":"warm"})).unwrap()
            )
            .unwrap_err(),
            vec!["/speed", "/tone"]
        );
    }

    #[test]
    fn rejects_unsatisfiable_bounds_and_invalid_annotations() {
        let mut invalid_lengths = schema();
        invalid_lengths["properties"]["speed"]["type"] = Value::String("string".into());
        invalid_lengths["properties"]["speed"]["minLength"] = json!(20);
        invalid_lengths["properties"]["speed"]["maxLength"] = json!(10);
        invalid_lengths["properties"]["speed"]
            .as_object_mut()
            .unwrap()
            .remove("minimum");
        invalid_lengths["properties"]["speed"]
            .as_object_mut()
            .unwrap()
            .remove("maximum");
        assert!(validate_utterance_schema(&invalid_lengths).is_err());

        let mut invalid_default = schema();
        invalid_default["properties"]["speed"]["default"] = json!(3.0);
        assert!(validate_utterance_schema(&invalid_default).is_err());

        let mut empty_numeric_domain = schema();
        empty_numeric_domain["properties"]["speed"]["exclusiveMinimum"] = json!(2.0);
        assert!(validate_utterance_schema(&empty_numeric_domain).is_err());
    }
}
