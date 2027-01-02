//! Exact schema-reference checks without external resource retrieval.

use jsonschema::{
    paths::{LazyLocation, Location},
    Keyword, ValidationError,
};
use parking_lot::Mutex;
use referencing::{Draft, Registry, Resource, Uri};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, OnceLock};

const MAX_CACHED_SCHEMAS: usize = 128;
const MAX_SCHEMA_BYTES: usize = 64 * 1024;

const LOCAL_ROOT_URI: &str = "apcore://local/output-schema";

/// Advertised schemas may reference local definitions, never external resources.
struct LocalSchemaRetriever;

impl jsonschema::Retrieve for LocalSchemaRetriever {
    fn retrieve(
        &self,
        _uri: &jsonschema::Uri<&str>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err(std::io::Error::other("External schema retrieval is disabled").into())
    }
}

/// Route just this assertion through the public Core validator. The surface
/// validator still owns draft-specific reference and format behavior.
struct DecimalMultiple {
    validator: apcore::SchemaValidator,
    schema: Value,
    path: Location,
}

impl Keyword for DecimalMultiple {
    fn is_valid(&self, value: &Value) -> bool {
        !value.is_number() || self.validator.validate(value, &self.schema).valid
    }

    fn validate<'i>(
        &self,
        value: &'i Value,
        path: &LazyLocation,
    ) -> Result<(), ValidationError<'i>> {
        if self.is_valid(value) {
            return Ok(());
        }
        Err(ValidationError::custom(
            self.path.clone(),
            path.into(),
            value,
            "Expected an exact decimal multiple",
        ))
    }
}

fn build_exact_node_schema(parent: &serde_json::Map<String, Value>) -> Value {
    let mut node = serde_json::Map::new();
    for key in [
        "type",
        "format",
        "x-apcore-exact",
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
    ] {
        if let Some(value) = parent.get(key) {
            node.insert(key.to_string(), value.clone());
        }
    }
    Value::Object(node)
}

fn all_exact_declarations_valid(schema: &Value) -> bool {
    let validator = apcore::SchemaValidator::new();
    let mut pending = vec![schema];
    while let Some(node) = pending.pop() {
        let Some(obj) = node.as_object() else {
            continue;
        };
        if obj.contains_key("x-apcore-exact") {
            let node_schema = build_exact_node_schema(obj);
            let probe = validator.validate_detailed(&Value::Null, &node_schema);
            if probe.error_code == Some(apcore::ErrorCode::SchemaParseError) {
                return false;
            }
        }
        for (key, value) in obj {
            match key.as_str() {
                "properties" | "patternProperties" | "$defs" | "definitions"
                | "dependentSchemas" | "dependencies" => {
                    if let Some(children) = value.as_object() {
                        pending.extend(children.values());
                    }
                }
                "items" if value.is_array() => {
                    if let Some(children) = value.as_array() {
                        pending.extend(children);
                    }
                }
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
    true
}

/// Route `x-apcore-exact` assertions through the public Core validator while
/// preserving local-only reference and draft-strictness checks.
struct ExactNumber {
    validator: apcore::SchemaValidator,
    schema: Value,
    path: Location,
}

impl Keyword for ExactNumber {
    fn is_valid(&self, value: &Value) -> bool {
        self.validator.validate(value, &self.schema).valid
    }

    fn validate<'i>(
        &self,
        value: &'i Value,
        path: &LazyLocation,
    ) -> Result<(), ValidationError<'i>> {
        if self.is_valid(value) {
            return Ok(());
        }
        Err(ValidationError::custom(
            self.path.clone(),
            path.into(),
            value,
            "Value violates x-apcore-exact",
        ))
    }
}

type Prepared = Arc<OnceLock<Option<Arc<jsonschema::Validator>>>>;

struct Entry {
    document: Vec<u8>,
    validate_formats: bool,
    prepared: Prepared,
}

#[derive(Default)]
struct ValidatorCache(Mutex<VecDeque<Entry>>);

impl ValidatorCache {
    fn prepare(
        &self,
        schema: &Value,
        validate_formats: bool,
    ) -> Option<Arc<jsonschema::Validator>> {
        // Registry snapshots are detached. Key on the entire document, including
        // its dialect and local resources. Forms can require format assertions.
        let mut snapshot = schema.clone();
        snapshot.sort_all_objects();
        let key = serde_json::to_vec(&snapshot).ok()?;
        let prepared = if key.len() > MAX_SCHEMA_BYTES {
            Prepared::default()
        } else {
            let mut entries = self.0.lock();
            let existing = entries.iter().position(|entry| {
                entry.validate_formats == validate_formats && entry.document == key
            });
            let entry = existing
                .and_then(|index| entries.remove(index))
                .unwrap_or_else(|| Entry {
                    document: key,
                    validate_formats,
                    prepared: Prepared::default(),
                });
            let prepared = Arc::clone(&entry.prepared);
            entries.push_front(entry);
            entries.truncate(MAX_CACHED_SCHEMAS);
            prepared
        };
        // Only callers of this exact key wait for compilation. No cache lock
        // is held while resolving references, building or validating.
        let validator = prepared.get_or_init(|| {
            try_resolve_all_refs(&snapshot)?;
            if crate::exact_probe::requires_exact(&snapshot) {
                if crate::exact_probe::verify_exact_numbers_runtime().is_err() {
                    return None;
                }
                if !all_exact_declarations_valid(&snapshot) {
                    return None;
                }
            }
            jsonschema::options()
                .with_retriever(LocalSchemaRetriever)
                .with_keyword("multipleOf", |_, divisor, path| {
                    Ok(Box::new(DecimalMultiple {
                        validator: apcore::SchemaValidator::new(),
                        schema: serde_json::json!({"multipleOf": divisor}),
                        path,
                    }))
                })
                .with_keyword("x-apcore-exact", |parent, value, path| {
                    let node_schema = build_exact_node_schema(parent);
                    let validator = apcore::SchemaValidator::new();
                    let probe = validator.validate_detailed(&Value::Null, &node_schema);
                    if probe.error_code == Some(apcore::ErrorCode::SchemaParseError) {
                        return Err(ValidationError::custom(
                            path.clone(),
                            Location::new(),
                            value,
                            "Invalid x-apcore-exact declaration",
                        ));
                    }
                    Ok(Box::new(ExactNumber {
                        validator,
                        schema: node_schema,
                        path,
                    }))
                })
                .should_validate_formats(validate_formats)
                .build(&snapshot)
                .ok()
                .map(Arc::new)
        });
        if validator.is_none() {
            self.0
                .lock()
                .retain(|entry| !Arc::ptr_eq(&entry.prepared, &prepared));
        }
        validator.clone()
    }
}

pub(crate) fn matches_local_schema(value: &Value, schema: &Value, validate_formats: bool) -> bool {
    static CACHE: LazyLock<ValidatorCache> = LazyLock::new(ValidatorCache::default);
    CACHE
        .prepare(schema, validate_formats)
        .is_some_and(|validator| validator.is_valid(value))
}

fn try_resolve_all_refs(schema: &Value) -> Option<()> {
    let resource = Resource::from_contents(schema.clone()).ok()?;
    let draft = resource.draft();
    if !matches!(
        draft,
        Draft::Draft7 | Draft::Draft201909 | Draft::Draft202012
    ) {
        return None;
    }
    let registry = Registry::options()
        .retriever(Box::new(LocalSchemaRetriever))
        .try_new(LOCAL_ROOT_URI, resource)
        .ok()?;
    let uri = Uri::parse(LOCAL_ROOT_URI.to_string()).ok()?;
    let mut pending = vec![(schema, registry.resolver(uri), draft)];
    while let Some((schema, resolver, parent_draft)) = pending.pop() {
        let draft = parent_draft.detect(schema).ok()?;
        // A single validator dialect must match every embedded schema resource.
        if draft != parent_draft {
            return None;
        }
        let resolver = resolver
            .in_subresource(draft.create_resource_ref(schema))
            .ok()?;
        for keyword in reference_keywords(draft) {
            if let Some(reference) = schema.get(*keyword).and_then(Value::as_str) {
                resolver.lookup(reference).ok()?;
            }
        }
        for child in draft.subresources_of(schema) {
            pending.push((child, resolver.clone(), draft));
        }
    }
    Some(())
}

fn reference_keywords(draft: Draft) -> &'static [&'static str] {
    match draft {
        Draft::Draft202012 => &["$ref", "$dynamicRef"],
        Draft::Draft201909 => &["$ref", "$recursiveRef"],
        _ => &["$ref"],
    }
}

#[cfg(all(test, feature = "mcp"))]
mod tests {
    use super::*;
    use crate::mcp::conformance_fixtures::load_fixture;
    use crate::mcp::server::types::{CallToolResult, TextContent};
    use serde_json::json;

    #[test]
    fn schema_validator_cache_contract() {
        let fixture: Value = load_fixture("schema_validator_cache.json").unwrap();
        let mut slot = Value::Null;
        for case in fixture["test_cases"].as_array().unwrap() {
            slot.clone_from(&case["schema"]);
            let value = &case["value"];
            let valid = case["valid"].as_bool().unwrap();
            let result = CallToolResult::new(vec![TextContent::new(value.to_string())], false)
                .with_structured_content(Some(&slot));
            assert_eq!(!result.is_error, valid, "{}", case["id"]);
            assert_eq!(result.structured_content.as_ref(), valid.then_some(value));
        }
    }

    #[test]
    fn reuses_snapshots_but_separates_form_policy_and_schema_edits() {
        let cache = ValidatorCache::default();
        let mut schema =
            json!({"type":"object","properties":{"x":{"type":"string","format":"email"}}});
        let first = cache.prepare(&schema, false).unwrap();
        let reordered =
            json!({"properties":{"x":{"format":"email","type":"string"}},"type":"object"});
        assert!(Arc::ptr_eq(
            &first,
            &cache.prepare(&reordered, false).unwrap()
        ));
        assert!(!Arc::ptr_eq(&first, &cache.prepare(&schema, true).unwrap()));
        let data = json!({"x":"invalid"});
        assert!(matches_local_schema(&data, &schema, false));
        assert!(!matches_local_schema(&data, &schema, true));
        schema["properties"]["x"]["type"] = json!("integer");
        assert!(!matches_local_schema(&data, &schema, false));
        assert!(matches_local_schema(&data, &reordered, false));
    }

    #[test]
    fn concurrent_lookups_share_a_validator() {
        let cache = ValidatorCache::default();
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let callers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        cache.prepare(&json!({"type": "object"}), false).unwrap()
                    })
                })
                .collect();
            let mut validators = callers.into_iter().map(|thread| thread.join().unwrap());
            let first = validators.next().unwrap();
            assert!(validators.all(|other| Arc::ptr_eq(&first, &other)));
        });
    }

    #[test]
    fn bounded_cache_refreshes_hits_and_skips_errors_and_large_documents() {
        let cache = ValidatorCache::default();
        assert!(cache.prepare(&json!({"$ref":"#/missing"}), false).is_none());
        let large = json!({"title":"x".repeat(MAX_SCHEMA_BYTES),"required":["x"]});
        assert!(!matches_local_schema(&json!({}), &large, false));
        assert!(cache.prepare(&large, false).is_some());
        assert!(cache.0.lock().is_empty());
        let load = |i: usize| cache.prepare(&json!({"const":i}), false).unwrap();
        let first = load(0);
        let second = load(1);
        for i in 2..MAX_CACHED_SCHEMAS {
            load(i);
        }
        load(0);
        load(MAX_CACHED_SCHEMAS);
        assert!(Arc::ptr_eq(&first, &load(0)));
        assert!(!Arc::ptr_eq(&second, &load(1)));
        assert_eq!(cache.0.lock().len(), MAX_CACHED_SCHEMAS);
    }

    #[test]
    #[ignore = "microbenchmark, run via scripts/benchmark-mcp-schema.sh"]
    fn benchmark_mcp_schema_cache() {
        use std::{hint::black_box, time::Instant};
        let fixture: Value = load_fixture("schema_validator_cache.json").unwrap();
        let case = &fixture["test_cases"][0];
        for (mode, count) in [("miss", 100), ("hit", 2000)] {
            let mut samples = Vec::new();
            for batch in 0..7 {
                let schemas: Vec<_> = (0..count)
                    .map(|i| {
                        let mut schema = case["schema"].clone();
                        schema["title"] = json!(if mode == "hit" {
                            "warm".to_owned()
                        } else {
                            format!("{batch}-{i}")
                        });
                        schema
                    })
                    .collect();
                if mode == "hit" {
                    assert!(matches_local_schema(&case["value"], &schemas[0], false));
                }
                let start = Instant::now();
                for schema in &schemas {
                    assert!(matches_local_schema(
                        &case["value"],
                        black_box(schema),
                        false
                    ));
                }
                samples.push(start.elapsed().as_secs_f64() * 1e6 / count as f64);
            }
            samples.sort_by(f64::total_cmp);
            println!("Rust {mode}: {:.3} us/call", samples[3]);
        }
    }
}
