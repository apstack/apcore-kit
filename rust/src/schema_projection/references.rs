//! In-memory JSON Pointer and schema projection helpers.

use percent_encoding::percent_decode_str;
use serde_json::{json, Map, Value};
use tracing::warn;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SchemaReferenceMode {
    Legacy,
    Effective,
}

/// Decode a JSON Pointer token per RFC 6901.
///
/// `~1` → `/` and `~0` → `~` (order matters — `~1` must be decoded before `~0`
/// to prevent `~01` from becoming `/` instead of `~1`).
fn decode_pointer_token(token: &str) -> std::borrow::Cow<'_, str> {
    if token.contains('~') {
        std::borrow::Cow::Owned(token.replace("~1", "/").replace("~0", "~"))
    } else {
        std::borrow::Cow::Borrowed(token)
    }
}

/// Resolve a JSON `$ref` pointer like `#/components/schemas/Foo`.
///
/// Decodes RFC 6901 escape sequences in path segments (`~1` → `/`, `~0` → `~`).
/// Returns the resolved schema, or an empty object on failure.
#[cfg(feature = "toolkit")]
pub fn resolve_ref(ref_string: &str, openapi_doc: &Value) -> Value {
    resolve_schema_reference(ref_string, openapi_doc, SchemaReferenceMode::Legacy)
}

/// Read a same-document URI fragment before applying the containing object's type rules.
pub(crate) fn resolve_local_pointer<'a>(
    reference: &str,
    document: &'a Value,
) -> Result<&'a Value, &'static str> {
    let fragment = reference
        .strip_prefix('#')
        .ok_or("expected a same-document JSON Pointer")?;
    let pointer = percent_decode_str(fragment)
        .decode_utf8()
        .map_err(|_| "fragment is not valid UTF-8")?;
    if !pointer.starts_with('/') {
        return Err("expected a same-document JSON Pointer");
    }
    document.pointer(&pointer).ok_or("pointer target not found")
}

pub(crate) fn display_effective_reference(reference: &str) -> &str {
    if reference.starts_with('#') {
        reference
    } else {
        "<external-ref>"
    }
}

fn resolve_schema_reference(
    ref_string: &str,
    openapi_doc: &Value,
    mode: SchemaReferenceMode,
) -> Value {
    if mode == SchemaReferenceMode::Effective {
        if let Ok(value) = resolve_local_pointer(ref_string, openapi_doc) {
            if value.is_object() || value.is_boolean() {
                return value.clone();
            }
        }
        warn!(
            ref_string = display_effective_reference(ref_string),
            "resolve_ref: pointer does not identify a schema"
        );
        return json!({});
    }
    if !ref_string.starts_with("#/") {
        warn!(
            ref_string,
            "resolve_ref: ignoring non-local $ref (must start with '#/')"
        );
        return json!({});
    }

    let parts: Vec<&str> = ref_string[2..].split('/').collect();
    let mut current = openapi_doc;

    for part in parts {
        let decoded = decode_pointer_token(part);
        match current.get(decoded.as_ref()) {
            Some(next) => current = next,
            None => {
                warn!(
                    ref_string,
                    part, "resolve_ref: path segment not found in document"
                );
                return json!({});
            }
        }
    }

    if current.is_object() {
        current.clone()
    } else {
        warn!(
            ref_string,
            "resolve_ref: resolved value is not an object — returning empty schema"
        );
        json!({})
    }
}

/// Recursively resolve all `$ref` pointers in a schema.
///
/// Handles `$ref`, `allOf`, `anyOf`, `oneOf`, `items`, `prefixItems`,
/// `properties`, `patternProperties`, `additionalProperties`, `not`,
/// and `if`/`then`/`else`.
/// Depth-limited: resolves through depth 16 (cuts off at depth > 16),
/// matching the Python and TypeScript implementations.
pub fn deep_resolve_refs(schema: &Value, openapi_doc: &Value, depth: usize) -> Value {
    deep_resolve_schema_refs(schema, openapi_doc, depth, SchemaReferenceMode::Legacy)
}

pub(crate) fn deep_resolve_schema_refs(
    schema: &Value,
    openapi_doc: &Value,
    depth: usize,
    mode: SchemaReferenceMode,
) -> Value {
    if depth > 16 {
        warn!(depth, "deep_resolve_refs: depth limit reached — returning schema as-is to prevent infinite recursion");
        return schema.clone();
    }

    // Keep sibling annotations visible to consumers that read the resolved
    // schema directly, such as apcore's x-sensitive redaction lookup.
    if let Some(ref_str) = schema.get("$ref").and_then(|v| v.as_str()) {
        let target = resolve_schema_reference(ref_str, openapi_doc, mode);
        let resolved = deep_resolve_schema_refs(&target, openapi_doc, depth + 1, mode);
        let siblings: serde_json::Map<String, Value> = schema
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, _)| k.as_str() != "$ref")
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if siblings.is_empty() {
            return resolved;
        }
        // Siblings are walked at the SAME depth: following the reference has
        // already consumed a level and they are not a second hop.
        let walked = deep_resolve_schema_refs(&Value::Object(siblings), openapi_doc, depth, mode);
        if let Value::Object(walked) = walked {
            return merge_schema_ref_siblings(resolved, walked, mode);
        }
        return resolved;
    }

    let mut result = schema.clone();

    if let Some(obj) = result.as_object_mut() {
        // Resolve inside allOf/anyOf/oneOf
        for key in &["allOf", "anyOf", "oneOf"] {
            if let Some(Value::Array(items)) = obj.get(*key).cloned() {
                let resolved: Vec<Value> = items
                    .iter()
                    .map(|item| deep_resolve_schema_refs(item, openapi_doc, depth + 1, mode))
                    .collect();
                obj.insert(key.to_string(), Value::Array(resolved));
            }
        }

        // Resolve array items (single schema) and tuple items (array of schemas)
        if let Some(items) = obj.get("items").cloned() {
            if items.is_object() {
                obj.insert(
                    "items".to_string(),
                    deep_resolve_schema_refs(&items, openapi_doc, depth + 1, mode),
                );
            } else if let Value::Array(arr) = items {
                let resolved: Vec<Value> = arr
                    .iter()
                    .map(|item| deep_resolve_schema_refs(item, openapi_doc, depth + 1, mode))
                    .collect();
                obj.insert("items".to_string(), Value::Array(resolved));
            }
        }

        // Resolve prefixItems (JSON Schema 2020-12 tuple items)
        if let Some(Value::Array(prefix)) = obj.get("prefixItems").cloned() {
            let resolved: Vec<Value> = prefix
                .iter()
                .map(|item| deep_resolve_schema_refs(item, openapi_doc, depth + 1, mode))
                .collect();
            obj.insert("prefixItems".to_string(), Value::Array(resolved));
        }

        // Resolve nested properties
        if let Some(Value::Object(props)) = obj.get("properties").cloned() {
            let resolved: serde_json::Map<String, Value> = props
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        deep_resolve_schema_refs(&v, openapi_doc, depth + 1, mode),
                    )
                })
                .collect();
            obj.insert("properties".to_string(), Value::Object(resolved));
        }

        // Resolve patternProperties (same shape as properties but keyed by regex)
        if let Some(Value::Object(pat_props)) = obj.get("patternProperties").cloned() {
            let resolved: serde_json::Map<String, Value> = pat_props
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        deep_resolve_schema_refs(&v, openapi_doc, depth + 1, mode),
                    )
                })
                .collect();
            obj.insert("patternProperties".to_string(), Value::Object(resolved));
        }

        // Resolve additionalProperties when it is a schema (not a boolean)
        if let Some(add_props) = obj.get("additionalProperties").cloned() {
            if add_props.is_object() {
                obj.insert(
                    "additionalProperties".to_string(),
                    deep_resolve_schema_refs(&add_props, openapi_doc, depth + 1, mode),
                );
            }
        }

        // Resolve not / if / then / else (applicator keywords)
        for key in &["not", "if", "then", "else"] {
            if let Some(sub) = obj.get(*key).cloned() {
                if sub.is_object() {
                    obj.insert(
                        key.to_string(),
                        deep_resolve_schema_refs(&sub, openapi_doc, depth + 1, mode),
                    );
                }
            }
        }
    }

    result
}

fn merge_schema_ref_siblings(
    resolved: Value,
    mut siblings: Map<String, Value>,
    mode: SchemaReferenceMode,
) -> Value {
    match resolved {
        Value::Object(mut target) => {
            if mode == SchemaReferenceMode::Effective
                && siblings.keys().any(|key| !is_schema_annotation(key))
            {
                return intersect_schemas(target, siblings);
            }
            target.extend(siblings);
            Value::Object(target)
        }
        Value::Bool(true) => Value::Object(siblings),
        Value::Bool(false) => {
            // Keep sibling annotations while retaining the always-false assertion.
            let mut all_of = vec![Value::Bool(false)];
            if let Some(Value::Array(existing)) = siblings.remove("allOf") {
                all_of.extend(existing);
            }
            siblings.insert("allOf".to_string(), Value::Array(all_of));
            Value::Object(siblings)
        }
        other => other,
    }
}

fn is_schema_annotation(key: &str) -> bool {
    matches!(
        key,
        "title"
            | "description"
            | "$comment"
            | "default"
            | "examples"
            | "example"
            | "deprecated"
            | "readOnly"
            | "writeOnly"
            | "externalDocs"
    ) || key.starts_with("x-")
}

fn intersect_schemas(target: Map<String, Value>, mut siblings: Map<String, Value>) -> Value {
    for (key, value) in &target {
        // Keeping an explicit top-level type is redundant with allOf, but
        // consumers use it to decide how to present the input.
        if is_schema_annotation(key) || key == "type" {
            siblings.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    // Keep siblings adjacent to the applicator so unevaluatedProperties
    // can see the properties evaluated by the reference target.
    let mut all_of = vec![Value::Object(target)];
    if let Some(Value::Array(existing)) = siblings.remove("allOf") {
        all_of.extend(existing);
    }
    siblings.insert("allOf".to_string(), Value::Array(all_of));
    Value::Object(siblings)
}
