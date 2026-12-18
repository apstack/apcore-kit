//! Pure schema helpers shared by the transport and authoring layers.

use serde_json::Value;

#[cfg(any(feature = "a2a", feature = "toolkit"))]
pub(crate) mod references;

/// Find direct, non-sensitive output fields opted into an adapter's artifact links.
///
/// A field's second value is its canonical reference declaration, when present.
/// Legacy fields must be strings. An ambiguous reference is never treated as
/// a legacy handle, even when its runtime value is a string.
#[must_use]
pub fn artifact_fields<'a>(schema: &'a Value, marker: &str) -> Vec<(&'a str, Option<&'a Value>)> {
    const ASSERTIONS: [&str; 3] = ["x-artifact-ref", "x-media-types", "x-max-bytes"];
    const APPLICATORS: [&str; 12] = [
        "$ref",
        "$dynamicRef",
        "$recursiveRef",
        "allOf",
        "anyOf",
        "oneOf",
        "if",
        "then",
        "else",
        "dependentSchemas",
        "dependencies",
        "patternProperties",
    ];
    let direct = |value: &Value| {
        value.is_object()
            && matches!(value.get("x-sensitive"), None | Some(Value::Bool(false)))
            && APPLICATORS.iter().all(|key| value.get(*key).is_none())
    };
    if schema["type"] != "object" || !direct(schema) {
        return Vec::new();
    }
    schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, field)| {
            if !direct(field) || field[marker] != true {
                return None;
            }
            if ASSERTIONS.iter().any(|key| field.get(*key).is_some()) {
                let simple = field.as_object()?.keys().all(|key| {
                    key.starts_with("x-")
                        || matches!(key.as_str(), "type" | "title" | "description")
                });
                return (simple && (field.get("type").is_none() || field["type"] == "object"))
                    .then_some((name.as_str(), Some(field)));
            }
            (field["type"] == "string").then_some((name.as_str(), None))
        })
        .collect()
}
