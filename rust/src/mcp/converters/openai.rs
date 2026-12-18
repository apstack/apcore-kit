//! OpenAIConverter — converts apcore module descriptors to OpenAI function-calling format.

use std::collections::HashMap;

use crate::toolkit::ScannedModule;
use apcore::module::{ModuleAnnotations, ModuleExample};
use apcore::registry::registry::Registry;
use apcore::schema::to_strict_schema;
use serde_json::Value;

use super::prepare_llm_schema;
use crate::mcp::adapters::{AdapterError, AnnotationMapper, ModuleIDNormalizer, SchemaConverter};
use crate::mcp::markdown;

// ---- Error type -------------------------------------------------------------

/// Errors that can occur during OpenAI tool conversion.
#[derive(Debug, thiserror::Error)]
pub enum ConverterError {
    /// An adapter-layer error (schema conversion, ID normalization, etc.).
    #[error("adapter error: {0}")]
    Adapter(#[from] AdapterError),

    /// Strict mode transformation failed.
    #[error("strict mode conversion failed: {0}")]
    StrictMode(String),
}

// ---- Convert options --------------------------------------------------------

/// Options for the `*_with_options` variants of [`OpenAIConverter`] methods.
///
/// Constructed via [`ConvertOptions::default`] or [`ConvertOptions::new`]
/// + the chainable setters. Each setter returns `Self` so callers can
///   build the options inline:
///
/// ```ignore
/// let tools = converter.convert_registry_json_with_options(
///     &registry_json,
///     ConvertOptions::default()
///         .with_embed_annotations(true)
///         .with_rich_description(true),
///     None,
///     None,
/// )?;
/// ```
///
/// The fieldful options struct exists so adding cross-cutting flags
/// (currently `rich_description`, future possibilities like
/// `embed_examples`, `compact_schema`) doesn't ratchet the positional
/// signature of every public method.
#[derive(Debug, Clone)]
pub struct ConvertOptions {
    /// Append annotation hints (e.g. `[idempotent]`) to the description.
    pub embed_annotations: bool,
    /// Apply OpenAI strict-mode transformations to the schema.
    pub strict: bool,
    /// Replace the plain ``description`` with a Markdown body rendered
    /// by `crate::toolkit::format_module(Markdown)` — title,
    /// description, parameters, returns, behavior table, tags,
    /// examples. LLMs select tools primarily from this string;
    /// Markdown packs more decision-relevant signal per token.
    pub rich_description: bool,
}

impl Default for ConvertOptions {
    fn default() -> Self {
        Self {
            embed_annotations: false,
            strict: true,
            rich_description: false,
        }
    }
}

impl ConvertOptions {
    /// Construct with strict mode enabled and other options disabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Toggle annotation embedding.
    pub fn with_embed_annotations(mut self, embed: bool) -> Self {
        self.embed_annotations = embed;
        self
    }

    /// Toggle OpenAI strict mode.
    pub fn with_strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// Toggle Markdown rendering of `description`.
    pub fn with_rich_description(mut self, rich: bool) -> Self {
        self.rich_description = rich;
        self
    }
}

// ---- OpenAIConverter --------------------------------------------------------

/// Converts apcore registries and module descriptors to OpenAI-compatible
/// tool/function definitions.
///
/// Composes the adapter components ([`SchemaConverter`], [`AnnotationMapper`],
/// [`ModuleIDNormalizer`]) and adds OpenAI-specific strict mode processing.
pub struct OpenAIConverter {
    _schema_converter: SchemaConverter,
    _annotation_mapper: AnnotationMapper,
    _id_normalizer: ModuleIDNormalizer,
}

impl OpenAIConverter {
    /// Create a new `OpenAIConverter` with default adapter instances.
    pub fn new() -> Self {
        Self {
            _schema_converter: SchemaConverter,
            _annotation_mapper: AnnotationMapper,
            _id_normalizer: ModuleIDNormalizer,
        }
    }

    /// Convert all modules in an apcore [`Registry`] to OpenAI tool definitions.
    ///
    /// Primary public API matching Python+TS duck-typed Registry object interface.
    /// Calls `registry.list()` and `registry.get_definition()` to enumerate
    /// modules, then delegates to [`Self::convert_descriptor`]. [D11-024]
    ///
    /// # Arguments
    /// * `registry` — a live apcore Registry.
    /// * `embed_annotations` — if true, append annotation hints to descriptions.
    /// * `strict` — if true, enable OpenAI strict mode on schemas.
    /// * `tags` — if provided, only include modules whose tags contain ALL specified tags.
    /// * `prefix` — if provided, only include modules whose ID starts with the prefix.
    pub fn convert_registry(
        &self,
        registry: &Registry,
        embed_annotations: bool,
        strict: bool,
        tags: Option<&[&str]>,
        prefix: Option<&str>,
    ) -> Result<Vec<Value>, ConverterError> {
        self.convert_registry_with_options(
            registry,
            ConvertOptions::default()
                .with_embed_annotations(embed_annotations)
                .with_strict(strict),
            tags,
            prefix,
        )
    }

    /// Like [`Self::convert_registry`] but takes a [`ConvertOptions`]
    /// struct, supporting `rich_description` for Markdown-rendered tool
    /// descriptions (apcore-toolkit `format_module(Markdown)`).
    pub fn convert_registry_with_options(
        &self,
        registry: &Registry,
        options: ConvertOptions,
        tags: Option<&[&str]>,
        prefix: Option<&str>,
    ) -> Result<Vec<Value>, ConverterError> {
        let module_ids = registry.list(tags, prefix, None);
        let mut tools = Vec::new();
        let mut seen_names: HashMap<String, String> = HashMap::new();
        // Sort for deterministic output
        let mut sorted_ids = module_ids;
        sorted_ids.sort();

        for module_id in &sorted_ids {
            let Ok(Some(descriptor)) = registry.get_definition(module_id) else {
                continue;
            };
            // Description sourcing: when `rich_description` is on we
            // delegate straight to the markdown helper which has direct
            // access to the real `ModuleDescriptor` (including
            // documentation, examples, display overlay) — strictly
            // richer than the JSON-projection path. Otherwise fall back
            // to the descriptor's plain `description` field.
            let description = if options.rich_description {
                // [A-D-MD-3] The helper reports a render failure as None; the
                // plain description is the caller's fallback.
                markdown::render_module_markdown(&descriptor, true)
                    .unwrap_or_else(|| descriptor.description.clone())
            } else {
                descriptor.description.clone()
            };
            // Build a JSON Value from the descriptor for convert_descriptor.
            // We pass `rich_description: false` here because the description
            // is already finalized above.
            let descriptor_json = serde_json::json!({
                "input_schema": descriptor.input_schema,
                "annotations": descriptor.annotations,
                "tags": descriptor.tags,
            });
            let inner_options = options.clone().with_rich_description(false);
            let tool = self.convert_descriptor_with_options(
                module_id,
                &descriptor_json,
                &description,
                inner_options,
            )?;
            let tool_name = tool
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            if let Some(existing) = seen_names.get(&tool_name) {
                if existing != module_id {
                    return Err(ConverterError::StrictMode(format!(
                        "OpenAI function-name collision: module ids '{existing}' and \
                         '{module_id}' both normalize to '{tool_name}'."
                    )));
                }
            }
            seen_names.insert(tool_name, module_id.clone());
            tools.push(tool);
        }
        Ok(tools)
    }

    /// Convert all modules in a registry to OpenAI tool definitions.
    ///
    /// The registry is a JSON object where each key is a module ID and each value
    /// is an object with `description`, `input_schema`, `annotations`, and
    /// optionally `tags` (array of strings).
    ///
    /// # Arguments
    /// * `registry` - A JSON object mapping module IDs to their descriptors.
    /// * `embed_annotations` - If true, append annotation hints to descriptions.
    /// * `strict` - If true, enable OpenAI strict mode on schemas.
    /// * `tags` - If provided, only include modules whose tags contain ALL specified tags.
    /// * `prefix` - If provided, only include modules whose ID starts with the prefix.
    ///
    /// # Returns
    /// A vector of OpenAI-compatible tool objects.
    pub fn convert_registry_json(
        &self,
        registry: &Value,
        embed_annotations: bool,
        strict: bool,
        tags: Option<&[&str]>,
        prefix: Option<&str>,
    ) -> Result<Vec<Value>, ConverterError> {
        self.convert_registry_json_with_options(
            registry,
            ConvertOptions::default()
                .with_embed_annotations(embed_annotations)
                .with_strict(strict),
            tags,
            prefix,
        )
    }

    /// Like [`Self::convert_registry`] but takes a [`ConvertOptions`]
    /// struct, supporting `rich_description` for Markdown-rendered tool
    /// descriptions. The JSON entry for each module is adapted to a
    /// transient [`ScannedModule`] via [`json_entry_to_scanned_module`]
    /// before delegating to `crate::toolkit::format_module(Markdown)`.
    pub fn convert_registry_json_with_options(
        &self,
        registry: &Value,
        options: ConvertOptions,
        tags: Option<&[&str]>,
        prefix: Option<&str>,
    ) -> Result<Vec<Value>, ConverterError> {
        let modules = match registry.as_object() {
            Some(m) => m,
            None => return Ok(Vec::new()),
        };

        let mut tools = Vec::new();
        // [OC-3] Track normalized names so we can detect collisions.
        // OpenAI function names must be unique post-normalization
        // (dot→hyphen). E.g. `a.b` and `a-b` both normalize to `a-b`;
        // without this guard we'd silently emit two tools with
        // identical function.name, producing undefined OpenAI behavior.
        let mut seen_names: HashMap<String, String> = HashMap::new();
        // Sort keys for deterministic output
        let mut module_ids: Vec<&String> = modules.keys().collect();
        module_ids.sort();

        for module_id in module_ids {
            // Apply prefix filter
            if let Some(pfx) = prefix {
                if !module_id.starts_with(pfx) {
                    continue;
                }
            }

            let entry = match modules.get(module_id.as_str()) {
                Some(v) => v,
                None => continue,
            };

            // Apply tags filter
            if let Some(required_tags) = tags {
                let module_tags: Vec<&str> = entry
                    .get("tags")
                    .and_then(|t| t.as_array())
                    .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                    .unwrap_or_default();

                if !required_tags.iter().all(|t| module_tags.contains(t)) {
                    continue;
                }
            }

            let plain_description = entry
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("");

            // When rich_description is on, project the JSON entry into a
            // transient ScannedModule and delegate to apcore-toolkit's
            // `format_module(Markdown)`. This is the JSON-path equivalent
            // of what `convert_registry_with_options` does with
            // a real `ModuleDescriptor`. The toolkit's Markdown style
            // gracefully handles missing fields (empty `## Examples`,
            // empty `## Behavior` table) so a sparse JSON entry still
            // produces a usable rendering.
            let description: String = if options.rich_description {
                let scanned = json_entry_to_scanned_module(module_id, entry);
                match crate::toolkit::format_module(
                    &scanned,
                    crate::toolkit::ModuleStyle::Markdown,
                    true,
                ) {
                    crate::toolkit::FormatOutput::Text(text) => text,
                    _ => plain_description.to_string(),
                }
            } else {
                plain_description.to_string()
            };

            // Pass rich_description=false to the inner call — the
            // description is already finalized above.
            let inner_options = options.clone().with_rich_description(false);
            let tool = self.convert_descriptor_with_options(
                module_id,
                entry,
                &description,
                inner_options,
            )?;
            // Extract the function name from the tool envelope.
            let tool_name = tool
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            if let Some(existing) = seen_names.get(&tool_name) {
                if existing != module_id {
                    return Err(ConverterError::StrictMode(format!(
                        "OpenAI function-name collision: module ids '{existing}' and \
                         '{module_id}' both normalize to '{tool_name}'. OpenAI requires \
                         unique function names; rename one of the modules to avoid the collision."
                    )));
                }
            }
            seen_names.insert(tool_name, module_id.clone());
            tools.push(tool);
        }

        Ok(tools)
    }

    /// Convert a single apcore module descriptor to an OpenAI tool definition.
    ///
    /// # Arguments
    /// * `name` - The module ID (dot-separated).
    /// * `descriptor` - The module descriptor as a JSON value containing
    ///   `input_schema` and optionally `annotations`.
    /// * `description` - The module description string.
    /// * `embed_annotations` - If true, append annotation hints to description.
    /// * `strict` - If true, enable OpenAI strict mode.
    ///
    /// # Returns
    /// An OpenAI-compatible tool object with `type`, `function.name`,
    /// `function.description`, `function.parameters`, and optionally `function.strict`.
    pub fn convert_descriptor(
        &self,
        name: &str,
        descriptor: &Value,
        description: &str,
        embed_annotations: bool,
        strict: bool,
    ) -> Result<Value, ConverterError> {
        self.convert_descriptor_with_options(
            name,
            descriptor,
            description,
            ConvertOptions::default()
                .with_embed_annotations(embed_annotations)
                .with_strict(strict),
        )
    }

    /// Like [`Self::convert_descriptor`] but takes a [`ConvertOptions`]
    /// struct. When `options.rich_description` is set the supplied
    /// `description` is replaced by `crate::toolkit::format_module`
    /// Markdown rendering of a transient ScannedModule projected from
    /// the JSON `descriptor`.
    pub fn convert_descriptor_with_options(
        &self,
        name: &str,
        descriptor: &Value,
        description: &str,
        options: ConvertOptions,
    ) -> Result<Value, ConverterError> {
        // Normalize the module ID (dot -> dash)
        let normalized_name = ModuleIDNormalizer::normalize(name)?;

        // Convert input schema
        let input_schema = descriptor
            .get("input_schema")
            .cloned()
            .unwrap_or(Value::Null);
        // OpenAI converter keeps legacy (non-strict) behavior; callers can
        // opt-in separately. MCP tool schemas in factory.rs use strict mode.
        let mut parameters = SchemaConverter::copy_referenced_input_schema(&input_schema);

        // Resolve the LLM-facing description. `rich_description` swaps
        // the supplied plain description for a Markdown body rendered
        // via `crate::toolkit::format_module`. The annotation suffix is
        // appended afterwards as a strict superset.
        let mut desc = if options.rich_description {
            let scanned = json_entry_to_scanned_module(name, descriptor);
            match crate::toolkit::format_module(
                &scanned,
                crate::toolkit::ModuleStyle::Markdown,
                true,
            ) {
                crate::toolkit::FormatOutput::Text(text) => text,
                _ => description.to_string(),
            }
        } else {
            description.to_string()
        };
        if options.embed_annotations {
            // Deserialize annotations from the descriptor JSON into ModuleAnnotations
            let annotations: Option<ModuleAnnotations> = descriptor
                .get("annotations")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let suffix = AnnotationMapper::to_description_suffix(annotations.as_ref());
            desc.push_str(&suffix);
        }

        // Apply strict mode if requested
        if options.strict {
            parameters = Self::apply_strict_mode(&parameters);
        }

        // Build the function object
        let mut function = serde_json::json!({
            "name": normalized_name,
            "description": desc,
            "parameters": parameters,
        });

        if options.strict {
            function["strict"] = serde_json::json!(true);
        }

        Ok(serde_json::json!({
            "type": "function",
            "function": function,
        }))
    }

    /// Convert one module to a Responses API function tool.
    pub fn convert_responses_descriptor(
        &self,
        name: &str,
        descriptor: &Value,
        description: &str,
        options: ConvertOptions,
    ) -> Result<Value, ConverterError> {
        let strict = options.strict;
        let chat = self.convert_descriptor_with_options(name, descriptor, description, options)?;
        Ok(responses_tool(chat, strict))
    }

    /// Convert a registry to Responses API function tools.
    pub fn convert_responses_registry(
        &self,
        registry: &Registry,
        options: ConvertOptions,
        tags: Option<&[&str]>,
        prefix: Option<&str>,
    ) -> Result<Vec<Value>, ConverterError> {
        let strict = options.strict;
        Ok(self
            .convert_registry_with_options(registry, options, tags, prefix)?
            .into_iter()
            .map(|chat| responses_tool(chat, strict))
            .collect())
    }

    // ---- Strict mode helpers (private) --------------------------------------

    /// Apply OpenAI strict mode transformations to a schema.
    ///
    /// 1. Promotes `x-llm-description` to `description` wherever it appears.
    /// 2. Strips all `x-*` extension keys and `default` keys.
    /// 3. Enforces strict mode rules (`additionalProperties: false`, all
    ///    properties required, optional properties become nullable).
    fn apply_strict_mode(schema: &Value) -> Value {
        let mut schema = schema.clone();
        prepare_llm_schema(&mut schema, false);
        to_strict_schema(&schema)
    }
}

impl Default for OpenAIConverter {
    fn default() -> Self {
        Self::new()
    }
}

fn responses_tool(mut chat: Value, strict: bool) -> Value {
    let mut tool = chat["function"].take();
    tool["type"] = Value::String("function".to_owned());
    tool["strict"] = Value::Bool(strict);
    tool
}

// ---- JSON → ScannedModule adapter -------------------------------------------

/// Project a JSON entry from the duck-typed registry-as-JSON form
/// (`{module_id: {description, input_schema, output_schema?, annotations,
/// tags, examples?, metadata?, ...}}`) into an `crate::toolkit::ScannedModule`
/// suitable for `format_module` Markdown rendering.
///
/// This is the adapter that lets [`OpenAIConverter::convert_registry`] —
/// the JSON path — opt in to `rich_description=true` even though it
/// doesn't have a real [`apcore::registry::ModuleDescriptor`] in hand.
/// Missing fields fall back to sensible defaults so the toolkit's
/// markdown sections (`## Parameters`, `## Returns`, `## Behavior`,
/// `## Tags`, `## Examples`) gracefully render whatever the entry
/// actually carries.
pub fn json_entry_to_scanned_module(module_id: &str, entry: &Value) -> ScannedModule {
    let description = entry
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let input_schema = entry
        .get("input_schema")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let output_schema = entry
        .get("output_schema")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let tags: Vec<String> = entry
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let version = entry
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("1.0.0")
        .to_string();
    let annotations: Option<ModuleAnnotations> = entry
        .get("annotations")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let documentation = entry
        .get("documentation")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let examples: Vec<ModuleExample> = entry
        .get("examples")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|e| serde_json::from_value(e.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    let metadata: HashMap<String, Value> = entry
        .get("metadata")
        .and_then(|v| v.as_object())
        .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let display = entry.get("display").cloned();
    ScannedModule {
        module_id: module_id.to_string(),
        description,
        input_schema,
        output_schema,
        tags,
        target: String::new(),
        version,
        annotations,
        documentation,
        suggested_alias: None,
        examples,
        metadata,
        display,
        warnings: vec![],
    }
}

// ---- Tests ------------------------------------------------------------------

#[cfg(test)]
mod tests;
