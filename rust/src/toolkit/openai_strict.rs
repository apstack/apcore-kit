//! Shared OpenAI Structured Outputs strict-mode compatibility validator.
//!
//! Lightweight, zero-heavy-dependency validator owned by `apcore_kit::toolkit`
//! (0.3-layer-architecture.md §4.5.2). Consumed by both `toolkit::binding_loader`
//! (emitting `BINDING_STRICT_SCHEMA_INCOMPATIBLE` with zero `mcp` dependency)
//! and `mcp::converters::openai`.
//!
//! Detection never rewrites the input schema. In particular, an author-written
//! `oneOf` is reported rather than downgraded to `anyOf`, preserving exclusivity
//! semantics.

use std::collections::{BTreeSet, HashMap};

use apcore::errors::{ErrorCode, ModuleError};
use serde_json::Value;

/// JSON Schema keywords OpenAI Structured Outputs rejects under `strict: true`.
/// Kept sorted for reviewability; emission order is normalized by `BTreeSet`.
pub const UNSUPPORTED_KEYWORDS: &[&str] = &[
    // Composition — explicitly listed as unsupported by OpenAI.
    "allOf",
    "dependentRequired",
    "dependentSchemas",
    "else",
    "if",
    "not",
    "then",
    // `oneOf` is absent from the supported list (only `anyOf` is named).
    "oneOf",
    // String constraints beyond `pattern` / `format`.
    "maxLength",
    "minLength",
    // Object keywords beyond `properties` / `required` / `additionalProperties`.
    "maxProperties",
    "minProperties",
    "patternProperties",
    "propertyNames",
    "unevaluatedProperties",
    // Array keywords beyond `items` / `minItems` / `maxItems`.
    "additionalItems",
    "contains",
    "maxContains",
    "minContains",
    "prefixItems",
    "unevaluatedItems",
    "uniqueItems",
];

/// The nine `format` values OpenAI Structured Outputs accepts for strings.
pub const SUPPORTED_FORMATS: &[&str] = &[
    "date-time",
    "time",
    "date",
    "duration",
    "email",
    "hostname",
    "ipv4",
    "ipv6",
    "uuid",
];

fn walk(node: &Value, path: &str, is_root: bool, found: &mut BTreeSet<String>) {
    let Some(map) = node.as_object() else {
        return;
    };

    for keyword in UNSUPPORTED_KEYWORDS {
        if map.contains_key(*keyword) {
            found.insert(format!("{path}.{keyword}"));
        }
    }

    // `anyOf` is supported, but not as the root schema.
    if is_root && map.contains_key("anyOf") {
        found.insert(format!("{path}.anyOf"));
    }

    if let Some(fmt) = map.get("format").and_then(Value::as_str) {
        if !SUPPORTED_FORMATS.contains(&fmt) {
            found.insert(format!("{path}.format={fmt}"));
        }
    }

    if let Some(properties) = map.get("properties").and_then(Value::as_object) {
        let keys: BTreeSet<&String> = properties.keys().collect();
        for key in keys {
            walk(&properties[key], &format!("{path}.{key}"), false, found);
        }
    }

    if let Some(items) = map.get("items") {
        if items.is_object() {
            walk(items, &format!("{path}[]"), false, found);
        }
    }

    if let Some(additional) = map.get("additionalProperties") {
        if additional.is_object() {
            walk(
                additional,
                &format!("{path}.additionalProperties"),
                false,
                found,
            );
        }
    }

    // Recurse into union branches only. `allOf`/`not`/`if`/`then`/`else` are
    // already reported by keyword.
    for combinator in ["anyOf", "oneOf"] {
        if let Some(branches) = map.get(combinator).and_then(Value::as_array) {
            for (index, branch) in branches.iter().enumerate() {
                walk(
                    branch,
                    &format!("{path}.{combinator}[{index}]"),
                    false,
                    found,
                );
            }
        }
    }

    for defs_key in ["$defs", "definitions"] {
        if let Some(defs) = map.get(defs_key).and_then(Value::as_object) {
            let keys: BTreeSet<&String> = defs.keys().collect();
            for key in keys {
                walk(
                    &defs[key],
                    &format!("{path}.{defs_key}.{key}"),
                    false,
                    found,
                );
            }
        }
    }
}

/// Return every feature OpenAI Structured Outputs rejects under `strict: true`.
///
/// Entries are JSON-path-style descriptors, sorted and deduplicated so Python,
/// TypeScript, and Rust emit byte-identical output:
///
/// - `$.tags.uniqueItems`   — unsupported keyword at that location
/// - `$.created.format=uri` — unsupported `format` value
/// - `$.anyOf`              — `anyOf` at the root (the root must be an object)
///
/// An empty vector means the schema is compatible.
#[must_use]
pub fn detect_openai_strict_incompatibilities(schema: &Value) -> Vec<String> {
    let mut found = BTreeSet::new();
    walk(schema, "$", true, &mut found);
    found.into_iter().collect()
}

/// Return `Err(BindingStrictSchemaIncompatible)` when `schema` contains any
/// feature OpenAI Structured Outputs rejects under `strict: true`.
///
/// `side` prefixes every reported feature (e.g. `input` / `output`); pass
/// `None` to report bare paths.
///
/// # Errors
///
/// Returns [`ErrorCode::official("BINDING_STRICT_SCHEMA_INCOMPATIBLE")`] listing every
/// incompatible feature found.
#[allow(clippy::result_large_err)]
pub fn assert_openai_strict_compatible(
    schema: &Value,
    module_id: &str,
    side: Option<&str>,
    file_path: Option<&str>,
) -> Result<(), ModuleError> {
    let features = detect_openai_strict_incompatibilities(schema);
    if features.is_empty() {
        return Ok(());
    }

    let listed: Vec<String> = match side {
        Some(side) => features.iter().map(|f| format!("{side}:{f}")).collect(),
        None => features,
    };
    let loc = file_path.map_or_else(String::new, |p| format!("{p}: "));

    let mut details = HashMap::new();
    details.insert(
        "module_id".to_string(),
        Value::String(module_id.to_string()),
    );
    details.insert(
        "features_listed".to_string(),
        Value::Array(listed.iter().cloned().map(Value::String).collect()),
    );
    if let Some(path) = file_path {
        details.insert("file_path".to_string(), Value::String(path.to_string()));
    }

    Err(ModuleError::new(
        ErrorCode::official("BINDING_STRICT_SCHEMA_INCOMPATIBLE"),
        format!(
            "{loc}binding '{module_id}' uses auto_schema: strict but inferred schema contains incompatible features: {}. See protocol-spec §5.12.5",
            listed.join(", ")
        ),
    )
    .with_details(details))
}
