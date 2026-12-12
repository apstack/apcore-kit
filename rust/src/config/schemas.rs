//! The configuration schemas shipped alongside Kit are the source of defaults and strict keys.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use apcore::{InMemoryRefResolver, SchemaValidator};
use serde_json::{Map, Value};

const FRAMEWORK: &str = include_str!(concat!(
    env!("APCORE_KIT_CONFIG_SCHEMAS"),
    "/apcore-config.schema.json"
));
const SYSTEM_MODULES: &str = include_str!(concat!(
    env!("APCORE_KIT_CONFIG_SCHEMAS"),
    "/sys-modules.schema.json"
));
const DEFAULTS: &str = include_str!(concat!(
    env!("APCORE_KIT_CONFIG_SCHEMAS"),
    "/defaults.schema.json"
));

static FRAMEWORK_SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    let mut resolver = InMemoryRefResolver::default();
    resolver.add_document("sys-modules.schema.json", parse(SYSTEM_MODULES));
    resolver
        .resolve(&parse(FRAMEWORK))
        .expect("Kit configuration schemas resolve")
});

static CANONICAL_DEFAULTS: LazyLock<Value> =
    LazyLock::new(|| defaults(&parse(DEFAULTS)).expect("Kit canonical configuration has defaults"));

fn parse(content: &str) -> Value {
    serde_json::from_str(content).expect("Kit configuration schema parses")
}

fn defaults(schema: &Value) -> Option<Value> {
    if let Some(value) = schema.get("default") {
        return Some(value.clone());
    }
    let fields: Map<_, _> = schema
        .get("properties")?
        .as_object()?
        .iter()
        .filter_map(|(key, child)| defaults(child).map(|value| (key.clone(), value)))
        .collect();
    (!fields.is_empty()).then_some(Value::Object(fields))
}

pub(super) fn canonical_defaults() -> Value {
    CANONICAL_DEFAULTS.clone()
}

pub(super) fn namespace_defaults(name: &str) -> Option<Value> {
    defaults(FRAMEWORK_SCHEMA.get("properties")?.get(name)?)
}

/// Scalar constraints historically enforced by the configuration loader.
#[doc(hidden)]
pub const CONSTRAINED_CONFIG_KEYS: &[&str] = &[
    "acl.default_effect",
    "executor.default_timeout",
    "executor.global_timeout",
    "executor.max_call_depth",
    "executor.max_module_repeat",
    "extensions.max_depth",
    "observability.tracing.exporter",
    "observability.tracing.otlp_endpoint",
    "observability.tracing.sampling_rate",
    "observability.tracing.strategy",
    "sys_modules.error_history.max_entries_per_module",
    "sys_modules.error_history.max_total_entries",
    "sys_modules.events.thresholds.error_rate",
    "sys_modules.events.thresholds.latency_p99_ms",
];

fn property<'a>(schema: &'a Value, key: &str) -> Option<&'a Value> {
    if let Some(child) = schema.get("properties").and_then(|fields| fields.get(key)) {
        return Some(child);
    }
    ["oneOf", "anyOf", "allOf"]
        .into_iter()
        .filter_map(|variant| schema.get(variant)?.as_array())
        .flatten()
        .find_map(|branch| property(branch, key))
}

pub(super) fn invalid_config_values(document: &Value) -> Vec<String> {
    static VALIDATOR: LazyLock<SchemaValidator> = LazyLock::new(SchemaValidator::new);
    let mut violations = Vec::new();
    for key in CONSTRAINED_CONFIG_KEYS {
        let Some(value) = key
            .split('.')
            .try_fold(document, |node, segment| node.get(segment))
        else {
            continue;
        };
        let schema = key
            .split('.')
            .try_fold(&*FRAMEWORK_SCHEMA, property)
            .expect("Kit scalar constraints reference a schema property");
        // The legacy exporter imposed an additional nonempty-endpoint constraint.
        if *key == "observability.tracing.otlp_endpoint"
            && value.as_str().is_some_and(|url| url.trim().is_empty())
        {
            violations.push(format!("{key}: must be a non-empty URL string or null"));
            continue;
        }
        for issue in VALIDATOR.validate(value, schema).errors {
            violations.push(format!("{key}: {}", issue.message));
        }
    }
    violations
}

static FRAMEWORK_KEYS: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    let mut keys = BTreeSet::new();
    collect_framework_keys(&FRAMEWORK_SCHEMA, "", &mut keys);
    collect_framework_keys(&parse(DEFAULTS), "", &mut keys);
    keys
});

fn collect_framework_keys(schema: &Value, prefix: &str, keys: &mut BTreeSet<String>) {
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        for (key, schema) in properties {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            collect_framework_keys(schema, &path, keys);
            keys.insert(path);
        }
    }
    for variant in ["oneOf", "anyOf", "allOf"] {
        if let Some(variants) = schema.get(variant).and_then(Value::as_array) {
            for branch in variants {
                collect_framework_keys(branch, prefix, keys);
            }
        }
    }
}

fn is_framework_section(path: &str) -> bool {
    let prefix = format!("{path}.");
    FRAMEWORK_KEYS
        .range(prefix.clone()..)
        .next()
        .is_some_and(|key| key.starts_with(&prefix))
}

pub(super) fn unknown_framework_keys(document: &Value) -> Vec<String> {
    fn collect(tree: &Map<String, Value>, section: &str, unknown: &mut Vec<String>) {
        for (key, value) in tree {
            let path = format!("{section}.{key}");
            if !FRAMEWORK_KEYS.contains(&path) {
                unknown.push(path);
            } else if let Some(child) = value.as_object().filter(|_| is_framework_section(&path)) {
                collect(child, &path, unknown);
            }
        }
    }
    let mut unknown = Vec::new();
    if let Some(root) = document.as_object() {
        for (section, value) in root {
            if let Some(tree) = value.as_object().filter(|_| is_framework_section(section)) {
                collect(tree, section, &mut unknown);
            }
        }
    }
    unknown.sort_unstable();
    unknown
}
