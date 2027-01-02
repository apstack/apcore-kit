//! MCPServerFactory — constructs and configures MCP server instances.
//!
//! Responsible for building tools from registry descriptors, registering
//! handlers, and producing a ready-to-run MCPServer.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::Value;

use crate::schema_projection::artifact_fields;
use apcore::module::ModuleAnnotations;
use apcore::registry::{ModuleDescriptor, Registry};
use apcore::{ArtifactRef, SchemaValidator};

use crate::mcp::adapters::annotations::{AnnotationMapper, McpAnnotations};
use crate::mcp::artifacts::{MCPArtifactStore, ARTIFACT_URI_PREFIX};
use crate::mcp::auth::middleware::AUTH_IDENTITY;
use crate::mcp::server::async_task_bridge::{AsyncTaskBridge, META_TOOL_PREVIEW};
use crate::mcp::server::router::ExecutionRouter;
use crate::mcp::server::server::{FactoryError, MCPServer, MCPServerConfig};
use crate::mcp::server::types::{
    CallToolResult, InitializationOptions, ReadResourceContents, Resource, ResourceLink,
    ResourceTemplate, ResourcesCapability, ServerCapabilities, TextContent, Tool, ToolAnnotations,
    ToolsCapability,
};

fn attach_artifact_links(
    store: &MCPArtifactStore,
    validator: &SchemaValidator,
    result: &mut CallToolResult,
    schema: Option<&Value>,
) {
    if result.is_error {
        return;
    }
    let (Some(values), Some(schema)) = (result.structured_content.as_ref(), schema) else {
        return;
    };
    let _ = AUTH_IDENTITY.try_with(|identity| {
        let mut emitted = HashSet::new();
        for (name, definition) in artifact_fields(schema, "x-mcp-artifact") {
            let value = &values[name];
            let reference = match definition {
                Some(field) if validator.validate(value, field).valid => {
                    let Ok(reference) = serde_json::from_value::<ArtifactRef>(value.clone()) else {
                        continue;
                    };
                    Some(reference)
                }
                Some(_) => continue,
                None => None,
            };
            let Some(key) = reference
                .as_ref()
                .map(|r| r.id.as_str())
                .or_else(|| value.as_str())
            else {
                continue;
            };
            if emitted.contains(key) {
                continue;
            }
            let uri = format!("{ARTIFACT_URI_PREFIX}{key}");
            if let Some(artifact) = store.read_uri(&uri, identity.as_ref()) {
                if reference.as_ref().is_some_and(|reference| {
                    reference.media_type != artifact.mime_type
                        || u64::try_from(artifact.bytes.len()) != Ok(reference.size_bytes)
                }) {
                    continue;
                }
                emitted.insert(key.to_owned());
                result.resource_links.push(ResourceLink {
                    uri,
                    name: artifact.name.clone(),
                    mime_type: artifact.mime_type.clone(),
                    size: artifact.bytes.len(),
                });
            }
        }
    });
}

fn read_artifact_resource(
    store: &MCPArtifactStore,
    uri: String,
) -> Result<Vec<ReadResourceContents>, FactoryError> {
    let artifact = AUTH_IDENTITY
        .try_with(|identity| store.read_uri(&uri, identity.as_ref()))
        .ok()
        .flatten()
        .ok_or_else(|| FactoryError::ResourceNotFound("artifact".to_owned()))?;
    Ok(vec![ReadResourceContents {
        content: STANDARD.encode(&artifact.bytes),
        mime_type: artifact.mime_type.clone(),
        artifact_uri: Some(uri),
    }])
}

/// Summarize a full apcore `PipelineTrace` JSON into the MCP `_meta.trace`
/// shape: `{ step_count, steps: [{ name, duration_ms, skip_reason? }] }`.
fn summarize_trace(trace: &Value) -> Value {
    let steps = trace.get("steps").and_then(|v| v.as_array());
    let step_summaries: Vec<Value> = steps
        .map(|arr| {
            arr.iter()
                .map(|step| {
                    let mut obj = serde_json::Map::new();
                    if let Some(n) = step.get("name").and_then(|v| v.as_str()) {
                        obj.insert("name".into(), Value::String(n.to_string()));
                    }
                    if let Some(d) = step.get("duration_ms") {
                        obj.insert("duration_ms".into(), d.clone());
                    }
                    if let Some(r) = step.get("skip_reason").cloned() {
                        if !r.is_null() {
                            obj.insert("skip_reason".into(), r);
                        }
                    }
                    Value::Object(obj)
                })
                .collect()
        })
        .unwrap_or_default();
    serde_json::json!({
        "step_count": step_summaries.len(),
        "steps": step_summaries,
    })
}

/// AI intent metadata keys extracted from module metadata and appended
/// to tool descriptions for agent visibility.
const AI_INTENT_KEYS: &[&str] = &[
    "x-when-to-use",
    "x-when-not-to-use",
    "x-common-mistakes",
    "x-workflow-hints",
];

/// Enrich a base description with AI intent metadata.
///
/// For each recognized intent key present in `metadata` with a non-empty value,
/// a formatted line is appended. The label is derived by stripping the `x-` prefix,
/// replacing hyphens with spaces, and title-casing each word.
///
/// Returns the original description unchanged if metadata is `None`, empty,
/// or contains no recognized intent keys with non-empty values.
pub fn enrich_description(base: &str, metadata: Option<&HashMap<String, String>>) -> String {
    let metadata = match metadata {
        Some(m) if !m.is_empty() => m,
        _ => return base.to_string(),
    };

    let mut intent_parts: Vec<String> = Vec::new();
    for &key in AI_INTENT_KEYS {
        if let Some(val) = metadata.get(key) {
            if !val.is_empty() {
                let label = format_intent_label(key);
                intent_parts.push(format!("{}: {}", label, val));
            }
        }
    }

    if intent_parts.is_empty() {
        base.to_string()
    } else {
        format!("{}\n\n{}", base, intent_parts.join("\n"))
    }
}

/// Convert an intent key like `x-when-to-use` to a label like `When To Use`.
fn format_intent_label(key: &str) -> String {
    key.strip_prefix("x-")
        .unwrap_or(key)
        .split('-')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                None => String::new(),
                Some(c) => {
                    let upper: String = c.to_uppercase().collect();
                    format!("{}{}", upper, chars.collect::<String>())
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether `module_id` is projected as an MCP resource rather than a tool.
///
/// These modules answer a GET-shaped question with no side effects — the
/// MCP `resources/*` primitive, not `tools/*`, is the correct fit
/// (apstack/apcore-mcp#15(a)). [`MCPServerFactory::build_tools`] uses
/// this to exclude them from the tool list; [`MCPServerFactory::
/// register_resource_handlers`] builds resources / resource templates from
/// the same canonical ids. `system.control.*` (the mutating management
/// modules) is unaffected and stays a tool.
///
/// Matches the six canonical ids exactly rather than the three family
/// prefixes (`system.health.`, `system.usage.`, `system.manifest.`) that
/// PROTOCOL_SPEC §6.6.2 classifies by. The two agree for every registry
/// `register_sys_modules` produces, and differ only for a read-only
/// `system.*` id this adapter has no resource for — a seventh module added
/// by a future apcore, or one a host registered through `register_internal`
/// itself. A prefix match would drop such a module from `tools/list` while
/// `register_resource_handlers` gave it no resource either, so it would
/// vanish from both discovery surfaces at once. Keeping it a tool is the
/// safer failure: visible and callable, merely classified as a tool until
/// this adapter learns its resource shape. Discovery is all that is at stake
/// — `tools/call` dispatches by id and never consulted this list.
pub fn is_readonly_system_resource_module_id(module_id: &str) -> bool {
    SYSTEM_RESOURCE_MODULES
        .iter()
        .chain(SYSTEM_RESOURCE_TEMPLATE_MODULES.iter())
        .any(|(canonical_id, ..)| *canonical_id == module_id)
}

/// The `org.apstack/management` MCP initialization extension id
/// (apstack/apcore-mcp#16). Broadcast in `initialize`'s
/// `capabilities.extensions` when at least one management surface
/// (health / usage / manifest / control) is registered.
pub const MANAGEMENT_EXTENSION_ID: &str = "org.apstack/management";
const APPROVAL_PREFLIGHT_EXTENSION_ID: &str = "org.apstack/approval-preflight";

/// The apcore PROTOCOL_SPEC version this bridge's `system.*` surface
/// implements, reported in the `org.apstack/management` extension.
/// Bump this alongside the apcore dependency when the sys_modules surface
/// (module ids, schemas, or governance semantics) is re-vetted against a
/// newer spec — it is a manual, deliberate value, not derived at build time.
pub const MANAGEMENT_EXTENSION_PROTOCOL_VERSION: &str = "1.30.0";

/// Which apcore management surfaces (apstack/apcore-mcp#16) this
/// server instance actually exposes. Drives the `org.apstack/
/// management` initialize extension: only the `true` flags are named in
/// `surfaces`, and the extension is omitted entirely when all four are
/// `false`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ManagementCapabilities {
    /// `system.health.*` modules are registered.
    pub health: bool,
    /// `system.usage.*` modules are registered.
    pub usage: bool,
    /// `system.manifest.*` modules are registered.
    pub manifest: bool,
    /// `system.control.*` modules are registered.
    pub control: bool,
}

impl ManagementCapabilities {
    /// `true` if any surface is exposed.
    pub fn any(&self) -> bool {
        self.health || self.usage || self.manifest || self.control
    }

    /// The `surfaces` array for the extension payload — only the `true`
    /// flags, in a fixed, stable order.
    fn surfaces(&self) -> Vec<&'static str> {
        let mut surfaces = Vec::with_capacity(4);
        if self.health {
            surfaces.push("health");
        }
        if self.usage {
            surfaces.push("usage");
        }
        if self.manifest {
            surfaces.push("manifest");
        }
        if self.control {
            surfaces.push("control");
        }
        surfaces
    }

    /// Build the value of `capabilities.extensions` for `initialize`, or
    /// `None` when no surface is exposed (in which case the `extensions` key
    /// is omitted entirely rather than advertised empty).
    pub fn to_extensions_value(self) -> Option<Value> {
        if !self.any() {
            return None;
        }
        Some(serde_json::json!({
            MANAGEMENT_EXTENSION_ID: {
                "surfaces": self.surfaces(),
                "protocolVersion": MANAGEMENT_EXTENSION_PROTOCOL_VERSION,
            }
        }))
    }
}

/// The three read-only `system.*` modules with no required parameters,
/// registered as static `apcore://` resources: `(module_id, uri, display
/// name)`.
const SYSTEM_RESOURCE_MODULES: &[(&str, &str, &str)] = &[
    (
        "system.health.summary",
        "apcore://system.health.summary",
        "system.health.summary",
    ),
    (
        "system.usage.summary",
        "apcore://system.usage.summary",
        "system.usage.summary (optional ?period= query)",
    ),
    (
        "system.manifest.full",
        "apcore://system.manifest.full",
        "system.manifest.full",
    ),
];

/// The three read-only `system.*` modules that require a `module_id`
/// argument, registered as `apcore://` resource templates: `(module_id,
/// uri_template, display name)`.
///
/// `system.usage.module`'s template carries the RFC 6570 form-style query
/// expansion `{?period}` -- apstack/apcore-mcp#15's URI-convention
/// table declares it as `apcore://system.usage.module/{module_id}{?period}`,
/// and apcore-mcp-typescript's `systemResourceUriTemplate()` emits the same
/// suffix. The other two templates take no query parameter.
const SYSTEM_RESOURCE_TEMPLATE_MODULES: &[(&str, &str, &str)] = &[
    (
        "system.health.module",
        "apcore://system.health.module/{module_id}",
        "system.health.module",
    ),
    (
        "system.usage.module",
        "apcore://system.usage.module/{module_id}{?period}",
        "system.usage.module (optional ?period= query)",
    ),
    (
        "system.manifest.module",
        "apcore://system.manifest.module/{module_id}",
        "system.manifest.module",
    ),
];

/// Read one of the six read-only `system.*` resources exposed by
/// [`MCPServerFactory::register_resource_handlers`].
///
/// `rest` is the part of the URI after the `apcore://` scheme, e.g.
/// `"system.health.summary"` or `"system.usage.module/files.read?period=1d"`.
/// Dispatches through `router.handle_call` — the same path a `tools/call`
/// takes — so ACL, approval, and redaction all apply exactly as they do for
/// `system.control.*`. [apstack/apcore-mcp#15(a)]
async fn read_system_resource(
    router: &ExecutionRouter,
    available: &std::collections::HashSet<&'static str>,
    uri: &str,
) -> Result<Vec<ReadResourceContents>, FactoryError> {
    let (module_id, arguments) = system_resource_arguments(available, uri)
        .ok_or_else(|| FactoryError::ResourceNotFound(uri.to_string()))?;
    call_router_as_resource(router, module_id, arguments, uri).await
}

fn system_resource_arguments(
    available: &std::collections::HashSet<&'static str>,
    uri: &str,
) -> Option<(&'static str, Value)> {
    let rest = uri.strip_prefix("apcore://").unwrap_or(uri);
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };
    let period = query.and_then(|q| {
        q.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            (k == "period").then(|| v.to_string())
        })
    });

    // Static summary/full resources: the path IS the module id.
    if let Some((module_id, ..)) = SYSTEM_RESOURCE_MODULES
        .iter()
        .find(|(module_id, ..)| *module_id == path)
    {
        if !available.contains(module_id) {
            return None;
        }
        let mut args = serde_json::Map::new();
        if *module_id == "system.usage.summary" {
            if let Some(period) = period {
                args.insert("period".to_string(), Value::String(period));
            }
        }
        return Some((module_id, Value::Object(args)));
    }

    // Templated `.module` resources: the path is `"{module_id}/{module_id}"`.
    for (template_module_id, ..) in SYSTEM_RESOURCE_TEMPLATE_MODULES {
        let Some(target_module_id) = path.strip_prefix(&format!("{template_module_id}/")) else {
            continue;
        };
        if target_module_id.is_empty() || !available.contains(template_module_id) {
            return None;
        }
        let mut args = serde_json::Map::new();
        args.insert(
            "module_id".to_string(),
            Value::String(target_module_id.to_string()),
        );
        if *template_module_id == "system.usage.module" {
            if let Some(period) = period {
                args.insert("period".to_string(), Value::String(period));
            }
        }
        return Some((template_module_id, Value::Object(args)));
    }

    None
}

/// Invoke `module_id` through `router.handle_call` and adapt the result into
/// `resources/read`'s `contents` shape. `handle_call` is the same entry
/// point `tools/call` uses, so an ACL denial or a required-approval gate
/// applies identically to a resource read.
async fn call_router_as_resource(
    router: &ExecutionRouter,
    module_id: &str,
    arguments: Value,
    uri: &str,
) -> Result<Vec<ReadResourceContents>, FactoryError> {
    let (content_items, is_error, _trace_id) =
        router.handle_call(module_id, &arguments, None).await;
    let text = content_items
        .iter()
        .filter(|item| item.content_type == "text")
        .filter_map(|item| item.data.as_str())
        .collect::<Vec<_>>()
        .join("");
    if is_error {
        return Err(FactoryError::Other(format!("{uri}: {text}")));
    }
    Ok(vec![ReadResourceContents {
        content: text,
        mime_type: "application/json".to_string(),
        artifact_uri: None,
    }])
}

/// Metadata flags derived from module annotations for inclusion in
/// the MCP tool `_meta` object.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolMeta {
    /// Whether the tool requires human approval before execution.
    pub requires_approval: bool,
    /// Whether the tool supports streaming responses.
    pub streaming: bool,
}

/// Factory-level annotation helpers that extend [`AnnotationMapper`]
/// with `_meta` generation for MCP tool definitions.
pub struct ToolAnnotationBuilder;

impl ToolAnnotationBuilder {
    /// Convert module annotations into MCP tool annotations.
    ///
    /// Delegates to [`AnnotationMapper::to_mcp_annotations`].
    pub fn build_annotations(annotations: Option<&ModuleAnnotations>) -> McpAnnotations {
        AnnotationMapper::to_mcp_annotations(annotations)
    }

    /// Check whether the module's annotations indicate streaming support.
    ///
    /// Returns `false` when annotations are `None`.
    pub fn is_streaming(annotations: Option<&ModuleAnnotations>) -> bool {
        match annotations {
            None => false,
            Some(a) => a.streaming,
        }
    }

    /// Build the `_meta` object for an MCP tool definition.
    ///
    /// Includes `requiresApproval` and `streaming` flags derived from
    /// module annotations.
    pub fn build_meta(annotations: Option<&ModuleAnnotations>) -> ToolMeta {
        ToolMeta {
            requires_approval: AnnotationMapper::has_requires_approval(annotations),
            streaming: Self::is_streaming(annotations),
        }
    }

    /// Serialize `_meta` to a JSON value suitable for embedding in
    /// an MCP tool definition.
    pub fn build_meta_value(annotations: Option<&ModuleAnnotations>) -> Value {
        let meta = Self::build_meta(annotations);
        let mut map = serde_json::Map::new();
        if meta.requires_approval {
            map.insert("requiresApproval".to_string(), Value::Bool(true));
        }
        if meta.streaming {
            map.insert("streaming".to_string(), Value::Bool(true));
        }
        Value::Object(map)
    }
}

/// Factory for constructing [`MCPServer`] instances from a registry and executor.
pub struct MCPServerFactory {
    #[allow(dead_code)]
    annotation_mapper: AnnotationMapper,
    /// When `true`, MCP `Tool.description` is rendered as canonical
    /// apcore-toolkit Markdown (title, description, parameters,
    /// returns, behavior table, tags, examples) instead of the plain
    /// one-line description. LLMs select tools primarily from this
    /// string — Markdown packs more decision-relevant signal per
    /// token. apcore-toolkit 0.6+. Display-overlay
    /// `mcp.description` overrides are still honoured first.
    rich_description: bool,
    artifact_store: Option<Arc<MCPArtifactStore>>,
}

impl Default for MCPServerFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl MCPServerFactory {
    /// Create a new factory with default components.
    pub fn new() -> Self {
        Self {
            annotation_mapper: AnnotationMapper,
            rich_description: false,
            artifact_store: None,
        }
    }

    /// Create a factory whose `build_tools` renders `Tool.description`
    /// as apcore-toolkit Markdown. See struct-level field docs for
    /// rationale.
    pub fn with_rich_description(rich_description: bool) -> Self {
        Self {
            annotation_mapper: AnnotationMapper,
            rich_description,
            artifact_store: None,
        }
    }

    pub(crate) fn with_artifact_store(mut self, store: Option<Arc<MCPArtifactStore>>) -> Self {
        self.artifact_store = store;
        self
    }

    /// Whether this factory renders `Tool.description` as Markdown.
    pub fn rich_description(&self) -> bool {
        self.rich_description
    }

    /// Cross-SDK parity no-op for `MCPServerFactory::prepare()`.
    ///
    /// TypeScript's factory uses this to prime the apcore-toolkit Markdown
    /// renderer (the toolkit's import has measurable startup cost in Node).
    /// Rust links apcore-toolkit at build time and renders synchronously, so
    /// no priming is required. Exposed as an `async fn` returning `false`
    /// so cross-SDK application code can call
    /// `MCPServerFactory::prepare().await` at startup without a
    /// language-specific branch. See
    /// `docs/features/mcp-server-factory.md` §"Py/Rust no-op for parity".
    /// [A-002]
    pub async fn prepare() -> bool {
        false
    }

    /// Create a new MCP server instance.
    ///
    /// # Arguments
    /// * `name` - Server name advertised in MCP init. Must be a
    ///   non-empty string of at most 255 characters per the protocol
    ///   spec. [D10-002]
    /// * `version` - Server version string. Bound onto the server's config,
    ///   so [`build_init_options`](Self::build_init_options) reports it
    ///   without the caller passing it a second time. [A-D-FA-4]
    ///
    /// # Errors
    /// Returns [`FactoryError::InvalidName`] when `name` is empty or
    /// longer than 255 characters. Python and TypeScript SDKs raise
    /// the same error from their factory's equivalent entry point.
    pub fn create_server(
        &self,
        name: &str,
        version: &str,
    ) -> Result<MCPServer, crate::mcp::server::server::FactoryError> {
        // [D10-002] Spec contract: non-empty, <= 255 chars.
        //
        // [A-D-FA-3] CHARACTERS, not bytes. `str::len()` counts UTF-8 bytes,
        // so a 100-character CJK name measured 300 and was rejected here while
        // Python (code points) and TypeScript (UTF-16 units) both accepted it.
        let name_len = name.chars().count();
        if name.is_empty() || name_len > 255 {
            return Err(crate::mcp::server::server::FactoryError::InvalidName(
                name_len,
            ));
        }
        Ok(MCPServer::new(MCPServerConfig {
            name: name.to_string(),
            // [A-D-FA-4] Bind the version at construction, as TypeScript's
            // `new Server({ name, version }, ..)` does. Discarding it left
            // `MCPServerConfig::version` at None, so a server built through the
            // factory reported the crate version from `MCPServer::serve` unless
            // the caller happened to pass it again.
            version: Some(version.to_string()),
            ..Default::default()
        }))
    }

    /// Build a single MCP tool definition from a module descriptor.
    ///
    /// Mapping:
    /// - `name_override` (if provided) or `descriptor.name` -> `Tool.name`
    /// - `description` + AI intent metadata from `descriptor.metadata` -> `Tool.description`
    /// - descriptor input schema -> independent MCP input schema copy
    /// - `AnnotationMapper::to_mcp_annotations` -> `Tool.annotations`
    /// - `requires_approval` / `streaming` flags -> `Tool._meta`
    pub fn build_tool(
        &self,
        descriptor: &ModuleDescriptor,
        description: &str,
        name_override: Option<&str>,
    ) -> Result<Tool, Box<dyn std::error::Error>> {
        self.build_tool_with_registry(descriptor, description, name_override, None)
    }

    /// Build a tool while retaining the registry argument for compatibility.
    /// MCP input schemas preserve the descriptor's runtime contract; the
    /// registry's OpenAI strict export is deliberately not used.
    pub fn build_tool_with_registry(
        &self,
        descriptor: &ModuleDescriptor,
        description: &str,
        name_override: Option<&str>,
        _registry: Option<&Registry>,
    ) -> Result<Tool, Box<dyn std::error::Error>> {
        // Reject reserved __apcore_ prefix at the symbol boundary, not just
        // the bulk path. Direct callers (extensions, plugins, tests) would
        // otherwise produce a poisoned Tool that shadows the async-task
        // meta-tools. Python rejects at this same boundary; Rust now does
        // too. [A-D-009]
        if AsyncTaskBridge::is_reserved_id(&descriptor.module_id) {
            return Err(Box::new(
                crate::mcp::server::server::FactoryError::ReservedPrefix(
                    descriptor.module_id.clone(),
                ),
            ));
        }

        crate::exact_probe::check_descriptor(descriptor)?;
        // Preserve optionality, defaults, explicit nullability, references and
        // free-form objects. Only the MCP-required object root is normalized.
        let mut input_schema = descriptor.input_schema.clone();
        if input_schema.is_null() || input_schema.as_object().is_some_and(|map| map.is_empty()) {
            input_schema = serde_json::json!({"properties": {}});
        }
        let allows_object = match input_schema.get("type") {
            None => true,
            Some(Value::String(kind)) => kind == "object",
            Some(Value::Array(types)) => {
                types.iter().any(|kind| kind.as_str() == Some("object"))
                    && types.iter().all(|kind| {
                        kind.as_str().is_some_and(|kind| {
                            matches!(
                                kind,
                                "object"
                                    | "array"
                                    | "string"
                                    | "number"
                                    | "integer"
                                    | "boolean"
                                    | "null"
                            )
                        })
                    })
                    && types
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<std::collections::HashSet<_>>()
                        .len()
                        == types.len()
            }
            _ => false,
        };
        if !allows_object {
            return Err("MCP input schema must allow an object root".into());
        }
        input_schema
            .as_object_mut()
            .ok_or("MCP input schema must be an object")?
            .insert("type".into(), Value::String("object".into()));

        // Map annotations
        let mcp_ann = AnnotationMapper::to_mcp_annotations(descriptor.annotations.as_ref());
        let annotations = Some(ToolAnnotations {
            title: mcp_ann.title,
            read_only_hint: Some(mcp_ann.read_only_hint),
            destructive_hint: Some(mcp_ann.destructive_hint),
            idempotent_hint: Some(mcp_ann.idempotent_hint),
            open_world_hint: Some(mcp_ann.open_world_hint),
        });

        // Build _meta
        let meta_value = ToolAnnotationBuilder::build_meta_value(descriptor.annotations.as_ref());
        let meta = if meta_value.as_object().is_none_or(|m| m.is_empty()) {
            None
        } else {
            Some(meta_value)
        };

        // Extract AI intent metadata from descriptor.metadata as string map
        let intent_metadata: HashMap<String, String> = descriptor
            .metadata
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
            .collect();
        let intent_ref = if intent_metadata.is_empty() {
            None
        } else {
            Some(&intent_metadata)
        };

        // Enrich description with AI intent metadata
        let enriched_description = enrich_description(description, intent_ref);

        // Use name_override if provided, otherwise fall back to module_id
        let tool_name = match name_override {
            Some(name) => name.to_string(),
            None => descriptor.module_id.clone(),
        };

        Ok(Tool {
            output_schema: (descriptor.output_schema["type"] == "object"
                && !AsyncTaskBridge::is_async_module_descriptor(descriptor))
            .then(|| descriptor.output_schema.clone()),
            name: tool_name,
            description: enriched_description,
            input_schema,
            annotations,
            meta,
        })
    }

    // ---- Task: build_tools ----

    /// Build MCP tool definitions for all modules in the registry.
    ///
    /// Delegates filtering to `Registry::list(tags, prefix)`, then builds
    /// a tool for each module that has a definition. Modules without
    /// definitions or that fail `build_tool()` are logged and skipped.
    ///
    /// Display overlays are resolved from `descriptor.metadata["display"]["mcp"]`:
    /// - `alias`: overrides the tool name
    /// - `description`: overrides the descriptor description
    /// - `guidance`: appended as "\n\nGuidance: {text}" to the description
    pub fn build_tools(
        &self,
        registry: &Registry,
        tags: Option<&[&str]>,
        prefix: Option<&str>,
    ) -> Result<Vec<Tool>, crate::mcp::server::server::FactoryError> {
        self.build_tools_with_ids(registry, tags, prefix)
            .map(|tools| tools.into_iter().map(|(_, tool)| tool).collect())
    }

    pub(crate) fn build_tools_with_ids(
        &self,
        registry: &Registry,
        tags: Option<&[&str]>,
        prefix: Option<&str>,
    ) -> Result<Vec<(String, Tool)>, FactoryError> {
        let module_ids = registry.list(tags, prefix, None);
        let mut tools = Vec::new();

        for module_id in module_ids {
            // Read-only system.* modules (health/usage/manifest) are exposed
            // as MCP resources, not tools (apstack/apcore-mcp#15(a)).
            // `system.control.*` is unaffected — it stays a tool.
            if is_readonly_system_resource_module_id(&module_id) {
                continue;
            }
            // Reject module ids that collide with the reserved async-task
            // meta-tool namespace (`__apcore_` prefix). These names are
            // owned by the AsyncTaskBridge; user modules must not shadow
            // them. Hard-fail to match Python (raises) and TypeScript
            // (throws). [A-D-010]
            if AsyncTaskBridge::is_reserved_id(&module_id) {
                return Err(crate::mcp::server::server::FactoryError::ReservedPrefix(
                    module_id,
                ));
            }
            // apcore 0.22.0: get_definition() returns
            // Result<Option<ModuleDescriptor>, ModuleError>; a missing
            // descriptor or a lookup error both mean "skip this module".
            let descriptor = match registry.get_definition(&module_id) {
                Ok(Some(d)) => d,
                Ok(None) | Err(_) => {
                    tracing::warn!("Skipped module {}: no definition found", module_id);
                    continue;
                }
            };

            match self.build_registered_tool(&descriptor) {
                Ok(tool) => tools.push((module_id, tool)),
                Err(e) => {
                    // Reserved-prefix is fatal (matched at the loop top with
                    // an early return). Other build_tool errors are
                    // per-module config glitches — log and skip per spec
                    // "robust building" rule.
                    if let Some(fe) = e.downcast_ref::<crate::mcp::server::server::FactoryError>() {
                        if matches!(
                            fe,
                            crate::mcp::server::server::FactoryError::ReservedPrefix(_)
                        ) {
                            return Err(crate::mcp::server::server::FactoryError::ReservedPrefix(
                                module_id,
                            ));
                        }
                    }
                    tracing::warn!("Failed to build tool for {}: {}", module_id, e);
                    continue;
                }
            }
        }

        Ok(tools)
    }

    fn build_registered_tool(
        &self,
        descriptor: &ModuleDescriptor,
    ) -> Result<Tool, Box<dyn std::error::Error>> {
        // apcore 0.27 changed `Registry::describe` in two ways: it became
        // fallible, and it now returns the full generated markdown
        // envelope (heading, tags, parameter table) rather than the
        // module's one-line summary. This slot is the NON-rich fallback of
        // the chain below, so adopting the new text would make
        // `rich_description: false` emit a rich document and collapse the
        // flag. `descriptor.description` is the exact value 0.26's
        // `describe()` returned for a registered module
        // (`module.description()`), so reading it preserves that text.
        let base_description = descriptor.description.clone();

        // Resolve display overlay. apcore 0.19.0 introduced a top-level
        // `ModuleDescriptor.display` field; when present, it takes
        // precedence over `metadata["display"]` (kept for backwards
        // compatibility with configs that embedded the overlay in metadata).
        let mcp_display = descriptor
            .display
            .as_ref()
            .or_else(|| descriptor.metadata.get("display"))
            .and_then(|v| v.get("mcp"));

        let name_override = mcp_display
            .and_then(|d| d.get("alias"))
            .and_then(|v| v.as_str());

        // Resolution chain for the LLM-facing description:
        //   1. Operator-typed `display.mcp.description` (hard override).
        //   2. apcore-toolkit `format_module(Markdown)` when
        //      `rich_description` is on — gives the LLM a structured
        //      tool description (parameters, returns, behavior table,
        //      tags, examples) instead of a one-line summary.
        //   3. Fallback to the plain `registry.describe()` text.
        let description = match mcp_display
            .and_then(|d| d.get("description"))
            .and_then(|v| v.as_str())
        {
            Some(desc) => desc.to_string(),
            // [A-D-MD-3] None from the helper means the render failed;
            // fall back to the plain describe() text.
            #[cfg(feature = "toolkit")]
            None if self.rich_description => {
                crate::mcp::markdown::render_module_markdown(descriptor, true)
                    .unwrap_or(base_description)
            }
            None => base_description,
        };

        let description = match mcp_display
            .and_then(|d| d.get("guidance"))
            .and_then(|v| v.as_str())
        {
            Some(guidance) => format!("{}\n\nGuidance: {}", description, guidance),
            None => description,
        };

        self.build_tool(descriptor, &description, name_override)
    }

    pub(crate) fn register_governed_tools(
        &self,
        server: &mut MCPServer,
        router: Arc<ExecutionRouter>,
        tools: &[Tool],
        module_ids: Vec<String>,
    ) {
        let factory = Self::with_rich_description(self.rich_description);
        let meta_tools = tools
            .iter()
            .filter(|tool| AsyncTaskBridge::is_reserved_id(&tool.name))
            .cloned()
            .collect::<Vec<_>>();
        let fallback = server.list_tools_handler.clone();
        server.list_tools_handler = Some(Arc::new(move || {
            let Some(discovery) = router.core_discovery() else {
                return fallback.as_ref().map_or_else(Vec::new, |handler| handler());
            };
            let mut tools = module_ids
                .iter()
                .filter_map(|id| discovery.descriptor(id))
                .filter_map(|descriptor| factory.build_registered_tool(&descriptor).ok())
                .filter(|tool| !AsyncTaskBridge::is_reserved_id(&tool.name))
                .collect::<Vec<_>>();
            tools.extend(meta_tools.iter().cloned());
            tools
        }));
    }

    // ---- Task: register_handlers ----

    /// Register `list_tools` and `call_tool` handlers on the server.
    ///
    /// The `list_tools` handler returns a clone of the provided tools list.
    /// The `call_tool` handler delegates to the router's `handle_call` method,
    /// extracting progress token and identity from the extra context.
    ///
    /// The legacy transport and the `rmcp` adapter share these handlers.
    pub fn register_handlers(
        &self,
        server: &mut MCPServer,
        tools: Vec<Tool>,
        router: Arc<ExecutionRouter>,
    ) {
        server.approval_preview = router.async_bridge().is_some()
            && tools.iter().any(|tool| tool.name == META_TOOL_PREVIEW);
        let tools = Arc::new(tools);

        // Share the router's session registry with the transport layer. The
        // transport registers each connection into it; the router resolves a
        // connection back out of it when a tool call needs to elicit. Without
        // this the two halves hold separate empty maps and every lookup misses.
        server.session_registry = Some(router.session_registry());

        // list_tools handler: returns a clone of the tools list
        let tools_clone = Arc::clone(&tools);
        server.list_tools_handler = Some(Arc::new(move || tools_clone.as_ref().clone()));

        // call_tool handler: delegates to the execution router.
        //
        // [D11-012 / A-D-FA-7] Identity propagation: Python+TS auto-extract
        // identity from ContextVar/AsyncLocalStorage inside the handler. Rust
        // resolves it one layer down instead — `ExecutionRouter::resolve_identity`
        // prefers the `extra` map populated by AuthMiddlewareLayer and falls
        // back to the `AUTH_IDENTITY` task-local, which the middleware binds
        // around the whole request. So identity flows even when the transport
        // passes no `extra`, matching the peers' behaviour.
        let output_schemas: HashMap<String, Value> = tools
            .iter()
            .filter_map(|tool| {
                tool.output_schema
                    .clone()
                    .map(|schema| (tool.name.clone(), schema))
            })
            .collect();
        let output_schemas = Arc::new(output_schemas);
        let router_clone = Arc::clone(&router);
        // Keep Core's bounded artifact validator cache for this handler's lifetime.
        let artifacts = self
            .artifact_store
            .clone()
            .map(|store| (store, Arc::new(SchemaValidator::new())));
        server.call_tool_handler = Some(Arc::new(move |name, arguments, extra| {
            let router = Arc::clone(&router_clone);
            let output_schemas = Arc::clone(&output_schemas);
            let artifacts = artifacts.clone();
            Box::pin(async move {
                let structured = extra
                    .as_ref()
                    .is_some_and(|extra| extra["mcpProtocolVersion"] == "2025-06-18")
                    || extra
                        .as_ref()
                        .and_then(|extra| extra["sessionId"].as_str())
                        .and_then(|id| router.session_registry().get(id))
                        .is_some_and(|session| session.supports_structured_results());
                let extra_ref = extra.as_ref();
                let (call, audit) = super::audit_response::capture(
                    super::approval_bridge::capture_pending_approval(
                        router.handle_call_with_output_schema(&name, &arguments, extra_ref),
                    ),
                )
                .await;
                let (((content_items, is_error, trace_id), schema), pending) = call;

                // Extract any pipeline trace item for `_meta.trace`.
                let mut meta_trace: Option<Value> = None;
                let mut text_items: Vec<TextContent> = Vec::new();
                for item in content_items {
                    match item.content_type.as_str() {
                        "text" => text_items.push(TextContent::new(
                            item.data.as_str().unwrap_or_default().to_string(),
                        )),
                        "trace" => {
                            meta_trace = Some(summarize_trace(&item.data));
                        }
                        _ => {}
                    }
                }

                // Build `_meta` with pipeline trace and/or W3C traceparent.
                let mut meta_obj = serde_json::Map::new();
                if let Some(t) = meta_trace {
                    meta_obj.insert("trace".to_string(), t);
                }
                let mut apcore_meta = serde_json::Map::new();
                if let Some(approval) =
                    pending.filter(|_| is_error && router.supports_scoped_approval())
                {
                    apcore_meta.insert("approval".into(), approval);
                }
                if let Some(audit) = audit {
                    audit.write(&mut apcore_meta);
                }
                if !apcore_meta.is_empty() {
                    meta_obj.insert("apcore".into(), Value::Object(apcore_meta));
                }
                if let Some(tid) = trace_id.as_deref() {
                    // Synthesize a W3C traceparent from the context trace_id.
                    // Strip dashes to produce 32 lowercase hex chars; generate
                    // a random 8-byte parent span. Matches apcore
                    // `TraceContext::inject`.
                    let trace_hex = tid.replace('-', "");
                    if trace_hex.len() == 32
                        && trace_hex
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    {
                        let parent = uuid::Uuid::new_v4().simple().to_string()[..16].to_string();
                        let tp = format!("00-{trace_hex}-{parent}-01");
                        meta_obj.insert("traceparent".to_string(), Value::String(tp));
                    }
                }
                let meta = if meta_obj.is_empty() {
                    None
                } else {
                    Some(Value::Object(meta_obj))
                };
                let result = CallToolResult {
                    structured_content: None,
                    content: text_items,
                    resource_links: Vec::new(),
                    is_error,
                    meta,
                };
                if structured {
                    let schema = schema.select(output_schemas.get(&name));
                    let mut result = result.with_structured_content(schema);
                    if let Some((store, validator)) = artifacts {
                        attach_artifact_links(&store, &validator, &mut result, schema);
                    }
                    result
                } else {
                    result
                }
            })
        }));
    }

    /// Register the four `__apcore_task_*` meta-tools so they appear in
    /// `tools/list` responses alongside user modules. Callers must also
    /// install the `AsyncTaskBridge` on the router via
    /// [`ExecutionRouter::with_async_bridge`].
    pub fn append_meta_tools(tools: &mut Vec<Tool>) {
        tools.extend(AsyncTaskBridge::build_meta_tools());
    }

    /// Append the `__apcore_approval_check` meta-tool so it appears in
    /// `tools/list` responses. Only called when an approval handler is
    /// configured (Phase B async approvals). Callers must also install the
    /// [`ApprovalBridge`](crate::mcp::server::approval_bridge::ApprovalBridge) on
    /// the router via
    /// [`ExecutionRouter::with_approval_bridge`](crate::mcp::server::router::ExecutionRouter::with_approval_bridge).
    pub fn append_approval_meta_tools(tools: &mut Vec<Tool>) {
        tools.extend(crate::mcp::server::approval_bridge::ApprovalBridge::build_meta_tools());
    }

    // ---- Task: register_resources ----

    /// Register `list_resources` and `read_resource` handlers for modules
    /// with documentation.
    ///
    /// Iterates over the registry and exposes each module's
    /// `descriptor.documentation` field (long-form text) as a
    /// `docs://{module_id}` resource. Modules with no `documentation` get no
    /// resource — Python (factory.py:447) and TypeScript (factory.ts:358) both
    /// gate on that field alone. [A-D-FA-8, closes A-D-013]
    ///
    /// Resource handlers share the same transports as
    /// [`register_handlers`](Self::register_handlers).
    ///
    /// Also registers the three read-only `system.*` module families as MCP
    /// resources (apstack/apcore-mcp#15(a), apstack/
    /// apcore-mcp-rust#6): `system.health.summary`, `system.usage.summary`
    /// and `system.manifest.full` as static `apcore://` resources, and
    /// `system.health.module`, `system.usage.module` and
    /// `system.manifest.module` — which require a `module_id` argument — as
    /// `apcore://` resource *templates*. Only registered when the
    /// corresponding module id is actually present in `registry`; no
    /// separate opt-in flag. A read of any of these goes through `router`'s
    /// `handle_call` — the same ACL / approval / redaction path a `tools/
    /// call` gets — never a direct registry or module invocation.
    pub fn register_resource_handlers(
        &self,
        server: &mut MCPServer,
        registry: &Registry,
        router: Arc<ExecutionRouter>,
    ) {
        // Build docs map: module_id -> documentation.
        //
        // [A-D-FA-8] No `description` fallback. It gave every module with any
        // non-empty description a `docs://{id}` entry, so for the same registry
        // `resources/list` returned more entries on Rust and `resources/read`
        // of `docs://foo` succeeded here while the peers raise
        // "Resource not found".
        let mut docs_map: HashMap<String, String> = HashMap::new();
        for module_id in registry.list(None, None, None) {
            if let Ok(Some(descriptor)) = registry.get_definition(&module_id) {
                if let Some(doc_text) = descriptor.documentation.filter(|s| !s.is_empty()) {
                    docs_map.insert(module_id.to_string(), doc_text);
                }
            }
        }

        let docs = Arc::new(docs_map);

        // Which of the six read-only system.* module ids this registry
        // actually has. Drives both which resources/templates are
        // advertised and which reads are accepted at read time — a caller
        // cannot read `apcore://system.control.update_config` (not in this
        // set at all) or a summary resource whose module was never
        // registered.
        let available: std::collections::HashSet<&'static str> = SYSTEM_RESOURCE_MODULES
            .iter()
            .chain(SYSTEM_RESOURCE_TEMPLATE_MODULES.iter())
            .map(|(id, ..)| *id)
            .filter(|id| registry.has(id))
            .collect();
        let available = Arc::new(available);

        let docs_for_access = Arc::clone(&docs);
        let available_for_access = Arc::clone(&available);
        let router_for_access = Arc::clone(&router);
        let artifacts_for_access = self.artifact_store.clone();
        server.resource_access = Some(Arc::new(move |uri| {
            if uri.starts_with(ARTIFACT_URI_PREFIX) {
                return artifacts_for_access.as_ref().is_some_and(|store| {
                    AUTH_IDENTITY
                        .try_with(|identity| store.read_uri(uri, identity.as_ref()).is_some())
                        .unwrap_or(false)
                });
            }
            let discovery = router_for_access.core_discovery();
            if let Some(module_id) = uri.strip_prefix("docs://") {
                return docs_for_access.contains_key(module_id)
                    && discovery.is_none_or(|view| view.documentation(module_id).is_some());
            }
            uri.starts_with("apcore://")
                && system_resource_arguments(&available_for_access, uri).is_some_and(|(id, _)| {
                    discovery.is_none_or(|view| view.descriptor(id).is_some())
                })
        }));

        // list_resources handler
        let docs_for_list = Arc::clone(&docs);
        let available_for_list = Arc::clone(&available);
        let router_for_list = Arc::clone(&router);
        server.list_resources_handler = Some(Arc::new(move || {
            let ids = match router_for_list.core_discovery() {
                Some(discovery) => docs_for_list
                    .keys()
                    .filter(|id| discovery.documentation(id).is_some())
                    .cloned()
                    .collect(),
                None => docs_for_list.keys().cloned().collect::<Vec<_>>(),
            };
            let mut resources: Vec<Resource> = ids
                .into_iter()
                .map(|module_id| Resource {
                    uri: format!("docs://{}", module_id),
                    name: format!("{} documentation", module_id),
                    mime_type: "text/plain".to_string(),
                })
                .collect();
            for (module_id, uri, name) in SYSTEM_RESOURCE_MODULES {
                if available_for_list.contains(module_id) {
                    resources.push(Resource {
                        uri: (*uri).to_string(),
                        name: (*name).to_string(),
                        mime_type: "application/json".to_string(),
                    });
                }
            }
            resources
        }));

        // list_resource_templates handler
        let available_for_templates = Arc::clone(&available);
        server.list_resource_templates_handler = Some(Arc::new(move || {
            SYSTEM_RESOURCE_TEMPLATE_MODULES
                .iter()
                .filter(|(module_id, ..)| available_for_templates.contains(module_id))
                .map(|(_, uri_template, name)| ResourceTemplate {
                    uri_template: (*uri_template).to_string(),
                    name: (*name).to_string(),
                    mime_type: "application/json".to_string(),
                })
                .collect()
        }));

        // read_resource handler
        let docs_for_read = Arc::clone(&docs);
        let artifact_store = self.artifact_store.clone();
        server.read_resource_handler = Some(Arc::new(move |uri: String| {
            let docs = Arc::clone(&docs_for_read);
            let router = Arc::clone(&router);
            let available = Arc::clone(&available);
            let artifact_store = artifact_store.clone();
            Box::pin(async move {
                if uri.starts_with(ARTIFACT_URI_PREFIX) {
                    if let Some(store) = artifact_store.as_deref() {
                        return read_artifact_resource(store, uri);
                    }
                }
                if let Some(module_id) = uri.strip_prefix("docs://") {
                    if !docs.contains_key(module_id) {
                        return Err(FactoryError::ResourceNotFound(uri));
                    }
                    let documentation = match router.core_discovery() {
                        Some(discovery) => discovery.documentation(module_id),
                        None => docs.get(module_id).cloned(),
                    };
                    return match documentation {
                        Some(content) => Ok(vec![ReadResourceContents {
                            content,
                            mime_type: "text/plain".to_string(),
                            artifact_uri: None,
                        }]),
                        None => Err(FactoryError::ResourceNotFound(uri.clone())),
                    };
                }
                if uri.starts_with("apcore://") {
                    return read_system_resource(&router, &available, &uri).await;
                }
                Err(FactoryError::UnsupportedScheme(uri))
            })
        }));
    }

    // ---- Task: init_options ----

    /// Build the MCP initialization options.
    ///
    /// Constructs `InitializationOptions` with server name, version, and
    /// capabilities derived from the registered handlers on the server.
    ///
    /// `management`, when given, broadcasts the `org.apstack/
    /// management` initialize extension (apstack/apcore-mcp#16)
    /// naming which management surfaces (health/usage/manifest/control) this
    /// server exposes. `None` — or `Some` with every flag `false` — omits
    /// the extension entirely; a client that never declares support for it
    /// is unaffected either way; it does not gate access to any resource or
    /// tool.
    pub fn build_init_options(
        &self,
        server: &MCPServer,
        name: &str,
        version: &str,
        management: Option<ManagementCapabilities>,
    ) -> InitializationOptions {
        // [A-D-FA-4] A server built by `create_server` carries its own
        // version; the argument is the fallback for servers constructed
        // directly via `MCPServer::new`, which leaves it None.
        let server_version = server
            .config()
            .version
            .clone()
            .unwrap_or_else(|| version.to_string());

        let tools_cap = if server.has_tool_handlers() {
            Some(ToolsCapability { list_changed: true })
        } else {
            None
        };

        let resources_cap = if server.has_resource_handlers() {
            Some(ResourcesCapability { list_changed: true })
        } else {
            None
        };

        let mut extensions = management.and_then(ManagementCapabilities::to_extensions_value);
        if server.approval_preview {
            extensions.get_or_insert_with(|| serde_json::json!({}))
                [APPROVAL_PREFLIGHT_EXTENSION_ID] =
                serde_json::json!({"toolListApproval": "static", "previewTool": META_TOOL_PREVIEW});
        }

        InitializationOptions {
            server_name: name.to_string(),
            server_version,
            capabilities: ServerCapabilities {
                tools: tools_cap,
                resources: resources_cap,
                extensions,
            },
        }
    }
}

#[cfg(test)]
mod tests;
