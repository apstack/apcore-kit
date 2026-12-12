// OpenAPI $ref resolution and schema extraction utilities.
//
// Standalone functions for resolving JSON $ref pointers and extracting
// input/output schemas from OpenAPI operation objects.

use serde_json::{json, Value};

pub use crate::schema_projection::references::{deep_resolve_refs, resolve_ref};
pub(crate) use crate::schema_projection::references::{
    deep_resolve_schema_refs, display_effective_reference, resolve_local_pointer,
    SchemaReferenceMode,
};

/// If `schema` contains a `$ref`, resolve it; otherwise return as-is.
pub fn resolve_schema(schema: &Value, openapi_doc: Option<&Value>) -> Value {
    if let (Some(doc), Some(ref_str)) = (openapi_doc, schema.get("$ref").and_then(|v| v.as_str())) {
        resolve_ref(ref_str, doc)
    } else {
        schema.clone()
    }
}

/// Extract input schema from an OpenAPI operation.
///
/// Combines query/path parameters and request body properties into a
/// single `{"type": "object", "properties": ..., "required": ...}` schema.
pub fn extract_input_schema(operation: &Value, openapi_doc: Option<&Value>) -> Value {
    let parameters = operation
        .get("parameters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let body = extract_json_body_schema(operation, openapi_doc);
    extract_input_schema_from_parameters(
        parameters,
        body.as_ref(),
        openapi_doc,
        SchemaReferenceMode::Legacy,
    )
}

/// Resolve the JSON body schema used by both flat extraction and routing metadata.
pub(crate) fn extract_json_body_schema(
    operation: &Value,
    openapi_doc: Option<&Value>,
) -> Option<Value> {
    let content = operation.pointer("/requestBody/content")?.as_object()?;
    // Keep the first accepted JSON variant in document order.
    let (_, entry) = content.iter().find(|(kind, _)| {
        kind.starts_with("application/json") || kind.as_str() == "application/vnd.api+json"
    })?;
    Some(resolve_schema(entry.get("schema")?, openapi_doc))
}

pub(crate) fn extract_input_schema_from_parameters<'a>(
    parameters: impl Iterator<Item = &'a Value>,
    body_schema: Option<&Value>,
    openapi_doc: Option<&Value>,
    mode: SchemaReferenceMode,
) -> Value {
    let mut properties = serde_json::Map::new();
    let mut required: Vec<Value> = Vec::new();

    for param in parameters {
        if !matches!(
            param.get("in").and_then(Value::as_str),
            Some("query" | "path")
        ) {
            continue;
        }
        let Some(name) = param.get("name").and_then(Value::as_str) else {
            continue;
        };
        let schema = param
            .get("schema")
            .map(|schema| match mode {
                SchemaReferenceMode::Legacy => resolve_schema(schema, openapi_doc),
                SchemaReferenceMode::Effective => schema.clone(),
            })
            .unwrap_or_else(|| json!({"type": "string"}));
        properties.insert(name.to_string(), schema);

        if param.get("required").and_then(Value::as_bool) == Some(true) {
            required.push(Value::String(name.to_string()));
        }
    }

    if let Some(body_schema) = body_schema {
        if let Some(props) = body_schema.get("properties").and_then(Value::as_object) {
            properties.extend(
                props
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone())),
            );
        }
        if let Some(req) = body_schema.get("required").and_then(Value::as_array) {
            required.extend(req.iter().cloned());
        }
    }

    // Recursively resolve $ref inside individual properties
    if let Some(doc) = openapi_doc {
        let resolved_props: serde_json::Map<String, Value> = properties
            .into_iter()
            .map(|(k, v)| (k, deep_resolve_schema_refs(&v, doc, 0, mode)))
            .collect();
        properties = resolved_props;
    }

    // Deduplicate required list while preserving order (params + body can overlap).
    // Key by the value's own JSON serialization rather than `as_str().unwrap_or("")` —
    // the latter collides distinct non-string entries (e.g. `123` and `true`) onto the
    // same empty-string key, silently dropping all but the first.
    let mut seen = std::collections::HashSet::new();
    required.retain(|v| seen.insert(v.to_string()));

    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": Value::Array(required),
    })
}

/// Extract output schema from OpenAPI operation responses.
///
/// Returns the output JSON Schema, or a default empty object schema.
///
/// Accepts any 2xx status code (200–299), matching the TypeScript implementation
/// which filters on /^2\d\d$/. Codes are checked in lexicographic order so
/// 200 is preferred over 201, 201 over 202, and so on.
pub fn extract_output_schema(operation: &Value, openapi_doc: Option<&Value>) -> Value {
    extract_output_schema_with_mode(operation, openapi_doc, SchemaReferenceMode::Legacy)
}

pub(crate) fn extract_output_schema_with_mode(
    operation: &Value,
    openapi_doc: Option<&Value>,
    mode: SchemaReferenceMode,
) -> Value {
    let responses = match operation.get("responses") {
        Some(r) => r,
        None => return json!({"type": "object", "properties": {}}),
    };

    // Collect all 2xx response keys and sort them so lower codes take priority.
    let responses_obj = match responses.as_object() {
        Some(obj) => obj,
        None => return json!({"type": "object", "properties": {}}),
    };
    let mut success_codes: Vec<&str> = responses_obj
        .keys()
        .filter_map(|k| {
            let k_str = k.as_str();
            if k_str.len() == 3
                && k_str.starts_with('2')
                && k_str.chars().skip(1).all(|c| c.is_ascii_digit())
            {
                Some(k_str)
            } else {
                None
            }
        })
        .collect();
    success_codes.sort();

    for status_code in &success_codes {
        let json_content = responses
            .get(*status_code)
            .and_then(|r| r.get("content"))
            .and_then(|c| c.as_object())
            .and_then(|m| {
                m.iter()
                    .find(|(k, _)| {
                        k.starts_with("application/json")
                            || k.as_str() == "application/vnd.api+json"
                    })
                    .map(|(_, v)| v)
            });
        if let Some(schema) = json_content.and_then(|jc| jc.get("schema")) {
            return resolve_output_schema(schema, openapi_doc, mode);
        }
    }

    json!({"type": "object", "properties": {}})
}

fn resolve_output_schema(
    schema: &Value,
    openapi_doc: Option<&Value>,
    mode: SchemaReferenceMode,
) -> Value {
    let initial = match mode {
        SchemaReferenceMode::Legacy => resolve_schema(schema, openapi_doc),
        SchemaReferenceMode::Effective => schema.clone(),
    };
    let resolved = match openapi_doc {
        Some(doc) => deep_resolve_schema_refs(&initial, doc, 0, mode),
        None => initial,
    };
    if mode == SchemaReferenceMode::Effective {
        return match resolved {
            Value::Bool(true) => json!({}),
            Value::Bool(false) => json!({"not": {}}),
            other => other,
        };
    }
    resolved
}

#[cfg(test)]
mod tests;
