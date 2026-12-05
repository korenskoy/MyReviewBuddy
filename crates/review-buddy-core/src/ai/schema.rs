//! The supported JSON Schema subset for review-provider output.

use serde_json::Value;

#[derive(Debug)]
pub(super) enum SchemaError {
    Invalid,
    Unsupported,
}

pub(super) fn parse_schema(raw: &str) -> Result<Value, SchemaError> {
    let schema: Value = serde_json::from_str(raw).map_err(|_| SchemaError::Invalid)?;
    fn known_type(value: &Value) -> bool {
        matches!(value.as_str(), Some("object" | "array" | "string" | "integer" | "number" | "boolean" | "null"))
    }
    fn supported(schema: &Value) -> bool {
        schema.as_object().is_some_and(|fields| fields.iter().all(|(key, value)| match key.as_str() {
            "type" => known_type(value) || value.as_array().is_some_and(|types|
                !types.is_empty()
                    && types.iter().enumerate().all(|(i, kind)| known_type(kind) && !types[..i].contains(kind))),
            "properties" => value.as_object().is_some_and(|v| v.values().all(supported)),
            "items" => supported(value),
            "required" => value.as_array().is_some_and(|v| v.iter().all(Value::is_string)),
            "enum" => value.is_array(),
            "additionalProperties" => value.is_boolean(),
            "description" | "title" => value.is_string(),
            _ => false,
        }))
    }
    if !supported(&schema) {
        return Err(SchemaError::Unsupported);
    }
    Ok(schema)
}

pub(super) fn matches_schema(value: &Value, schema: &Value) -> bool {
    let accepts = |kind: &Value| match kind.as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        Some("boolean") => value.is_boolean(),
        Some("null") => value.is_null(),
        _ => false,
    };
    let type_ok = schema.get("type").is_none_or(|kind| {
        kind.as_array().map_or_else(|| accepts(kind), |types| types.iter().any(accepts))
    });
    type_ok
        && schema["enum"].as_array().is_none_or(|options| options.contains(value))
        && value.as_array().is_none_or(|array| schema.get("items").is_none_or(|item| array.iter().all(|v| matches_schema(v, item))))
        && value.as_object().is_none_or(|object| {
            schema["required"].as_array().is_none_or(|required| required.iter().all(|k| object.contains_key(k.as_str().unwrap())))
                && object.iter().all(|(key, value)| schema["properties"].get(key).map_or_else(
                    || schema["additionalProperties"] != false, |property| matches_schema(value, property)
                ))
        })
}
