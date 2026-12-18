use serde_json::Value;

pub fn validate(schema: &Value, input: &Value) -> Result<(), String> {
    let Some(fields) = input.as_object() else {
        return Err("the input must be a JSON object".into());
    };
    let properties = schema["properties"].as_object();
    for name in schema["required"].as_array().into_iter().flatten() {
        let name = name.as_str().unwrap_or_default();
        if !fields.contains_key(name) {
            return Err(format!("missing required field \"{name}\""));
        }
    }
    for (name, value) in fields {
        let Some(property) = properties.and_then(|properties| properties.get(name)) else {
            if schema["additionalProperties"] == Value::Bool(false) {
                return Err(format!("unknown field \"{name}\""));
            }
            continue;
        };
        let fits = match property["type"].as_str() {
            Some("string") => value.is_string(),
            Some("integer") => value.is_i64() || value.is_u64(),
            Some("number") => value.is_number(),
            Some("boolean") => value.is_boolean(),
            Some("array") => value.is_array(),
            Some("object") => value.is_object(),
            _ => true,
        };
        if !fits {
            return Err(format!(
                "field \"{name}\" must be of type {}",
                property["type"].as_str().unwrap_or("?")
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({"type": "object", "additionalProperties": false, "required": ["path"],
            "properties": {"path": {"type": "string"}, "limit": {"type": "integer"}}})
    }

    #[test]
    fn accepts_a_matching_object() {
        assert!(validate(&schema(), &json!({"path": "a", "limit": 3})).is_ok());
    }

    #[test]
    fn rejects_wrong_shapes() {
        assert!(validate(&schema(), &json!("{\"path\": ")).is_err());
        assert!(validate(&schema(), &json!({})).is_err());
        assert!(validate(&schema(), &json!({"path": 1})).is_err());
        assert!(validate(&schema(), &json!({"path": "a", "limit": 1.5})).is_err());
        assert!(validate(&schema(), &json!({"path": "a", "extra": true})).is_err());
    }
}
