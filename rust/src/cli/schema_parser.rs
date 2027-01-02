// apcore-cli — JSON Schema → clap Arg translator.
// Protocol spec: FE-09 (schema_to_clap_args, reconvert_enum_values)

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use clap::Arg;
use serde_json::Value;
use thiserror::Error;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

// Returning a string error from a closure makes clap quote the raw argument.
// Construct the diagnostic directly, without the rejected value or the choices.
#[derive(Clone)]
struct SensitiveChoice(Vec<String>);

impl clap::builder::TypedValueParser for SensitiveChoice {
    type Value = String;

    fn parse_ref(
        &self,
        _cmd: &clap::Command,
        _arg: Option<&Arg>,
        value: &std::ffi::OsStr,
    ) -> Result<String, clap::Error> {
        self.0
            .iter()
            .find(|choice| value == std::ffi::OsStr::new(choice))
            .cloned()
            .ok_or_else(|| {
                clap::Error::raw(clap::error::ErrorKind::InvalidValue, "Invalid choice.")
            })
    }
}

/// Built-in CLI flags that must not be shadowed by module schema properties.
/// Matches the TypeScript RESERVED_NAMES set (schema-parser.ts) for parity.
pub const RESERVED_PROPERTY_NAMES: &[&str] = &[
    "input",
    "yes",
    "large_input",
    "max_input_bytes",
    "format",
    "fields",
    "sandbox",
    "all_options",
    "dry_run",
    "trace",
    "stream",
    "strict_stream",
    "strategy",
    "approval_timeout",
    "approval_token",
];

/// Error type for schema parsing failures.
#[derive(Debug, Error)]
pub enum SchemaParserError {
    /// Two properties normalise to the same --flag-name.
    /// Caller must exit 48.
    #[error("Flag name collision: properties '{prop_a}' and '{prop_b}' both map to '{flag_name}'")]
    FlagCollision {
        prop_a: String,
        prop_b: String,
        flag_name: String,
    },
    /// A schema property name collides with a built-in CLI flag.
    /// Caller must exit 48.
    #[error("Schema property '{name}' conflicts with built-in CLI flag")]
    ReservedPropertyName { name: String },
}

// ---------------------------------------------------------------------------
// Output types
// ---------------------------------------------------------------------------

/// A single boolean --flag / --no-flag pair generated from a `type: boolean` property.
#[derive(Debug)]
pub struct BoolFlagPair {
    /// Original schema property name (e.g. "log_output").
    pub prop_name: String,
    /// Long name used for the positive flag (e.g. "log-output").
    pub flag_long: String,
    /// Default value from the schema's `default` field (defaults to false).
    pub default_val: bool,
}

/// Full output of schema_to_clap_args.
#[derive(Debug)]
pub struct SchemaArgs {
    /// clap Args ready to attach to a clap::Command.
    pub args: Vec<Arg>,
    /// Boolean flag pairs; used by collect_input to reconcile --flag/--no-flag.
    pub bool_pairs: Vec<BoolFlagPair>,
    /// Maps property name (snake_case) → original enum values (as serde_json::Value).
    /// Used by reconvert_enum_values for type coercion.
    pub enum_maps: HashMap<String, Vec<Value>>,
}

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

pub const HELP_TEXT_MAX_LEN: usize = 1000;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Convert a property name (snake_case) to a CLI flag long name (kebab-case).
pub fn prop_name_to_flag_name(s: &str) -> String {
    s.replace('_', "-")
}

/// Determine whether a property should use PathBuf value_parser.
fn is_file_property(prop_name: &str, prop_schema: &Value) -> bool {
    prop_name.ends_with("_file")
        || prop_schema
            .get("x-cli-file")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
}

/// Extract help text from a schema property.
/// Prefers `x-llm-description` over `description`.
/// Truncates to `max_len` chars (default: HELP_TEXT_MAX_LEN).
pub fn extract_help(prop_schema: &Value) -> Option<String> {
    extract_help_with_limit(prop_schema, HELP_TEXT_MAX_LEN)
}

/// Extract help text with a configurable max length.
pub fn extract_help_with_limit(prop_schema: &Value, max_len: usize) -> Option<String> {
    let text = prop_schema
        .get("x-llm-description")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            prop_schema
                .get("description")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        })?;

    if max_len > 0 && text.len() > max_len {
        // Find a valid UTF-8 char boundary at or before `max_len - 3` rather
        // than slicing by raw byte offset: a multi-byte character (CJK,
        // emoji, etc.) straddling that cutoff would otherwise panic with
        // "byte index N is not a char boundary". `char_indices()` yields each
        // char's START byte offset; take the last one strictly before the
        // target, then add that char's own byte length to land on the
        // boundary immediately AFTER it — which is always valid.
        let target = max_len - 3;
        let boundary = text
            .char_indices()
            .take_while(|&(i, _)| i < target)
            .last()
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        Some(format!("{}...", &text[..boundary]))
    } else {
        Some(text.to_string())
    }
}

// ---------------------------------------------------------------------------
// map_type
// ---------------------------------------------------------------------------

pub(crate) fn is_structured_option(prop_schema: &Value) -> bool {
    let is_container = |kind| matches!(kind, "object" | "array");
    match prop_schema.get("type") {
        Some(Value::String(kind)) => is_container(kind),
        Some(Value::Array(kinds)) => {
            kinds
                .iter()
                .any(|kind| kind.as_str().is_some_and(is_container))
                && kinds.iter().all(|kind| match kind.as_str() {
                    Some("null") => true,
                    Some(kind) => is_container(kind),
                    None => false,
                })
        }
        _ => false,
    }
}

pub(crate) fn repeated_item_type(prop_schema: &Value) -> Option<&str> {
    if prop_schema["type"].as_str() != Some("array") {
        return None;
    }
    prop_schema["items"]["type"]
        .as_str()
        .filter(|kind| matches!(*kind, "string" | "integer" | "number" | "boolean"))
}

pub(crate) struct PositionalProperty<'a> {
    pub(crate) name: &'a str,
    pub(crate) id: String,
}

pub(crate) fn positional_properties(schema: &Value) -> Result<Vec<PositionalProperty<'_>>, String> {
    let Some(properties) = schema["properties"].as_object() else {
        return Ok(Vec::new());
    };
    let mut indexed = BTreeMap::new();
    for (name, property) in properties {
        let Some(index) = property.get("x-cli-positional") else {
            continue;
        };
        let index = index
            .as_u64()
            .filter(|index| *index > 0 && !indexed.contains_key(index))
            .ok_or_else(|| {
                "x-cli-positional indices must be unique positive integers.".to_string()
            })?;
        if !matches!(
            extract_scalar_type(property),
            Some("string" | "integer" | "number")
        ) {
            return Err(format!(
                "x-cli-positional is only supported on scalar property '{name}'."
            ));
        }
        indexed.insert(index, name.as_str());
    }
    if indexed.keys().copied().ne(1..=indexed.len() as u64) {
        return Err("x-cli-positional indices must be consecutive starting at 1.".into());
    }
    Ok(indexed
        .into_iter()
        .map(|(index, name)| {
            let mut id = format!("_apcore_positional_{index}");
            while properties.contains_key(&id) {
                id.insert(0, '_');
            }
            PositionalProperty { name, id }
        })
        .collect())
}

/// Map a single schema property to a clap::Arg.
///
/// Returns an error only for flag collisions (detected at schema_to_clap_args level).
/// Boolean and enum types are handled by separate tasks.
/// Extract the single non-null scalar schema type from a string or nullable type array.
pub(crate) fn extract_scalar_type(prop_schema: &Value) -> Option<&str> {
    match prop_schema.get("type") {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Array(arr)) => {
            let mut non_null: Option<&str> = None;
            for item in arr {
                let s = item.as_str()?;
                if s == "null" {
                    continue;
                }
                if non_null.is_some() {
                    return None;
                }
                non_null = Some(s);
            }
            non_null
        }
        _ => None,
    }
}

pub fn map_type(prop_name: &str, prop_schema: &Value) -> Result<Arg, SchemaParserError> {
    let flag_long = prop_name_to_flag_name(prop_name);
    let schema_type = extract_scalar_type(prop_schema);
    let is_exact = prop_schema.get("x-apcore-exact").is_some();

    let arg = Arg::new(prop_name.to_string()).long(flag_long);
    if is_structured_option(prop_schema) {
        let arg = arg.allow_negative_numbers(true);
        return Ok(if repeated_item_type(prop_schema).is_some() {
            arg.action(clap::ArgAction::Append).value_name("VALUE|JSON")
        } else if schema_type == Some("object") {
            arg.value_name("JSON|@FILE")
        } else {
            arg.value_name("JSON")
        });
    }

    // Keep argument values available to the dispatcher as strings, except
    // for file paths and boolean pairs handled by their own parsers.
    let arg = match schema_type {
        Some("integer") | Some("number") => arg.allow_negative_numbers(true),
        Some("string") if is_file_property(prop_name, prop_schema) => {
            arg.value_parser(clap::value_parser!(PathBuf))
        }
        Some("string") if is_exact => arg.allow_negative_numbers(true),
        Some("string") => arg,
        Some(unknown) => {
            log_warn(format_args!(
                "Unknown schema type '{}' for property '{}', defaulting to string.",
                unknown, prop_name
            ));
            arg
        }
        None if is_exact => arg.allow_negative_numbers(true),
        None => {
            log_warn(format_args!(
                "No type specified for property '{}', defaulting to string.",
                prop_name
            ));
            arg
        }
    };

    Ok(arg)
}

// ---------------------------------------------------------------------------
// schema_to_clap_args
// ---------------------------------------------------------------------------

/// Translate a JSON Schema `properties` map into a SchemaArgs result.
///
/// Each schema property becomes one `--<name>` flag with:
/// * `help` set to the property's `x-llm-description` or `description` field
/// * `required` set when the property appears in the schema's `required` array
/// * enum variants and boolean pairs deferred to later tasks
///
/// # Arguments
/// * `schema` — JSON Schema object (may have `"properties"` key)
/// * `max_help_length` — `Option<usize>` truncation budget for help text;
///   `None` falls back to [`HELP_TEXT_MAX_LEN`] (1000), `Some(n)` selects
///   an explicit limit. Cross-SDK parity with Python's
///   `schema_to_click_options(schema, max_help_length=1000)` and TS's
///   `schemaToCliOptions(schema, maxHelpLength = 1000)`.
///
/// Returns empty SchemaArgs for schemas without properties.
pub fn schema_to_clap_args(
    schema: &Value,
    max_help_length: Option<usize>,
) -> Result<SchemaArgs, SchemaParserError> {
    schema_to_clap_args_with_limit(schema, max_help_length.unwrap_or(HELP_TEXT_MAX_LEN))
}

/// Convert JSON Schema properties to clap Args with a configurable help text max length.
pub fn schema_to_clap_args_with_limit(
    schema: &Value,
    help_max_len: usize,
) -> Result<SchemaArgs, SchemaParserError> {
    let properties = match schema.get("properties").and_then(|v| v.as_object()) {
        Some(p) => p,
        None => {
            return Ok(SchemaArgs {
                args: Vec::new(),
                bool_pairs: Vec::new(),
                enum_maps: HashMap::new(),
            });
        }
    };

    let required_list: Vec<&str> = schema
        .get("required")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();

    // Warn about required properties missing from properties map.
    for req_name in &required_list {
        if !properties.contains_key(*req_name) {
            log_warn(format_args!(
                "Required property '{}' not found in properties, skipping.",
                req_name
            ));
        }
    }

    let mut args: Vec<Arg> = Vec::new();
    let mut bool_pairs: Vec<BoolFlagPair> = Vec::new();
    let mut enum_maps: HashMap<String, Vec<Value>> = HashMap::new();
    let mut seen_flags: HashMap<String, String> = HashMap::new(); // flag_long → prop_name

    for (prop_name, prop_schema) in properties {
        // Reserved-name guard: reject schema properties that shadow built-in flags.
        if RESERVED_PROPERTY_NAMES.contains(&prop_name.replace('-', "_").as_str()) {
            return Err(SchemaParserError::ReservedPropertyName {
                name: prop_name.clone(),
            });
        }

        let flag_long = prop_name_to_flag_name(prop_name);

        // Collision detection.
        if let Some(existing) = seen_flags.get(&flag_long) {
            return Err(SchemaParserError::FlagCollision {
                prop_a: prop_name.clone(),
                prop_b: existing.clone(),
                flag_name: flag_long,
            });
        }
        seen_flags.insert(flag_long.clone(), prop_name.clone());

        let schema_type = prop_schema.get("type").and_then(|v| v.as_str());
        let is_required = required_list.contains(&prop_name.as_str());
        let help_text = extract_help_with_limit(prop_schema, help_max_len);
        let default_val = prop_schema.get("default");

        // Boolean → --flag / --no-flag pair. Must be checked before enum.
        if schema_type == Some("boolean")
            || prop_schema["type"].as_array().is_some_and(|types| {
                types.iter().any(|kind| kind == "boolean")
                    && types.iter().all(|kind| kind == "boolean" || kind == "null")
            })
        {
            let bool_default = prop_schema
                .get("default")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let mut pos_arg = Arg::new(prop_name.clone())
                .long(flag_long.clone())
                .overrides_with(prop_name.clone())
                .overrides_with(format!("no-{prop_name}"))
                .action(clap::ArgAction::SetTrue);
            let mut neg_arg = Arg::new(format!("no-{}", prop_name))
                .long(format!("no-{}", flag_long))
                .overrides_with(format!("no-{prop_name}"))
                .action(clap::ArgAction::SetFalse);

            if let Some(ref help) = help_text {
                pos_arg = pos_arg.help(help.clone());
                neg_arg = neg_arg.help(format!("Disable --{flag_long}"));
            }

            // Also register the no- flag in seen_flags to detect collisions.
            //
            // Audit D10-W1 (2026-05-08): the prior implementation called
            // `seen_flags.insert(...)` unconditionally, which silently
            // overwrote any pre-existing entry for the same `--no-X` long
            // flag (e.g. boolean `force` synthesizes `--no-force`, then a
            // sibling non-boolean `no_force` mapping to `--no-force` would
            // overwrite the entry instead of being rejected). Probe first.
            //
            // Audit D11-W5 (2026-05-08): the collision-message `prop_b`
            // value previously stored the synthetic `format!("no-{}",
            // prop_name)` string, so the diagnostic pointed at a property
            // that does not exist in the schema. Use the actual originating
            // boolean property name instead so users can locate the source.
            let no_flag_long = format!("no-{}", flag_long);
            if let Some(existing) = seen_flags.get(&no_flag_long) {
                return Err(SchemaParserError::FlagCollision {
                    prop_a: prop_name.clone(),
                    prop_b: existing.clone(),
                    flag_name: no_flag_long,
                });
            }
            seen_flags.insert(no_flag_long, prop_name.clone());

            args.push(pos_arg);
            args.push(neg_arg);

            bool_pairs.push(BoolFlagPair {
                prop_name: prop_name.clone(),
                flag_long,
                default_val: bool_default,
            });

            // Suppress unused variable warning; is_required is intentionally
            // not applied to boolean flags.
            let _ = is_required;

            continue;
        }

        // Enum handling: properties with an "enum" array (and type != "boolean").
        if let Some(enum_values) = prop_schema
            .get("enum")
            .and_then(|v| v.as_array())
            .filter(|_| !is_structured_option(prop_schema))
        {
            if enum_values.is_empty() {
                log_warn(format_args!(
                    "Empty enum for property '{}', falling through to plain string arg.",
                    prop_name
                ));
                // Fall through to plain string arg below.
            } else {
                // Convert all enum values to String for clap's PossibleValuesParser.
                let string_values: Vec<String> = enum_values
                    .iter()
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .collect();

                // Store original typed values for post-parse reconversion.
                enum_maps.insert(prop_name.clone(), enum_values.to_vec());

                let is_sensitive = prop_schema
                    .get("x-sensitive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut arg = Arg::new(prop_name.clone())
                    .long(flag_long)
                    .allow_negative_numbers(
                        matches!(extract_scalar_type(prop_schema), Some("integer" | "number"))
                            || prop_schema.get("x-apcore-exact").is_some(),
                    )
                    .required(false); // required enforced post-parse for STDIN compatibility
                if is_sensitive {
                    arg = arg.value_parser(SensitiveChoice(string_values));
                } else {
                    arg = arg.value_parser(clap::builder::PossibleValuesParser::new(string_values));
                }

                // Attach help text with optional [required] annotation.
                if let Some(help) = help_text {
                    let annotated = if is_required {
                        format!("{} [required]", help)
                    } else {
                        help
                    };
                    arg = arg.help(annotated);
                } else if is_required {
                    arg = arg.help("[required]");
                }

                if let Some(dv) = default_val {
                    let dv_str = match dv {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    arg = arg.default_value(dv_str);
                }

                args.push(arg);
                continue;
            }
        }

        // Build Arg using map_type. `.required(false)` unconditionally, then
        // annotate the help text instead — mirroring the enum branch above
        // (see its "STDIN compatibility" comment). Setting
        // `.required(is_required)` here made clap refuse to parse the
        // command line at all whenever a required property's flag was
        // omitted, even though `--input -` / STDIN piping exists precisely
        // so required fields can arrive that way instead of as a flag.
        // Required-ness is enforced post-parse via jsonschema validation
        // against the merged input, exactly like the enum branch and like
        // Python's `schema_parser.py` (`required=False` at the Click level,
        // `[required]` appended to help text only).
        let mut arg = map_type(prop_name, prop_schema)?.required(false);

        let help_text = match (help_text, is_required) {
            (Some(help), true) => Some(format!("{help} [required]")),
            (Some(help), false) => Some(help),
            (None, true) => Some("[required]".to_string()),
            (None, false) => None,
        };

        if let Some(help) = help_text {
            arg = arg.help(help);
        }

        // Default value (set as string; clap parses it through the value_parser).
        if let Some(dv) = default_val {
            let dv_str = match dv {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            arg = arg.default_value(dv_str);
        }

        args.push(arg);
    }

    Ok(SchemaArgs {
        args,
        bool_pairs,
        enum_maps,
    })
}

/// Compose generated-command positionals from the existing flag definitions.
pub(crate) fn generate_positional_args(schema: &Value, flags: &[Arg]) -> Result<Vec<Arg>, String> {
    positional_properties(schema)?
        .into_iter()
        .enumerate()
        .map(|(index, positional)| {
            let flag = flags
                .iter()
                .find(|arg| arg.get_id().as_str() == positional.name)
                .ok_or_else(|| format!("Positional property '{}' has no flag.", positional.name))?;
            let mut arg = Arg::new(positional.id)
                .index(index + 1)
                .value_name(prop_name_to_flag_name(positional.name))
                .value_parser(flag.get_value_parser().clone())
                .allow_negative_numbers(flag.is_allow_negative_numbers_set());
            if let Some(help) = flag.get_help() {
                arg = arg.help(help.clone());
            }
            Ok(arg)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// reconvert_enum_values
// ---------------------------------------------------------------------------

/// Re-map string enum values from CLI args back to their JSON-typed forms.
///
/// clap always produces `String` values; this function converts them to the
/// correct JSON type (number, boolean, null) based on the original schema
/// definition stored in `schema_args.enum_maps`.
///
/// # Arguments
/// * `kwargs`      — raw CLI arguments map (string values from clap)
/// * `schema_args` — the SchemaArgs produced by `schema_to_clap_args`
///
/// Returns a new map with enum values converted to their correct JSON types.
/// Non-enum keys and Null values pass through unchanged.
/// Strict source-aware enum reconversion for explicit CLI argv string values.
///
/// Rejects ambiguous CLI enum values where multiple original enum members share
/// the same string spelling (e.g., `1` and `"1"`), directing the caller to use
/// `--input` JSON. Returns the exact original `Value` when uniquely matched.
pub fn try_reconvert_enum_values(
    kwargs: HashMap<String, Value>,
    schema_args: &SchemaArgs,
) -> Result<HashMap<String, Value>, String> {
    let mut result = kwargs;

    for (key, original_variants) in &schema_args.enum_maps {
        let val = match result.get(key) {
            Some(v) => v.clone(),
            None => continue,
        };

        // Skip null / non-string values (already typed from JSON or absent).
        let str_val = match &val {
            Value::String(s) => s.clone(),
            _ => continue,
        };

        let matches: Vec<&Value> = original_variants
            .iter()
            .filter(|v| {
                let as_str = match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                as_str == str_val
            })
            .collect();

        if matches.len() > 1 {
            return Err(format!(
                "Ambiguous enum value for '--{}'; use --input JSON to specify the exact type.",
                prop_name_to_flag_name(key)
            ));
        }

        if let Some(orig) = matches.first() {
            if orig.is_null() {
                return Err(format!(
                    "Use --input JSON to supply null for '--{}'.",
                    prop_name_to_flag_name(key)
                ));
            }
            result.insert(key.clone(), (*orig).clone());
        }
    }

    Ok(result)
}

pub fn reconvert_enum_values(
    kwargs: HashMap<String, Value>,
    schema_args: &SchemaArgs,
) -> HashMap<String, Value> {
    let backup = kwargs.clone();
    try_reconvert_enum_values(kwargs, schema_args).unwrap_or(backup)
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

surface_message_loggers!(log_warn => warn);
