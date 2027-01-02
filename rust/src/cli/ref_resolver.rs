// apcore-cli — JSON Schema $ref inliner.
// Protocol spec: FE-08 (resolve_refs)

use serde_json::{Map, Value};
use std::collections::HashSet;
use thiserror::Error;

/// Maximum recursion depth for $ref resolution.
pub const MAX_REF_DEPTH: usize = 32;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

/// Errors produced during `$ref` resolution.
#[derive(Debug, Error)]
pub enum RefResolverError {
    /// A `$ref` target could not be found in the schema's `$defs`.
    #[error("unresolvable $ref '{reference}' in module '{module_id}' (exit 45)")]
    Unresolvable {
        reference: String,
        module_id: String,
    },

    /// A circular reference chain was detected (exit 48).
    #[error("circular $ref detected in module '{module_id}' (exit 48)")]
    Circular { module_id: String },

    /// The maximum recursion depth was exceeded.
    #[error("$ref resolution exceeded max depth {max_depth} in module '{module_id}'")]
    MaxDepthExceeded { max_depth: usize, module_id: String },
}

// ---------------------------------------------------------------------------
// resolve_refs
// ---------------------------------------------------------------------------

/// Inline all `$ref` pointers in a JSON Schema value.
///
/// Resolves `$ref` values by looking them up in `schema["$defs"]` and
/// substituting the referenced schema in-place. Handles nested schemas
/// recursively up to `max_depth`.
///
/// # Arguments
/// * `schema`    — JSON Schema value (deep-copy is used internally)
/// * `max_depth` — maximum recursion depth before raising `MaxDepthExceeded`
/// * `module_id` — module identifier for error messages
///
/// # Errors
/// * `RefResolverError::Unresolvable` — unknown `$ref` target (exit 45)
/// * `RefResolverError::Circular`     — circular reference (exit 48)
/// * `RefResolverError::MaxDepthExceeded` — depth limit reached
pub fn resolve_refs(
    schema: &Value,
    max_depth: usize,
    module_id: &str,
) -> Result<Value, RefResolverError> {
    // Deep-copy; do not modify the caller's value.
    let copy = schema.clone();

    // Extract $defs / definitions ($defs takes precedence).
    let defs: Map<String, Value> = copy
        .get("$defs")
        .or_else(|| copy.get("definitions"))
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    let mut visiting: HashSet<String> = HashSet::new();
    let resolved = resolve_node(
        copy.clone(),
        &copy,
        &defs,
        0,
        max_depth,
        &mut visiting,
        module_id,
    )?;

    // Strip definition keys from result.
    let mut result = resolved;
    if let Some(obj) = result.as_object_mut() {
        obj.remove("$defs");
        obj.remove("definitions");
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// Composition helpers
// ---------------------------------------------------------------------------

/// Sibling schemas can add sensitivity without changing the CLI's existing
/// choice of flag type, enum values or required fields.
fn inherit_sensitivity(target: &mut Map<String, Value>, source: &Value) {
    if source.get("x-sensitive") == Some(&Value::Bool(true)) {
        target.insert("x-sensitive".into(), Value::Bool(true));
    }
    if let (Some(Value::Object(props)), Some(Value::Object(source_props))) =
        (target.get_mut("properties"), source.get("properties"))
    {
        inherit_property_sensitivity(props, source_props);
    }
}

fn inherit_property_sensitivity(target: &mut Map<String, Value>, source: &Map<String, Value>) {
    for (name, field) in source {
        if let Some(Value::Object(prop)) = target.get_mut(name) {
            inherit_sensitivity(prop, field);
        }
    }
}

/// Preserve `x-apcore-exact` metadata through `$ref` siblings and combinators
/// (`allOf`/`anyOf`/`oneOf`) so CLI option parsing keeps negative-number support.
fn inherit_exact(target: &mut Map<String, Value>, source: &Value) {
    if let Some(exact) = source.get("x-apcore-exact") {
        target
            .entry("x-apcore-exact".to_string())
            .or_insert_with(|| exact.clone());
    }
    if let (Some(Value::Object(props)), Some(Value::Object(source_props))) =
        (target.get_mut("properties"), source.get("properties"))
    {
        inherit_property_exact(props, source_props);
    }
}

fn inherit_property_exact(target: &mut Map<String, Value>, source: &Map<String, Value>) {
    for (name, field) in source {
        if let Some(Value::Object(prop)) = target.get_mut(name) {
            inherit_exact(prop, field);
        }
    }
}

/// Select the last declaration first, then accumulate markers on the final
/// properties. Intermediate boolean schemas cannot carry a sensitivity marker.
fn merge_properties(parent: Map<String, Value>, branches: &[Value]) -> Map<String, Value> {
    let mut properties = parent.clone();
    for branch in branches {
        if let Some(props) = branch.get("properties").and_then(Value::as_object) {
            for (key, field) in props {
                properties.insert(key.clone(), field.clone());
            }
        }
    }
    inherit_property_sensitivity(&mut properties, &parent);
    inherit_property_exact(&mut properties, &parent);
    let mut result = Map::new();
    result.insert("properties".into(), Value::Object(properties));
    for branch in branches {
        inherit_sensitivity(&mut result, branch);
        inherit_exact(&mut result, branch);
    }
    result
}

/// Merge all branches for allOf: union properties (later wins on conflict),
/// concatenate required arrays. Dedups required first-seen-wins for cross-SDK
/// parity with TS (`new Set`) and Python (explicit seen-set). Audit
/// D9-NEW-002 (2026-05-08).
///
/// `parent_required` seeds the required list before branch iteration so that
/// parent-required items appear first — matching Python/TS order where
/// `merged["required"]` is seeded from the parent BEFORE the branch loop.
fn merge_allof(
    parent_required: &[Value],
    parent_props: Map<String, Value>,
    branches: &[Value],
) -> Map<String, Value> {
    let mut result = merge_properties(parent_props, branches);
    // Seed with parent's required first (first-seen-wins dedup — parity with py/ts).
    let mut merged_required: Vec<Value> = Vec::new();
    for item in parent_required {
        if !merged_required.contains(item) {
            merged_required.push(item.clone());
        }
    }

    for branch in branches {
        if let Some(req) = branch.get("required").and_then(|v| v.as_array()) {
            for item in req {
                if !merged_required.contains(item) {
                    merged_required.push(item.clone());
                }
            }
        }
    }

    result.insert("required".to_string(), Value::Array(merged_required));
    result
}

/// Compute the intersection of required field sets across branches.
fn intersect_required_sets(sets: Vec<HashSet<String>>) -> Vec<Value> {
    if sets.is_empty() {
        return Vec::new();
    }
    let mut iter = sets.into_iter();
    let first = iter.next().unwrap();
    iter.fold(first, |acc, set| acc.intersection(&set).cloned().collect())
        .into_iter()
        .map(Value::String)
        .collect()
}

/// Merge all branches for anyOf/oneOf: union properties, required = intersection.
fn merge_anyof(parent_props: Map<String, Value>, branches: &[Value]) -> Map<String, Value> {
    let mut result = merge_properties(parent_props, branches);
    let mut all_required_sets: Vec<HashSet<String>> = Vec::new();

    for branch in branches {
        let set: HashSet<String> = branch
            .get("required")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        all_required_sets.push(set);
    }

    let intersection = intersect_required_sets(all_required_sets);

    result.insert("required".to_string(), Value::Array(intersection));
    result
}

// Keep the type information needed to decode JSON-valued options and boolean flags. The
// dispatcher still validates against the original choice and its constraints.
fn nullable_option_type(branches: &[Value]) -> Option<Value> {
    let mut kinds = Vec::new();
    for branch in branches {
        let kind = branch.get("type")?;
        let branch_kinds = match kind {
            Value::Array(kinds) if !kinds.is_empty() => kinds.as_slice(),
            _ => std::slice::from_ref(kind),
        };
        for kind in branch_kinds {
            if !matches!(kind.as_str(), Some("array" | "object" | "boolean" | "null")) {
                return None;
            }
            if !kinds.contains(kind) {
                kinds.push(kind.clone());
            }
        }
    }
    if kinds.len() > 1
        && kinds.iter().any(|kind| kind == "null")
        && (!kinds.iter().any(|kind| kind == "boolean") || kinds.len() == 2)
    {
        Some(Value::Array(kinds))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// resolve_node (private helper)
// ---------------------------------------------------------------------------

fn lookup_ref_target(root: &Value, defs: &Map<String, Value>, ref_path: &str) -> Option<Value> {
    if ref_path == "#" {
        return Some(root.clone());
    }
    if let Some(pointer) = ref_path.strip_prefix("#/") {
        let mut current = root;
        for raw_segment in pointer.split('/') {
            let segment = raw_segment.replace("~1", "/").replace("~0", "~");
            if let Some(obj) = current.as_object() {
                current = obj.get(&segment)?;
            } else if let Some(arr) = current.as_array() {
                if segment.starts_with('+') || (segment.starts_with('0') && segment.len() > 1) {
                    return None;
                }
                current = segment.parse::<usize>().ok().and_then(|idx| arr.get(idx))?;
            } else {
                return None;
            }
        }
        return Some(current.clone());
    }
    let key = ref_path.replace("~1", "/").replace("~0", "~");
    defs.get(&key).cloned()
}

fn resolve_node(
    node: Value,
    root: &Value,
    defs: &Map<String, Value>,
    depth: usize,
    max_depth: usize,
    visiting: &mut HashSet<String>,
    module_id: &str,
) -> Result<Value, RefResolverError> {
    let mut obj = match node {
        Value::Object(map) => map,
        other => return Ok(other),
    };

    // Handle $ref substitution.
    if let Some(ref_val) = obj.remove("$ref") {
        let ref_path = ref_val.as_str().unwrap_or("").to_string();

        if depth >= max_depth {
            return Err(RefResolverError::MaxDepthExceeded {
                max_depth,
                module_id: module_id.to_string(),
            });
        }

        if visiting.contains(&ref_path) {
            return Err(RefResolverError::Circular {
                module_id: module_id.to_string(),
            });
        }

        let def = lookup_ref_target(root, defs, &ref_path).ok_or_else(|| {
            RefResolverError::Unresolvable {
                reference: ref_path.clone(),
                module_id: module_id.to_string(),
            }
        })?;

        visiting.insert(ref_path.clone());
        let mut result = resolve_node(def, root, defs, depth + 1, max_depth, visiting, module_id)?;
        // A sibling may reference the same target independently.
        visiting.remove(&ref_path);
        if let Some(resolved) = result.as_object_mut() {
            for key in ["default", "x-cli-positional", "x-apcore-exact"] {
                if let Some(value) = obj.get(key) {
                    resolved.insert(key.into(), value.clone());
                }
            }
            obj.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "properties" | "x-sensitive" | "allOf" | "anyOf" | "oneOf"
                )
            });
            if !obj.is_empty() {
                let sibling = resolve_node(
                    Value::Object(obj),
                    root,
                    defs,
                    depth,
                    max_depth,
                    visiting,
                    module_id,
                )?;
                inherit_sensitivity(resolved, &sibling);
                inherit_exact(resolved, &sibling);
            }
        }
        return Ok(result);
    }

    const COMPOSITIONS: [&str; 3] = ["allOf", "anyOf", "oneOf"];
    for keyword in COMPOSITIONS {
        let Some(branches) = obj.remove(keyword) else {
            continue;
        };
        let mut parent_props = Map::new();
        if let Some(Value::Object(props)) = obj.remove("properties") {
            for (key, field) in props {
                let resolved =
                    resolve_node(field, root, defs, depth, max_depth, visiting, module_id)?;
                parent_props.insert(key, resolved);
            }
        }
        let mut resolved = Vec::new();
        if let Value::Array(branches) = branches {
            for branch in branches {
                resolved.push(resolve_node(
                    branch,
                    root,
                    defs,
                    depth + 1,
                    max_depth,
                    visiting,
                    module_id,
                )?);
            }
        }
        let parent_required = obj
            .get("required")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let (mut result, option_type) = if keyword == "allOf" {
            let mut types = resolved.iter().filter_map(|branch| branch.get("type"));
            let container_type = types
                .next()
                .filter(|kind| matches!(kind.as_str(), Some("object" | "array")))
                .filter(|kind| types.all(|other| other == *kind))
                .cloned();
            (
                merge_allof(parent_required, parent_props, &resolved),
                container_type,
            )
        } else {
            let mut result = merge_anyof(parent_props, &resolved);
            // A parent's required fields precede the intersection of the branches.
            if !parent_required.is_empty() {
                if let Some(Value::Array(required)) = result.get_mut("required") {
                    let mut seen = HashSet::new();
                    *required = parent_required
                        .iter()
                        .chain(required.iter())
                        .filter_map(Value::as_str)
                        .filter(|name| seen.insert(*name))
                        .map(|name| Value::String(name.to_owned()))
                        .collect();
                }
            }
            (result, nullable_option_type(&resolved))
        };
        // Preserve projection precedence when several composition keywords
        // coexist. Other branches can still tighten the redaction policy.
        for sibling in COMPOSITIONS {
            if let Some(Value::Array(branches)) = obj.get(sibling) {
                for branch in branches {
                    let resolved = resolve_node(
                        branch.clone(),
                        root,
                        defs,
                        depth + 1,
                        max_depth,
                        visiting,
                        module_id,
                    )?;
                    inherit_sensitivity(&mut result, &resolved);
                    inherit_exact(&mut result, &resolved);
                }
            }
        }
        for (key, value) in obj {
            result.entry(key).or_insert(value);
        }
        if let Some(option_type) = option_type {
            result.entry("type").or_insert(option_type);
        }
        return Ok(Value::Object(result));
    }

    // Recursively resolve all values in the object map.
    let mut resolved_map = Map::with_capacity(obj.len());
    for (k, v) in obj {
        let resolved_v = resolve_node(v, root, defs, depth, max_depth, visiting, module_id)?;
        resolved_map.insert(k, resolved_v);
    }

    Ok(Value::Object(resolved_map))
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_resolve_refs_no_refs_unchanged() {
        // A schema without any $ref must be returned unchanged.
        let schema = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"}
            }
        });
        let result = resolve_refs(&schema, 32, "test.module");
        assert!(result.is_ok());
        let resolved = result.unwrap();
        assert_eq!(resolved["properties"]["name"]["type"], "string");
    }

    #[test]
    fn test_resolve_refs_simple_ref() {
        // A single $ref must be inlined from $defs.
        let schema = json!({
            "$defs": {
                "MyString": {"type": "string", "description": "A name"}
            },
            "type": "object",
            "properties": {
                "name": {"$ref": "#/$defs/MyString"}
            }
        });
        let result = resolve_refs(&schema, 32, "test.module");
        assert!(result.is_ok());
        let resolved = result.unwrap();
        assert_eq!(resolved["properties"]["name"]["type"], "string");
        assert_eq!(resolved["properties"]["name"]["description"], "A name");
        // $defs must be stripped from result.
        assert!(resolved.get("$defs").is_none());
    }

    #[test]
    fn test_resolve_refs_definitions_key_also_supported() {
        // Some schemas use "definitions" instead of "$defs".
        let schema = json!({
            "definitions": {
                "Addr": {"type": "string"}
            },
            "properties": {
                "city": {"$ref": "#/definitions/Addr"}
            }
        });
        let result = resolve_refs(&schema, 32, "test.module");
        assert!(result.is_ok());
        let resolved = result.unwrap();
        assert_eq!(resolved["properties"]["city"]["type"], "string");
        assert!(resolved.get("definitions").is_none());
    }

    #[test]
    fn test_resolve_refs_unresolvable_returns_error() {
        // An unknown $ref must yield RefResolverError::Unresolvable.
        let schema = json!({
            "type": "object",
            "properties": {
                "x": {"$ref": "#/$defs/DoesNotExist"}
            }
        });
        let result = resolve_refs(&schema, 32, "test.module");
        assert!(
            matches!(result, Err(RefResolverError::Unresolvable { .. })),
            "expected Unresolvable, got: {result:?}"
        );
    }

    #[test]
    fn test_resolve_refs_circular_returns_error() {
        // A circular $ref chain must yield RefResolverError::Circular or MaxDepthExceeded.
        let schema = json!({
            "$defs": {
                "A": {"$ref": "#/$defs/B"},
                "B": {"$ref": "#/$defs/A"}
            },
            "properties": {
                "x": {"$ref": "#/$defs/A"}
            }
        });
        let result = resolve_refs(&schema, 32, "test.module");
        assert!(
            matches!(
                result,
                Err(RefResolverError::Circular { .. })
                    | Err(RefResolverError::MaxDepthExceeded { .. })
            ),
            "expected Circular or MaxDepthExceeded, got: {result:?}"
        );
    }

    #[test]
    fn test_resolve_refs_max_depth_exceeded() {
        // max_depth=0 means the first $ref hit immediately fails.
        let schema = json!({
            "$defs": {
                "Inner": {"type": "string"}
            },
            "properties": {
                "x": {"$ref": "#/$defs/Inner"}
            }
        });
        let result = resolve_refs(&schema, 0, "test.module");
        assert!(
            matches!(result, Err(RefResolverError::MaxDepthExceeded { .. })),
            "expected MaxDepthExceeded, got: {result:?}"
        );
    }

    #[test]
    fn test_resolve_refs_nested_defs() {
        // $refs inside nested object properties must all be resolved.
        let schema = json!({
            "$defs": {
                "City": {"type": "string"}
            },
            "properties": {
                "address": {
                    "type": "object",
                    "properties": {
                        "city": {"$ref": "#/$defs/City"}
                    }
                }
            }
        });
        let result = resolve_refs(&schema, 32, "test.module");
        assert!(result.is_ok());
        let resolved = result.unwrap();
        assert_eq!(
            resolved["properties"]["address"]["properties"]["city"]["type"],
            "string"
        );
    }

    #[test]
    fn test_resolve_refs_does_not_mutate_input() {
        // The original schema must not be modified.
        let schema = json!({
            "$defs": {"T": {"type": "integer"}},
            "properties": {"x": {"$ref": "#/$defs/T"}}
        });
        let _ = resolve_refs(&schema, 32, "test.module");
        // Input schema still has $ref (not mutated).
        assert_eq!(schema["properties"]["x"]["$ref"], "#/$defs/T");
    }

    #[test]
    fn test_resolve_refs_sibling_refs_same_def() {
        // Two different properties referencing the same $def must both resolve correctly.
        let schema = json!({
            "$defs": {
                "Str": {"type": "string"}
            },
            "properties": {
                "a": {"$ref": "#/$defs/Str"},
                "b": {"$ref": "#/$defs/Str"}
            }
        });
        let result = resolve_refs(&schema, 32, "test.module");
        assert!(result.is_ok(), "sibling refs failed: {result:?}");
        let resolved = result.unwrap();
        assert_eq!(resolved["properties"]["a"]["type"], "string");
        assert_eq!(resolved["properties"]["b"]["type"], "string");
    }

    // --- Schema composition tests ---

    #[test]
    fn sensitivity_survives_composition_in_both_branch_orders() {
        for keyword in ["allOf", "anyOf", "oneOf"] {
            let mut branches = [
                json!({"properties": {"tier": {"$ref": "#/$defs/secret"}}}),
                json!({"properties": {"tier": true}}),
                json!({"properties": {"tier": {"type": "string", "x-sensitive": false}}}),
            ];
            for _ in 0..2 {
                let schema = json!({
                    "$defs": {"secret": {"type": "string", "x-sensitive": true}},
                    "properties": {"public": {"type": "string"}},
                    (keyword): branches,
                });
                let result = resolve_refs(&schema, 32, "mod").unwrap();
                assert_eq!(result["properties"]["tier"]["x-sensitive"], true);
                assert!(result["properties"]["public"].get("x-sensitive").is_none());
                branches.reverse();
            }
        }
    }

    #[test]
    fn empty_sibling_does_not_mask_sensitivity_from_another_keyword() {
        let schema = json!({
            "allOf": [{"properties": {"tier": {"type": "string", "enum": ["gold"]}}}],
            "anyOf": [{}],
            "oneOf": [{"properties": {"tier": {"x-sensitive": true}}}]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        assert_eq!(result["properties"]["tier"]["x-sensitive"], true);
        assert_eq!(result["properties"]["tier"]["enum"], json!(["gold"]));
    }

    #[test]
    fn test_allof_merges_properties() {
        let schema = json!({
            "allOf": [
                {
                    "properties": {"a": {"type": "string"}},
                    "required": ["a"]
                },
                {
                    "properties": {"b": {"type": "integer"}},
                    "required": ["b"]
                }
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        assert_eq!(result["properties"]["a"]["type"], "string");
        assert_eq!(result["properties"]["b"]["type"], "integer");
        let required: Vec<&str> = result["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(required.contains(&"a"));
        assert!(required.contains(&"b"));
    }

    #[test]
    fn test_allof_later_schema_wins_on_conflict() {
        let schema = json!({
            "allOf": [
                {"properties": {"x": {"type": "string"}}},
                {"properties": {"x": {"type": "integer"}}}
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        // Later sub-schema wins: x must be integer.
        assert_eq!(result["properties"]["x"]["type"], "integer");
    }

    #[test]
    fn test_allof_copies_non_composition_keys() {
        let schema = json!({
            "description": "My type",
            "allOf": [
                {"properties": {"a": {"type": "string"}}}
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        // "description" must survive in the merged result.
        assert_eq!(result["description"], "My type");
    }

    #[test]
    fn test_anyof_unions_properties() {
        let schema = json!({
            "anyOf": [
                {"properties": {"a": {"type": "string"}}, "required": ["a"]},
                {"properties": {"b": {"type": "integer"}}, "required": ["b"]}
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        // Both properties must appear.
        assert!(result["properties"].get("a").is_some());
        assert!(result["properties"].get("b").is_some());
    }

    #[test]
    fn test_anyof_required_is_intersection() {
        let schema = json!({
            "anyOf": [
                {"properties": {"a": {"type": "string"}, "b": {"type": "string"}}, "required": ["a", "b"]},
                {"properties": {"a": {"type": "string"}, "c": {"type": "string"}}, "required": ["a", "c"]}
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        let required: Vec<&str> = result["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        // Only "a" appears in both branches — it is the intersection.
        assert!(
            required.contains(&"a"),
            "a must be required (in both branches)"
        );
        assert!(
            !required.contains(&"b"),
            "b must not be required (only in first branch)"
        );
        assert!(
            !required.contains(&"c"),
            "c must not be required (only in second branch)"
        );
    }

    #[test]
    fn test_anyof_empty_required_when_no_overlap() {
        let schema = json!({
            "anyOf": [
                {"properties": {"a": {"type": "string"}}, "required": ["a"]},
                {"properties": {"b": {"type": "integer"}}, "required": ["b"]}
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        let required = result["required"].as_array().unwrap();
        assert!(
            required.is_empty(),
            "no fields are required in both branches"
        );
    }

    #[test]
    fn test_oneof_behaves_like_anyof() {
        let schema = json!({
            "oneOf": [
                {"properties": {"x": {"type": "string"}}, "required": ["x"]},
                {"properties": {"y": {"type": "integer"}}, "required": ["y"]}
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        assert!(result["properties"].get("x").is_some());
        assert!(result["properties"].get("y").is_some());
        assert!(result["required"].as_array().unwrap().is_empty());
    }

    #[test]
    fn test_allof_with_nested_ref() {
        // allOf sub-schema that itself contains a $ref.
        let schema = json!({
            "$defs": {
                "Base": {"properties": {"id": {"type": "integer"}}, "required": ["id"]}
            },
            "allOf": [
                {"$ref": "#/$defs/Base"},
                {"properties": {"name": {"type": "string"}}}
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        assert_eq!(result["properties"]["id"]["type"], "integer");
        assert_eq!(result["properties"]["name"]["type"], "string");
        let required: Vec<&str> = result["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(required.contains(&"id"));
    }

    /// Audit D11-NEW-001 (2026-05-08): a parent's `required` applies in
    /// addition to anyOf/oneOf branch intersection — sibling required must
    /// not be silently dropped. Cross-SDK parity with Python ref_resolver.py.
    #[test]
    fn test_anyof_preserves_parent_sibling_required() {
        let schema = json!({
            "type": "object",
            "required": ["x"],
            "anyOf": [
                {"properties": {"a": {"type": "string"}}, "required": ["a"]},
                {"properties": {"a": {"type": "integer"}}, "required": ["a"]},
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        let required: Vec<&str> = result["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        // Sibling-first ordering: parent "x" before branch-intersection "a".
        assert_eq!(required, vec!["x", "a"]);
    }

    #[test]
    fn test_oneof_preserves_parent_sibling_required() {
        let schema = json!({
            "type": "object",
            "required": ["host", "port"],
            "oneOf": [
                {"properties": {"mode": {"const": "http"}}, "required": ["scheme"]},
                {"properties": {"mode": {"const": "tcp"}}, "required": ["scheme"]},
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        let required: Vec<&str> = result["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(required, vec!["host", "port", "scheme"]);
    }

    #[test]
    fn test_anyof_dedupes_overlap_between_sibling_and_branch_intersection() {
        let schema = json!({
            "type": "object",
            "required": ["a"],
            "anyOf": [
                {"required": ["a", "b"]},
                {"required": ["a", "c"]},
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        let required: Vec<&str> = result["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        // Sibling "a" present once; branch intersection ["a"] dedup-skipped.
        assert_eq!(required, vec!["a"]);
    }

    /// Regression for A-D-002 (2026-05-12): allOf `required` parent-first ordering.
    /// Python/TS emit parent-required first; Rust previously emitted branch-first.
    /// Fixed by seeding merge_allof with parent_required before the branch loop.
    #[test]
    fn test_allof_required_parent_first_ordering() {
        let schema = json!({
            "type": "object",
            "required": ["x"],
            "allOf": [
                {"properties": {"a": {"type": "string"}}, "required": ["a"]},
                {"properties": {"b": {"type": "integer"}}, "required": ["b"]},
            ]
        });
        let result = resolve_refs(&schema, 32, "mod").unwrap();
        let required: Vec<&str> = result["required"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        // Parent "x" must appear first — cross-SDK parity with Python/TS.
        assert_eq!(required, vec!["x", "a", "b"]);
    }
}
