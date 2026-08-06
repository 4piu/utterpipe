//! Strict JSON parsing, including recursive duplicate-key rejection.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserializer;
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum JsonError {
    #[error("control payload is not valid UTF-8")]
    Utf8,
    #[error("invalid JSON: {0}")]
    Syntax(String),
    #[error("control payload must be a JSON object")]
    NotObject,
    #[error("JSON number is outside the permitted finite range")]
    InvalidNumber,
}

pub fn parse_object(bytes: &[u8]) -> Result<Map<String, Value>, JsonError> {
    let text = std::str::from_utf8(bytes).map_err(|_| JsonError::Utf8)?;
    if text.starts_with('\u{feff}') {
        return Err(JsonError::Syntax("byte-order mark is forbidden".into()));
    }
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let value = StrictValueSeed
        .deserialize(&mut deserializer)
        .map_err(|error| JsonError::Syntax(error.to_string()))?;
    deserializer
        .end()
        .map_err(|error| JsonError::Syntax(error.to_string()))?;
    validate_numbers(&value)?;
    value.as_object().cloned().ok_or(JsonError::NotObject)
}

fn validate_numbers(value: &Value) -> Result<(), JsonError> {
    match value {
        Value::Number(number) if !number_allowed(number) => Err(JsonError::InvalidNumber),
        Value::Array(items) => items.iter().try_for_each(validate_numbers),
        Value::Object(object) => object.values().try_for_each(validate_numbers),
        _ => Ok(()),
    }
}

fn number_allowed(number: &Number) -> bool {
    const MAX_EXACT: u64 = 9_007_199_254_740_991;
    if let Some(value) = number.as_u64() {
        value <= MAX_EXACT
    } else if let Some(value) = number.as_i64() {
        value.unsigned_abs() <= MAX_EXACT
    } else {
        number.as_f64().is_some_and(f64::is_finite)
    }
}

struct StrictValueSeed;

impl<'de> DeserializeSeed<'de> for StrictValueSeed {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(StrictValueVisitor)
    }
}

struct StrictValueVisitor;

impl<'de> Visitor<'de> for StrictValueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value without duplicate object keys")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| E::custom("non-finite number"))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        StrictValueSeed.deserialize(deserializer)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Value, A::Error> {
        let mut values = Vec::new();
        while let Some(value) = sequence.next_element_seed(StrictValueSeed)? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut values = BTreeMap::new();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value_seed(StrictValueSeed)?;
            if values.insert(key.clone(), value).is_some() {
                return Err(de::Error::custom(format!("duplicate object key: {key}")));
            }
        }
        Ok(Value::Object(values.into_iter().collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_nested_duplicate_key() {
        let error = parse_object(br#"{"params":{"x":1,"x":2}}"#).unwrap_err();
        assert!(error.to_string().contains("duplicate object key"));
    }

    #[test]
    fn rejects_integer_outside_exact_range() {
        assert!(matches!(
            parse_object(br#"{"n":9007199254740992}"#),
            Err(JsonError::InvalidNumber)
        ));
    }
}
