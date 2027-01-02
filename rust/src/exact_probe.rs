//! C1 isolated startup probe verifying linked Core runtime exact-numbers/v1 enforcement.

use serde_json::{json, Value};

fn probe_schema(maximum: &str, version: i64) -> Value {
    json!({
        "type": "object",
        "properties": {
            "value": {
                "type": "string",
                "format": "decimal",
                "x-apcore-exact": {
                    "version": version,
                    "precision": 5,
                    "scale": 2,
                    "scaleMode": "fixed",
                    "maximum": maximum
                }
            }
        },
        "required": ["value"],
        "additionalProperties": false
    })
}

/// Verify that the linked Core runtime truly enforces `exact-numbers/v1` using
/// isolated dual-bound, negative-zero, scale, type, and unknown-version probes
/// with no `pattern`, `enum`, or `const` assertions.
pub fn verify_exact_numbers_runtime() -> Result<(), String> {
    static RESULT: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    RESULT.get_or_init(probe_runtime).clone()
}

// Core 0.35.0 has no capability query. The inner import shadows this
// fallback when linked against a Core that exports the public function.
#[allow(dead_code)]
fn has_capability(_: &str) -> bool {
    false
}

fn probe_runtime() -> Result<(), String> {
    #[allow(unused_imports)]
    use apcore::*;
    if !has_capability("exact-numbers/v1") {
        return Err("Core does not advertise exact-numbers/v1".into());
    }
    let validator = SchemaValidator::new();

    // Probe 1: maximum "9.99"
    let s1 = probe_schema("9.99", 1);
    if !validator.validate(&json!({"value": "1.00"}), &s1).valid {
        return Err("Exact-numbers probe failed: rejected valid '1.00'".to_string());
    }
    if !validator.validate(&json!({"value": "9.99"}), &s1).valid {
        return Err("Exact-numbers probe failed: rejected boundary '9.99'".to_string());
    }
    for bad in [json!(1), json!("1.0"), json!("-0.00"), json!("10.00")] {
        if validator.validate(&json!({"value": bad}), &s1).valid {
            return Err("Exact-numbers probe failed: accepted invalid payload".to_string());
        }
    }

    // Probe 2: tightened maximum "1.99"
    let s2 = probe_schema("1.99", 1);
    if !validator.validate(&json!({"value": "1.99"}), &s2).valid {
        return Err("Exact-numbers probe failed: rejected boundary '1.99'".to_string());
    }
    if validator.validate(&json!({"value": "2.00"}), &s2).valid {
        return Err("Exact-numbers probe failed: accepted '2.00' above maximum '1.99'".to_string());
    }

    // Probe 3: unknown version MUST fail schema validation/compilation
    let s_bad = probe_schema("9.99", 2);
    let result = validator.validate_detailed(&json!({"value": "1.00"}), &s_bad);
    if result.valid || result.error_code != Some(apcore::ErrorCode::SchemaParseError) {
        return Err("Exact-numbers probe failed: expected SCHEMA_PARSE_ERROR for version 2".into());
    }

    Ok(())
}

/// Visit schema positions only. Instance data in examples, defaults, enums and
/// constants may legitimately contain a property named x-apcore-exact.
pub(crate) fn requires_exact(schema: &Value) -> bool {
    let mut pending = vec![schema];
    while let Some(node) = pending.pop() {
        let Some(obj) = node.as_object() else {
            continue;
        };
        if obj.contains_key("x-apcore-exact") {
            return true;
        }
        for (key, value) in obj {
            match key.as_str() {
                "properties" | "patternProperties" | "$defs" | "definitions"
                | "dependentSchemas" | "dependencies" => {
                    if let Some(children) = value.as_object() {
                        pending.extend(children.values());
                    }
                }
                "items" if value.is_array() => pending.extend(value.as_array().unwrap()),
                "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
                    if let Some(children) = value.as_array() {
                        pending.extend(children);
                    }
                }
                "items"
                | "additionalItems"
                | "contains"
                | "additionalProperties"
                | "unevaluatedProperties"
                | "unevaluatedItems"
                | "propertyNames"
                | "not"
                | "if"
                | "then"
                | "else"
                | "contentSchema" => pending.push(value),
                _ => {}
            }
        }
    }
    false
}

/// Require exact support for both sides of a declared module contract.
pub fn check_descriptor(descriptor: &apcore::registry::ModuleDescriptor) -> Result<(), String> {
    check_schemas(&descriptor.input_schema, &descriptor.output_schema)
}

pub(crate) fn check_schemas(input: &Value, output: &Value) -> Result<(), String> {
    if requires_exact(input) || requires_exact(output) {
        verify_exact_numbers_runtime()?;
    }
    Ok(())
}

#[cfg(any(feature = "cli", feature = "a2a", feature = "mcp"))]
pub(crate) fn check_module_marked(
    executor: &apcore::Executor,
    id: &str,
    version: Option<&str>,
) -> Result<bool, String> {
    // A previously generated command or tool may outlive a replacement.
    // Missing IDs still go through Core's normal visibility and error paths.
    if let Ok((_, descriptor, _)) = executor.registry().resolve_slot_snapshot(id, version) {
        if requires_exact(&descriptor.input_schema) || requires_exact(&descriptor.output_schema) {
            verify_exact_numbers_runtime()?;
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(any(feature = "cli", feature = "a2a", feature = "mcp"))]
pub(crate) fn check_module(
    executor: &apcore::Executor,
    id: &str,
    version: Option<&str>,
) -> Result<(), String> {
    check_module_marked(executor, id, version).map(|_| ())
}

/// Check the candidate before any registry side effects or lifecycle hooks.
#[cfg(any(feature = "toolkit", feature = "cli-host"))]
#[allow(clippy::result_large_err)]
pub(crate) fn register_checked(
    registry: &apcore::Registry,
    id: &str,
    module: Box<dyn apcore::Module>,
    descriptor: apcore::registry::ModuleDescriptor,
) -> Result<(), apcore::ModuleError> {
    check_descriptor(&descriptor).map_err(apcore::ModuleError::invalid_input)?;
    registry.register(id, module, descriptor)
}
