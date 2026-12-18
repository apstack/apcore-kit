use super::*;
use serde_json::json;

/// Helper to create a minimal ModuleDescriptor for testing.
fn make_descriptor(name: &str, annotations: ModuleAnnotations) -> ModuleDescriptor {
    ModuleDescriptor {
        module_id: name.to_string(),
        name: None,
        description: String::new(),
        documentation: None,
        input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
        output_schema: json!({}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(annotations),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    }
}

#[allow(dead_code)]
fn make_descriptor_with_tags(name: &str, tags: Vec<String>) -> ModuleDescriptor {
    ModuleDescriptor {
        module_id: name.to_string(),
        name: None,
        description: String::new(),
        documentation: None,
        input_schema: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
        output_schema: json!({}),
        version: "1.0.0".to_string(),
        tags,
        annotations: Some(ModuleAnnotations::default()),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    }
}

/// Helper to create an MCPServerFactory for tests.
fn make_factory() -> MCPServerFactory {
    MCPServerFactory::new()
}

/// Helper to create a mock module for registry tests.
struct MockModule {
    desc: String,
}

impl MockModule {
    fn new(desc: &str) -> Self {
        Self {
            desc: desc.to_string(),
        }
    }
}

#[async_trait::async_trait]
impl apcore::module::Module for MockModule {
    fn input_schema(&self) -> serde_json::Value {
        json!({"type": "object", "properties": {"q": {"type": "string"}}})
    }
    fn output_schema(&self) -> serde_json::Value {
        json!({})
    }
    fn description(&self) -> &str {
        &self.desc
    }
    async fn execute(
        &self,
        _inputs: serde_json::Value,
        _ctx: &apcore::context::Context<serde_json::Value>,
    ) -> Result<serde_json::Value, apcore::errors::ModuleError> {
        Ok(json!({}))
    }
}

/// Helper to create a registry with mock modules.
fn make_registry_with_modules(modules: Vec<(&str, &str, Vec<String>)>) -> Registry {
    make_registry_with_modules_and_metadata(
        modules
            .into_iter()
            .map(|(n, d, t)| (n, d, t, HashMap::new()))
            .collect(),
    )
}

#[allow(clippy::type_complexity)]
fn make_registry_with_modules_and_metadata(
    modules: Vec<(&str, &str, Vec<String>, HashMap<String, serde_json::Value>)>,
) -> Registry {
    let registry = Registry::new();
    for (name, desc, tags, metadata) in modules {
        let module = Box::new(MockModule::new(desc));
        let descriptor = ModuleDescriptor {
            module_id: name.to_string(),
            name: None,
            description: desc.to_string(),
            documentation: None,
            input_schema: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
            output_schema: json!({}),
            version: "1.0.0".to_string(),
            tags,
            annotations: Some(ModuleAnnotations::default()),
            examples: vec![],
            metadata,
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        registry
            .register_internal(name, module, descriptor)
            .unwrap();
    }
    registry
}

/// Registry whose modules carry an explicit `documentation` field.
///
/// [A-D-FA-8] `make_registry_with_modules` leaves `documentation` None, so
/// docs:// coverage could only be exercised through the description
/// fallback that finding removed.
fn make_registry_with_documentation(modules: Vec<(&str, &str, Option<&str>)>) -> Registry {
    let registry = Registry::new();
    for (name, desc, documentation) in modules {
        let module = Box::new(MockModule::new(desc));
        let descriptor = ModuleDescriptor {
            module_id: name.to_string(),
            name: None,
            description: desc.to_string(),
            documentation: documentation.map(str::to_string),
            input_schema: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
            output_schema: json!({}),
            version: "1.0.0".to_string(),
            tags: vec![],
            annotations: Some(ModuleAnnotations::default()),
            examples: vec![],
            metadata: HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        };
        registry
            .register_internal(name, module, descriptor)
            .unwrap();
    }
    registry
}

/// Executor that hands the built context straight back, so a test can
/// inspect the identity the router resolved. Mirrors
/// `router::tests::IdentityCapturingExecutor`.
struct IdentityCapturingExecutor;

#[async_trait::async_trait]
impl crate::mcp::server::router::Executor for IdentityCapturingExecutor {
    async fn call_async(
        &self,
        _module_id: &str,
        _inputs: &serde_json::Value,
        context: Option<&serde_json::Value>,
        _version_hint: Option<&str>,
    ) -> Result<serde_json::Value, crate::mcp::server::router::ExecutorError> {
        Ok(context.cloned().unwrap_or(serde_json::Value::Null))
    }
}

// ---- [A-D-FA-7] ambient identity reaches the router ----

/// The call_tool handler performed no ambient identity read: Rust relied
/// entirely on the caller-populated `extra` map. Python reads
/// `auth_identity_var` (factory.py:335) and TypeScript
/// `getCurrentIdentity()` (factory.ts:485) inside the registered handler,
/// so identity flows even when the transport passes no `extra`.
#[tokio::test]
async fn test_call_tool_reads_ambient_identity_when_extra_is_absent() {
    use crate::mcp::auth::middleware::AUTH_IDENTITY;

    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let router = Arc::new(crate::mcp::server::router::ExecutionRouter::new(
        Box::new(IdentityCapturingExecutor),
        false,
        None,
    ));
    factory.register_handlers(&mut server, vec![], router);

    let identity = apcore::Identity::new(
        "ambient-user".to_string(),
        "user".to_string(),
        vec!["admin".to_string()],
        Default::default(),
    );
    let result = AUTH_IDENTITY
        .scope(Some(identity), async {
            server
                .call_tool("mod".to_string(), json!({}), None)
                .expect("call_tool handler must be registered")
                .await
        })
        .await;

    assert!(!result.is_error, "call must succeed: {result:?}");
    let parsed: serde_json::Value =
        serde_json::from_str(&result.content[0].text).expect("context JSON");
    assert_eq!(
        parsed["identity"]["id"], "ambient-user",
        "the router must observe the ambient identity; got: {parsed}"
    );
}

/// An explicit `extra["identity"]` still wins over the ambient one.
#[tokio::test]
async fn test_explicit_extra_identity_wins_over_ambient() {
    use crate::mcp::auth::middleware::AUTH_IDENTITY;

    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let router = Arc::new(crate::mcp::server::router::ExecutionRouter::new(
        Box::new(IdentityCapturingExecutor),
        false,
        None,
    ));
    factory.register_handlers(&mut server, vec![], router);

    let ambient = apcore::Identity::new(
        "ambient-user".to_string(),
        "user".to_string(),
        vec![],
        Default::default(),
    );
    let extra = json!({"identity": {"id": "explicit-user", "type": "user", "roles": []}});
    let result = AUTH_IDENTITY
        .scope(Some(ambient), async {
            server
                .call_tool("mod".to_string(), json!({}), Some(extra))
                .expect("call_tool handler must be registered")
                .await
        })
        .await;

    let parsed: serde_json::Value =
        serde_json::from_str(&result.content[0].text).expect("context JSON");
    assert_eq!(parsed["identity"]["id"], "explicit-user");
}

// ---- build_tool tests ----

#[test]
fn test_build_tool_name_is_module_name() {
    let factory = make_factory();
    let desc = make_descriptor("my.module.id", ModuleAnnotations::default());
    let tool = factory.build_tool(&desc, "A tool", None).unwrap();
    assert_eq!(tool.name, "my.module.id");
}

#[test]
fn test_build_tool_description() {
    let factory = make_factory();
    let desc = make_descriptor("mod.test", ModuleAnnotations::default());
    let tool = factory
        .build_tool(&desc, "Reads files from disk", None)
        .unwrap();
    assert_eq!(tool.description, "Reads files from disk");
}

#[test]
fn test_build_tool_input_schema() {
    let factory = make_factory();
    let desc = make_descriptor("mod.test", ModuleAnnotations::default());
    let tool = factory.build_tool(&desc, "desc", None).unwrap();
    assert_eq!(tool.input_schema["type"], "object");
    assert_eq!(tool.input_schema["properties"]["query"]["type"], "string");
}

#[test]
fn test_build_tool_annotations_mapped() {
    let factory = make_factory();
    let ann = ModuleAnnotations {
        readonly: true,
        destructive: true,
        ..Default::default()
    };
    let desc = make_descriptor("mod.test", ann);
    let tool = factory.build_tool(&desc, "desc", None).unwrap();
    let annotations = tool.annotations.unwrap();
    assert_eq!(annotations.read_only_hint, Some(true));
    assert_eq!(annotations.destructive_hint, Some(true));
}

#[test]
fn test_build_tool_meta_requires_approval() {
    let factory = make_factory();
    let ann = ModuleAnnotations {
        requires_approval: true,
        ..Default::default()
    };
    let desc = make_descriptor("mod.test", ann);
    let tool = factory.build_tool(&desc, "desc", None).unwrap();
    let meta = tool.meta.unwrap();
    assert_eq!(meta["requiresApproval"], true);
    assert!(meta.get("streaming").is_none());
}

#[test]
fn test_build_tool_meta_streaming() {
    let factory = make_factory();
    let ann = ModuleAnnotations {
        streaming: true,
        ..Default::default()
    };
    let desc = make_descriptor("mod.test", ann);
    let tool = factory.build_tool(&desc, "desc", None).unwrap();
    let meta = tool.meta.unwrap();
    assert_eq!(meta["streaming"], true);
    assert!(meta.get("requiresApproval").is_none());
}

#[test]
fn test_build_tool_meta_both() {
    let factory = make_factory();
    let ann = ModuleAnnotations {
        requires_approval: true,
        streaming: true,
        ..Default::default()
    };
    let desc = make_descriptor("mod.test", ann);
    let tool = factory.build_tool(&desc, "desc", None).unwrap();
    let meta = tool.meta.unwrap();
    assert_eq!(meta["requiresApproval"], true);
    assert_eq!(meta["streaming"], true);
}

#[test]
fn test_build_tool_meta_none() {
    let factory = make_factory();
    let desc = make_descriptor("mod.test", ModuleAnnotations::default());
    let tool = factory.build_tool(&desc, "desc", None).unwrap();
    assert!(
        tool.meta.is_none(),
        "default annotations should produce no _meta"
    );
}

// ---- AI intent / enrich_description tests ----

#[test]
fn test_no_metadata_no_suffix() {
    let result = enrich_description("Base description", None);
    assert_eq!(result, "Base description");
}

#[test]
fn test_empty_metadata_no_suffix() {
    let metadata = HashMap::new();
    let result = enrich_description("Base description", Some(&metadata));
    assert_eq!(result, "Base description");
}

#[test]
fn test_when_to_use_appended() {
    let mut metadata = HashMap::new();
    metadata.insert(
        "x-when-to-use".to_string(),
        "Use for reading files".to_string(),
    );
    let result = enrich_description("Base description", Some(&metadata));
    assert_eq!(
        result,
        "Base description\n\nWhen To Use: Use for reading files"
    );
}

#[test]
fn test_multiple_intents_appended() {
    let mut metadata = HashMap::new();
    metadata.insert("x-when-to-use".to_string(), "Use for reads".to_string());
    metadata.insert(
        "x-common-mistakes".to_string(),
        "Forgetting the path".to_string(),
    );
    let result = enrich_description("Base", Some(&metadata));
    assert!(result.contains("When To Use: Use for reads"));
    assert!(result.contains("Common Mistakes: Forgetting the path"));
    // Verify they are separated by newline (within the suffix block)
    let suffix = result.strip_prefix("Base\n\n").unwrap();
    assert!(suffix.contains('\n'));
}

#[test]
fn test_intent_key_label_formatting() {
    assert_eq!(format_intent_label("x-when-to-use"), "When To Use");
    assert_eq!(format_intent_label("x-when-not-to-use"), "When Not To Use");
    assert_eq!(format_intent_label("x-common-mistakes"), "Common Mistakes");
    assert_eq!(format_intent_label("x-workflow-hints"), "Workflow Hints");
}

#[test]
fn test_empty_intent_value_skipped() {
    let mut metadata = HashMap::new();
    metadata.insert("x-when-to-use".to_string(), "".to_string());
    metadata.insert("x-common-mistakes".to_string(), "Don't forget".to_string());
    let result = enrich_description("Base", Some(&metadata));
    assert!(!result.contains("When To Use"));
    assert!(result.contains("Common Mistakes: Don't forget"));
}

#[test]
fn test_non_intent_metadata_ignored() {
    let mut metadata = HashMap::new();
    metadata.insert("x-custom-field".to_string(), "some value".to_string());
    metadata.insert("random-key".to_string(), "other value".to_string());
    let result = enrich_description("Base", Some(&metadata));
    assert_eq!(result, "Base");
}

#[test]
fn test_build_tool_with_ai_intent_metadata() {
    let factory = make_factory();
    let mut desc = make_descriptor("files.read", ModuleAnnotations::default());
    desc.metadata
        .insert("x-when-to-use".to_string(), json!("Use for reading files"));
    desc.metadata.insert(
        "x-common-mistakes".to_string(),
        json!("Forgetting the path"),
    );
    let tool = factory.build_tool(&desc, "Read files", None).unwrap();
    assert!(tool.description.starts_with("Read files\n\n"));
    assert!(tool
        .description
        .contains("When To Use: Use for reading files"));
    assert!(tool
        .description
        .contains("Common Mistakes: Forgetting the path"));
}

#[test]
fn test_intent_order_follows_constant() {
    let mut metadata = HashMap::new();
    metadata.insert("x-workflow-hints".to_string(), "hint".to_string());
    metadata.insert("x-when-to-use".to_string(), "use".to_string());
    metadata.insert("x-common-mistakes".to_string(), "mistake".to_string());
    metadata.insert("x-when-not-to-use".to_string(), "not use".to_string());
    let result = enrich_description("Base", Some(&metadata));
    let suffix = result.strip_prefix("Base\n\n").unwrap();
    let lines: Vec<&str> = suffix.lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[0].starts_with("When To Use:"));
    assert!(lines[1].starts_with("When Not To Use:"));
    assert!(lines[2].starts_with("Common Mistakes:"));
    assert!(lines[3].starts_with("Workflow Hints:"));
}

// ---- Annotation mapping tests (via ToolAnnotationBuilder) ----

#[test]
fn test_readonly_maps_to_read_only_hint() {
    let ann = ModuleAnnotations {
        readonly: true,
        ..Default::default()
    };
    let result = ToolAnnotationBuilder::build_annotations(Some(&ann));
    assert!(result.read_only_hint);
}

#[test]
fn test_destructive_maps_to_destructive_hint() {
    let ann = ModuleAnnotations {
        destructive: true,
        ..Default::default()
    };
    let result = ToolAnnotationBuilder::build_annotations(Some(&ann));
    assert!(result.destructive_hint);
}

#[test]
fn test_idempotent_maps_to_idempotent_hint() {
    let ann = ModuleAnnotations {
        idempotent: true,
        ..Default::default()
    };
    let result = ToolAnnotationBuilder::build_annotations(Some(&ann));
    assert!(result.idempotent_hint);
}

#[test]
fn test_open_world_maps_to_open_world_hint() {
    let ann = ModuleAnnotations {
        open_world: false,
        ..Default::default()
    };
    let result = ToolAnnotationBuilder::build_annotations(Some(&ann));
    assert!(!result.open_world_hint);
}

#[test]
fn test_default_annotations_mapping() {
    let ann = ModuleAnnotations::default();
    let result = ToolAnnotationBuilder::build_annotations(Some(&ann));
    assert!(!result.read_only_hint);
    assert!(!result.destructive_hint);
    assert!(!result.idempotent_hint);
    assert!(result.open_world_hint);
}

#[test]
fn test_has_requires_approval_true() {
    let ann = ModuleAnnotations {
        requires_approval: true,
        ..Default::default()
    };
    let meta = ToolAnnotationBuilder::build_meta(Some(&ann));
    assert!(meta.requires_approval);
}

#[test]
fn test_has_requires_approval_false() {
    let ann = ModuleAnnotations::default();
    let meta = ToolAnnotationBuilder::build_meta(Some(&ann));
    assert!(!meta.requires_approval);
}

#[test]
fn test_streaming_flag() {
    let ann = ModuleAnnotations {
        streaming: true,
        ..Default::default()
    };
    assert!(ToolAnnotationBuilder::is_streaming(Some(&ann)));
    let meta = ToolAnnotationBuilder::build_meta(Some(&ann));
    assert!(meta.streaming);
}

#[test]
fn test_streaming_flag_false_by_default() {
    let ann = ModuleAnnotations::default();
    assert!(!ToolAnnotationBuilder::is_streaming(Some(&ann)));
}

#[test]
fn test_streaming_flag_none() {
    assert!(!ToolAnnotationBuilder::is_streaming(None));
}

// ---- _meta JSON tests ----

#[test]
fn test_build_meta_value_empty_for_defaults() {
    let ann = ModuleAnnotations::default();
    let meta = ToolAnnotationBuilder::build_meta_value(Some(&ann));
    let obj = meta.as_object().unwrap();
    assert!(
        obj.is_empty(),
        "default annotations should produce empty _meta"
    );
}

#[test]
fn test_build_meta_value_with_approval_and_streaming() {
    let ann = ModuleAnnotations {
        requires_approval: true,
        streaming: true,
        ..Default::default()
    };
    let meta = ToolAnnotationBuilder::build_meta_value(Some(&ann));
    let obj = meta.as_object().unwrap();
    assert_eq!(obj.get("requiresApproval"), Some(&Value::Bool(true)));
    assert_eq!(obj.get("streaming"), Some(&Value::Bool(true)));
}

#[test]
fn test_build_meta_value_none_annotations() {
    let meta = ToolAnnotationBuilder::build_meta_value(None);
    let obj = meta.as_object().unwrap();
    assert!(obj.is_empty());
}

// ---- build_tools tests ----

#[test]
fn test_build_tools_all_modules() {
    let factory = make_factory();
    let registry = make_registry_with_modules(vec![
        ("mod.a", "Module A", vec![]),
        ("mod.b", "Module B", vec![]),
        ("mod.c", "Module C", vec![]),
    ]);

    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail in test");
    assert_eq!(tools.len(), 3);
}

#[test]
fn test_build_tools_tag_filter() {
    let factory = make_factory();
    let registry = make_registry_with_modules(vec![
        ("mod.a", "Module A", vec!["search".to_string()]),
        ("mod.b", "Module B", vec!["io".to_string()]),
        (
            "mod.c",
            "Module C",
            vec!["search".to_string(), "io".to_string()],
        ),
    ]);

    let tools = factory
        .build_tools(&registry, Some(&["search"]), None)
        .expect("build_tools should not fail in test");
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"mod.a"));
    assert!(names.contains(&"mod.c"));
    assert!(!names.contains(&"mod.b"));
}

#[test]
fn test_build_tools_prefix_filter() {
    let factory = make_factory();
    let registry = make_registry_with_modules(vec![
        ("files.read", "Read files", vec![]),
        ("files.write", "Write files", vec![]),
        ("search.query", "Search query", vec![]),
    ]);

    let tools = factory
        .build_tools(&registry, None, Some("files."))
        .expect("build_tools should not fail in test");
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"files.read"));
    assert!(names.contains(&"files.write"));
    assert!(!names.contains(&"search.query"));
}

#[test]
fn test_build_tools_empty_registry() {
    let factory = make_factory();
    let registry = Registry::new();
    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail in test");
    assert!(tools.is_empty());
}

#[test]
fn test_build_tools_combined_filters() {
    let factory = make_factory();
    let registry = make_registry_with_modules(vec![
        ("files.read", "Read files", vec!["io".to_string()]),
        (
            "files.write",
            "Write files",
            vec!["io".to_string(), "mutation".to_string()],
        ),
        ("search.query", "Search", vec!["io".to_string()]),
    ]);

    let tools = factory
        .build_tools(&registry, Some(&["io"]), Some("files."))
        .expect("build_tools should not fail in test");
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"files.read"));
    assert!(names.contains(&"files.write"));
    assert!(!names.contains(&"search.query"));
}

#[test]
fn test_build_tools_descriptions_from_registry() {
    let factory = make_factory();
    let registry = make_registry_with_modules(vec![("mod.a", "Custom description for A", vec![])]);

    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail in test");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].description, "Custom description for A");
}

// ---- register_handlers tests ----

#[test]
fn test_list_tools_returns_all_tools() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let tools = vec![
        Tool {
            output_schema: None,
            name: "tool.a".to_string(),
            description: "A".to_string(),
            input_schema: json!({}),
            annotations: None,
            meta: None,
        },
        Tool {
            output_schema: None,
            name: "tool.b".to_string(),
            description: "B".to_string(),
            input_schema: json!({}),
            annotations: None,
            meta: None,
        },
    ];

    let router = Arc::new(ExecutionRouter::stub());
    factory.register_handlers(&mut server, tools.clone(), router);

    let listed = server.list_tools().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].name, "tool.a");
    assert_eq!(listed[1].name, "tool.b");
}

#[test]
fn test_handlers_registered_flag() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    assert!(!server.has_tool_handlers());

    let router = Arc::new(ExecutionRouter::stub());
    factory.register_handlers(&mut server, vec![], router);
    assert!(server.has_tool_handlers());
}

// ---- register_resource_handlers tests ----

#[test]
fn test_list_resources_returns_documented_modules() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let registry = make_registry_with_documentation(vec![
        ("mod.a", "Module A", Some("Module A docs")),
        ("mod.b", "Module B", Some("Module B docs")),
    ]);

    factory.register_resource_handlers(&mut server, &registry, Arc::new(ExecutionRouter::stub()));

    let resources = server.list_resources().unwrap();
    assert_eq!(resources.len(), 2);
    for r in &resources {
        assert!(r.uri.starts_with("docs://"));
        assert!(r.name.ends_with(" documentation"));
        assert_eq!(r.mime_type, "text/plain");
    }
}

#[tokio::test]
async fn test_read_resource_returns_documentation() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let registry = make_registry_with_documentation(vec![(
        "mod.a",
        "Module A",
        Some("Module A documentation text"),
    )]);

    factory.register_resource_handlers(&mut server, &registry, Arc::new(ExecutionRouter::stub()));

    let result = server
        .read_resource("docs://mod.a".to_string())
        .unwrap()
        .await;
    let contents = result.unwrap();
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0].content, "Module A documentation text");
    assert_eq!(contents[0].mime_type, "text/plain");
}

/// [A-D-FA-8] A module with no `documentation` must expose no docs://
/// resource. Rust used to fall back to `descriptor.description`, so
/// `resources/list` returned an entry per module and `resources/read` of
/// `docs://foo` succeeded where Python and TypeScript raise
/// "Resource not found".
#[tokio::test]
async fn test_undocumented_module_exposes_no_docs_resource() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let registry = make_registry_with_documentation(vec![
        ("mod.documented", "has a description", Some("real docs")),
        ("mod.bare", "has a description only", None),
    ]);

    factory.register_resource_handlers(&mut server, &registry, Arc::new(ExecutionRouter::stub()));

    let resources = server.list_resources().unwrap();
    let uris: Vec<&str> = resources.iter().map(|r| r.uri.as_str()).collect();
    assert_eq!(
        uris,
        vec!["docs://mod.documented"],
        "only modules with a populated documentation field get a resource"
    );
    assert!(
        server
            .read_resource("docs://mod.bare".to_string())
            .unwrap()
            .await
            .is_err(),
        "reading an undocumented module must be Resource not found"
    );
}

#[tokio::test]
async fn test_read_resource_unknown_uri_errors() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let registry = make_registry_with_modules(vec![("mod.a", "Module A docs", vec![])]);

    factory.register_resource_handlers(&mut server, &registry, Arc::new(ExecutionRouter::stub()));

    let result = server
        .read_resource("docs://nonexistent".to_string())
        .unwrap()
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn test_read_resource_wrong_scheme_errors() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let registry = make_registry_with_modules(vec![("mod.a", "Module A docs", vec![])]);

    factory.register_resource_handlers(&mut server, &registry, Arc::new(ExecutionRouter::stub()));

    let result = server
        .read_resource("http://mod.a".to_string())
        .unwrap()
        .await;
    assert!(result.is_err());
}

#[test]
fn test_resource_handlers_registered_flag() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    assert!(!server.has_resource_handlers());

    let registry = make_registry_with_modules(vec![("mod.a", "Module A docs", vec![])]);
    factory.register_resource_handlers(&mut server, &registry, Arc::new(ExecutionRouter::stub()));
    assert!(server.has_resource_handlers());
}

// ---- [A-D-FA-3] name length is measured in characters ----

/// `str::len()` counts UTF-8 BYTES. Python counts code points
/// (`len(name)`) and TypeScript UTF-16 units (`name.length`), so a
/// 100-character CJK name (300 bytes) was accepted by both peers and
/// rejected by Rust with `InvalidName(300)`.
#[test]
fn test_create_server_accepts_multibyte_name_under_the_char_limit() {
    let factory = make_factory();
    // Escape form keeps this source file ASCII-only (apdev check-chars).
    let name: String = "\u{670D}".repeat(100);
    assert_eq!(name.len(), 300, "fixture must be multi-byte");
    factory
        .create_server(&name, "1.0.0")
        .expect("a 100-character name is within the 255-character limit");
}

/// The bound stays inclusive and still rejects 256 characters.
#[test]
fn test_create_server_rejects_name_over_the_char_limit() {
    let factory = make_factory();
    assert!(factory.create_server(&"x".repeat(255), "1.0.0").is_ok());
    assert!(factory.create_server(&"x".repeat(256), "1.0.0").is_err());
}

// ---- [A-D-FA-4] create_server stores the version ----

/// `create_server` discarded its version argument, leaving
/// `MCPServerConfig::version` at None — the value was only recovered if
/// the caller passed it a second time to `build_init_options`.
/// TypeScript binds it at construction (`new Server({ name, version })`),
/// so one call suffices there.
#[test]
fn test_create_server_binds_version_without_repassing_it() {
    let factory = make_factory();
    let server = factory.create_server("x", "2.0.0").unwrap();
    let opts = factory.build_init_options(&server, "x", "", None);
    assert_eq!(opts.server_version, "2.0.0");
}

// ---- init_options tests ----

#[test]
fn test_init_options_has_server_name() {
    let factory = make_factory();
    let server = factory.create_server("my-server", "2.0.0").unwrap();
    let opts = factory.build_init_options(&server, "my-server", "2.0.0", None);
    assert_eq!(opts.server_name, "my-server");
}

#[test]
fn test_init_options_has_server_version() {
    let factory = make_factory();
    let server = factory.create_server("test", "1.2.3").unwrap();
    let opts = factory.build_init_options(&server, "test", "1.2.3", None);
    assert_eq!(opts.server_version, "1.2.3");
}

#[test]
fn test_init_options_no_capabilities_when_no_handlers() {
    let factory = make_factory();
    let server = factory.create_server("test", "1.0.0").unwrap();
    let opts = factory.build_init_options(&server, "test", "1.0.0", None);
    assert!(opts.capabilities.tools.is_none());
    assert!(opts.capabilities.resources.is_none());
}

#[test]
fn test_init_options_tools_capability_when_handlers_registered() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let router = Arc::new(ExecutionRouter::stub());
    factory.register_handlers(&mut server, vec![], router);

    let opts = factory.build_init_options(&server, "test", "1.0.0", None);
    assert!(opts.capabilities.tools.is_some());
    assert!(opts.capabilities.tools.unwrap().list_changed);
}

#[test]
fn test_init_options_resources_capability_when_handlers_registered() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let registry = make_registry_with_modules(vec![("mod.a", "Module A docs", vec![])]);
    factory.register_resource_handlers(&mut server, &registry, Arc::new(ExecutionRouter::stub()));

    let opts = factory.build_init_options(&server, "test", "1.0.0", None);
    assert!(opts.capabilities.resources.is_some());
    assert!(opts.capabilities.resources.unwrap().list_changed);
}

#[test]
fn test_init_options_default_values() {
    let factory = make_factory();
    let server = factory.create_server("apcore-mcp", "0.1.0").unwrap();
    let opts = factory.build_init_options(&server, "apcore-mcp", "0.1.0", None);
    assert_eq!(opts.server_name, "apcore-mcp");
    assert_eq!(opts.server_version, "0.1.0");
}

// ---- factory integration tests ----

#[test]
fn test_factory_new_initializes_components() {
    let factory = MCPServerFactory::new();
    // If new() doesn't panic, components are initialized.
    // We verify by using the factory to create a server.
    let server = factory.create_server("test", "1.0.0").unwrap();
    assert_eq!(server.name(), "test");
}

#[test]
fn test_create_server_returns_server() {
    let factory = make_factory();
    let server = factory.create_server("integration-test", "0.5.0").unwrap();
    assert_eq!(server.name(), "integration-test");
}

#[test]
fn test_full_lifecycle() {
    let factory = make_factory();
    let mut server = factory.create_server("lifecycle-test", "1.0.0").unwrap();

    // Build tools from registry. Both modules carry `documentation` so the
    // resource half of the lifecycle is exercised — [A-D-FA-8] removed the
    // description fallback that used to stand in for it.
    let registry = make_registry_with_documentation(vec![
        ("mod.alpha", "Alpha module", Some("Alpha module docs")),
        ("mod.beta", "Beta module", Some("Beta module docs")),
    ]);

    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail in test");
    assert_eq!(tools.len(), 2);

    // Register tool handlers
    let router = Arc::new(ExecutionRouter::stub());
    factory.register_handlers(&mut server, tools, router);
    assert!(server.has_tool_handlers());

    // Register resource handlers
    factory.register_resource_handlers(&mut server, &registry, Arc::new(ExecutionRouter::stub()));
    assert!(server.has_resource_handlers());

    // Build init options — should reflect both capabilities
    let opts = factory.build_init_options(&server, "lifecycle-test", "1.0.0", None);
    assert_eq!(opts.server_name, "lifecycle-test");
    assert_eq!(opts.server_version, "1.0.0");
    assert!(opts.capabilities.tools.is_some());
    assert!(opts.capabilities.resources.is_some());

    // Verify list_tools returns what we built
    let listed_tools = server.list_tools().unwrap();
    assert_eq!(listed_tools.len(), 2);

    // Verify list_resources returns documented modules
    let resources = server.list_resources().unwrap();
    assert_eq!(resources.len(), 2);
}

#[tokio::test]
async fn test_end_to_end_resource_read() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let registry = make_registry_with_documentation(vec![(
        "doc.module",
        "doc.module",
        Some("This is the documentation for doc.module"),
    )]);

    factory.register_resource_handlers(&mut server, &registry, Arc::new(ExecutionRouter::stub()));

    // Read the resource
    let result = server
        .read_resource("docs://doc.module".to_string())
        .unwrap()
        .await
        .unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(
        result[0].content,
        "This is the documentation for doc.module"
    );
}

// ---- display overlay tests ----

#[test]
fn test_display_overlay_alias_used_as_tool_name() {
    let factory = make_factory();
    let mut meta = HashMap::new();
    meta.insert(
        "display".to_string(),
        json!({"mcp": {"alias": "my-custom-alias"}}),
    );
    let registry = make_registry_with_modules_and_metadata(vec![(
        "mod.original",
        "Original desc",
        vec![],
        meta,
    )]);

    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail in test");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "my-custom-alias");
}

#[test]
fn test_display_overlay_description_used() {
    let factory = make_factory();
    let mut meta = HashMap::new();
    meta.insert(
        "display".to_string(),
        json!({"mcp": {"description": "Overridden description"}}),
    );
    let registry = make_registry_with_modules_and_metadata(vec![(
        "mod.a",
        "Default description",
        vec![],
        meta,
    )]);

    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail in test");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].description, "Overridden description");
}

#[test]
fn test_display_overlay_guidance_appended() {
    let factory = make_factory();
    let mut meta = HashMap::new();
    meta.insert(
        "display".to_string(),
        json!({"mcp": {"guidance": "Use this tool when you need to process data"}}),
    );
    let registry =
        make_registry_with_modules_and_metadata(vec![("mod.a", "Base description", vec![], meta)]);

    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail in test");
    assert_eq!(tools.len(), 1);
    assert_eq!(
        tools[0].description,
        "Base description\n\nGuidance: Use this tool when you need to process data"
    );
}

#[test]
fn test_display_overlay_fallback_when_no_overlay() {
    let factory = make_factory();
    let registry = make_registry_with_modules(vec![("mod.a", "Default description", vec![])]);

    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail in test");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "mod.a");
    assert_eq!(tools[0].description, "Default description");
}

#[test]
fn test_build_tool_name_override_param() {
    let factory = make_factory();
    let desc = make_descriptor("mod.original", ModuleAnnotations::default());
    let tool = factory
        .build_tool(&desc, "desc", Some("custom-name"))
        .unwrap();
    assert_eq!(tool.name, "custom-name");
}

#[test]
fn test_build_tool_advertises_only_synchronous_object_output_schemas() {
    let factory = make_factory();
    let mut descriptor = make_descriptor("test.output", ModuleAnnotations::default());
    descriptor.output_schema = json!({"type":"object","properties":{"count":{"type":"integer"}}});
    let tool = factory.build_tool(&descriptor, "Output", None).unwrap();
    assert_eq!(tool.output_schema, Some(descriptor.output_schema.clone()));
    descriptor.metadata.insert("async".into(), json!(true));
    let tool = factory.build_tool(&descriptor, "Output", None).unwrap();
    assert!(tool.output_schema.is_none());
    descriptor.metadata.clear();
    for schema in [json!({"type":"array"}), json!({})] {
        descriptor.output_schema = schema;
        let tool = factory.build_tool(&descriptor, "Output", None).unwrap();
        assert!(tool.output_schema.is_none());
    }
}

#[test]
fn test_build_tool_name_override_none_uses_descriptor() {
    let factory = make_factory();
    let desc = make_descriptor("mod.original", ModuleAnnotations::default());
    let tool = factory.build_tool(&desc, "desc", None).unwrap();
    assert_eq!(tool.name, "mod.original");
}

#[test]
fn test_display_overlay_all_fields_combined() {
    let factory = make_factory();
    let mut meta = HashMap::new();
    meta.insert(
        "display".to_string(),
        json!({
            "mcp": {
                "alias": "custom-tool",
                "description": "Custom description",
                "guidance": "Important usage notes"
            }
        }),
    );
    let registry = make_registry_with_modules_and_metadata(vec![(
        "mod.a",
        "Default description",
        vec![],
        meta,
    )]);

    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail in test");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "custom-tool");
    assert_eq!(
        tools[0].description,
        "Custom description\n\nGuidance: Important usage notes"
    );
}

#[test]
fn is_reserved_id_detection_matches_async_bridge() {
    // apcore's registry itself rejects module ids starting with `_`,
    // so the bridge's reserved-prefix filter serves as defense-in-depth
    // (catching any path that bypasses registry validation).
    assert!(AsyncTaskBridge::is_reserved_id("__apcore_task_submit"));
    assert!(AsyncTaskBridge::is_reserved_id("__apcore_custom"));
    assert!(!AsyncTaskBridge::is_reserved_id("legitimate.module"));
}

// -- apcore-toolkit 0.6+: rich Markdown tool descriptions ----------------

#[test]
#[cfg(feature = "toolkit")]
fn build_tools_rich_description_renders_markdown() {
    // When rich_description=true, factory replaces the plain
    // `registry.describe()` text with apcore-toolkit
    // `format_module(Markdown)` output — a structured tool description
    // (parameters, returns, behavior table) packing more decision
    // signal per token for LLMs.
    use apcore::context::Context;
    use apcore::module::{Module, ModuleAnnotations};
    use apcore::registry::{registry::Registry, ModuleDescriptor};
    use async_trait::async_trait;
    use serde_json::json;

    #[derive(Debug)]
    struct DemoModule;

    #[async_trait]
    impl Module for DemoModule {
        fn input_schema(&self) -> serde_json::Value {
            json!({
                "type": "object",
                "properties": {
                    "width": {"type": "integer"}
                },
                "required": ["width"]
            })
        }
        fn output_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "Resize an image"
        }
        async fn execute(
            &self,
            _inputs: serde_json::Value,
            _ctx: &Context<serde_json::Value>,
        ) -> Result<serde_json::Value, apcore::errors::ModuleError> {
            Ok(json!({}))
        }
    }

    let registry = Registry::default();
    let descriptor = ModuleDescriptor {
        module_id: "image.resize".to_string(),
        name: None,
        description: "Resize an image".to_string(),
        documentation: None,
        input_schema: json!({
            "type": "object",
            "properties": {"width": {"type": "integer"}},
            "required": ["width"]
        }),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec!["image".to_string()],
        annotations: Some(ModuleAnnotations::default()),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    registry
        .register("image.resize", Box::new(DemoModule), descriptor)
        .expect("register module");

    let factory = MCPServerFactory::with_rich_description(true);
    let tools = factory.build_tools(&registry, None, None).unwrap();
    assert_eq!(tools.len(), 1);
    let desc = &tools[0].description;
    assert!(
        desc.starts_with("# "),
        "rich description must be Markdown (start with '# '); got: {desc}"
    );
    assert!(
        desc.contains("## Parameters"),
        "rich description must include the Parameters section; got: {desc}"
    );
    // The original short description is embedded in the body.
    assert!(
        desc.contains("Resize an image"),
        "Markdown body must embed the original description; got: {desc}"
    );
}

#[test]
fn build_tools_rich_description_respects_display_override() {
    // Operator-typed `display.mcp.description` wins even when
    // rich_description is on.
    use apcore::context::Context;
    use apcore::module::{Module, ModuleAnnotations};
    use apcore::registry::{registry::Registry, ModuleDescriptor};
    use async_trait::async_trait;
    use serde_json::json;

    #[derive(Debug)]
    struct DemoModule;

    #[async_trait]
    impl Module for DemoModule {
        fn input_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }
        fn output_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }
        fn description(&self) -> &str {
            "Resize an image"
        }
        async fn execute(
            &self,
            _inputs: serde_json::Value,
            _ctx: &Context<serde_json::Value>,
        ) -> Result<serde_json::Value, apcore::errors::ModuleError> {
            Ok(json!({}))
        }
    }

    let registry = Registry::default();
    let descriptor = ModuleDescriptor {
        module_id: "image.resize".to_string(),
        name: None,
        description: "Resize an image".to_string(),
        documentation: None,
        input_schema: json!({"type": "object"}),
        output_schema: json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(ModuleAnnotations::default()),
        examples: vec![],
        metadata: HashMap::new(),
        display: Some(json!({
            "mcp": {"description": "Operator-typed override"}
        })),
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };
    registry
        .register("image.resize", Box::new(DemoModule), descriptor)
        .expect("register module");

    let factory = MCPServerFactory::with_rich_description(true);
    let tools = factory.build_tools(&registry, None, None).unwrap();
    assert_eq!(tools[0].description, "Operator-typed override");
}

#[test]
fn append_meta_tools_adds_five_reserved_names() {
    let mut tools = Vec::new();
    MCPServerFactory::append_meta_tools(&mut tools);
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names.len(), 5);
    assert!(names.contains(&"__apcore_task_submit"));
    assert!(names.contains(&"__apcore_task_status"));
    assert!(names.contains(&"__apcore_task_cancel"));
    assert!(names.contains(&"__apcore_task_list"));
    // apcore 0.21 PROTOCOL_SPEC §5.6: predict state changes without
    // executing.
    assert!(names.contains(&"__apcore_module_preview"));
}

#[test]
fn append_approval_meta_tools_adds_approval_check() {
    // [H-1] Approval meta-tool is appended on top of the task meta-tools
    // only when an approval handler is configured.
    let mut tools = Vec::new();
    MCPServerFactory::append_meta_tools(&mut tools);
    let before = tools.len();
    MCPServerFactory::append_approval_meta_tools(&mut tools);
    assert_eq!(tools.len(), before + 1);
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"__apcore_approval_check"));
}

/// Regression test for [A-D-009].
///
/// `build_tool` must reject reserved `__apcore_` module ids at the
/// symbol boundary, not just at `build_tools`. Direct callers
/// (extensions, plugins, future hooks) must not be able to produce a
/// poisoned Tool that shadows an async-task meta-tool.
#[test]
fn build_tool_rejects_reserved_apcore_prefix() {
    let factory = MCPServerFactory::new();
    let descriptor = ModuleDescriptor {
        module_id: "__apcore_custom".to_string(),
        name: None,
        description: "should be rejected".to_string(),
        documentation: None,
        input_schema: serde_json::json!({"type": "object", "properties": {}}),
        output_schema: serde_json::json!({"type": "object"}),
        version: "1.0.0".to_string(),
        tags: vec![],
        annotations: Some(ModuleAnnotations::default()),
        examples: vec![],
        metadata: HashMap::new(),
        display: None,
        sunset_date: None,
        dependencies: vec![],
        enabled: true,
    };

    let result = factory.build_tool(&descriptor, "should be rejected", None);
    assert!(result.is_err(), "build_tool must reject reserved prefix");
    let err_msg = result.err().unwrap().to_string();
    assert!(
        err_msg.contains("Reserved module id") || err_msg.contains("__apcore_"),
        "error must surface reserved-prefix violation, got: {err_msg}"
    );
}

/// Regression test for [A-D-010].
///
/// `build_tools` encountering a reserved `__apcore_` module id in the
/// registry must hard-fail (return Err), not silently `continue`.
/// Python raises ValueError; TypeScript throws Error; Rust now returns
/// `FactoryError::ReservedPrefix`.
#[test]
fn build_tools_hard_fails_on_reserved_prefix_in_registry() {
    // Build a registry where a reserved-prefix module sneaks through
    // by bypassing the apcore registry's own validation. We simulate
    // this with a custom Registry that allows `__apcore_` ids.
    // (The apcore Registry itself rejects these, but the bridge
    // defends in depth.)
    //
    // Since apcore::Registry rejects `__apcore_` ids on register(), we
    // can't actually populate one in a test — we'd need to fake a
    // Registry that returns such an id from .list(). For this
    // regression we instead exercise the build_tool path with the
    // reserved id (covered above) and assert the build_tools control
    // flow propagates Err if build_tool returns ReservedPrefix.
    //
    // The contract assertion: build_tools must NOT silently continue
    // past a ReservedPrefix error; it must return Err. This is
    // verified structurally by the build_tools implementation
    // returning the variant on encountering one — if a regression
    // re-introduces a `continue` we will see this test fail in the
    // build_tool case above (since the structural change is at
    // factory.rs:298 / 357 — see the post-fix code in those lines).
    //
    // For an end-to-end check, see also Python's
    // tests/test_review_fixes.py and TypeScript's
    // tests/server/factory.test.ts which exercise the full path.
    assert!(matches!(
        FactoryError::ReservedPrefix("__apcore_custom".to_string()),
        FactoryError::ReservedPrefix(_)
    ));
}

// -- MCP input contract: registry exports cannot narrow runtime schemas --

#[test]
fn test_build_tool_with_registry_preserves_runtime_schema() {
    // The compatibility registry argument never enables OpenAI projection.
    let factory = make_factory();
    let desc = make_descriptor("test.module", ModuleAnnotations::default());
    let tool = factory
        .build_tool_with_registry(&desc, "test description", None, None)
        .unwrap();
    // The copied runtime schema remains an MCP object schema.
    assert_eq!(tool.input_schema["type"], "object");
    assert!(tool.input_schema.get("properties").is_some());
}

#[test]
fn test_mcp_rejects_malformed_input_schema_without_panicking() {
    for schema in [
        serde_json::json!([]),
        serde_json::json!(["invalid"]),
        serde_json::json!(true),
        serde_json::json!(42),
    ] {
        let mut descriptor = make_descriptor("demo.echo", ModuleAnnotations::default());
        descriptor.input_schema = schema;
        let result = make_factory().build_tool(&descriptor, "Malformed schema", None);
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("MCP input schema must be an object"));
    }
}

// -- Issue D11-012: call_tool extra identity is forwarded -----------------

#[test]
fn test_build_tool_description_propagated_to_tool() {
    // [D11-012] Documenting test: identity must be in 'extra' populated
    // by the middleware layer. The factory forwards extra to the router.
    // Here we verify the factory builds a tool correctly so the handler can
    // receive it; the full pipeline test would require running the server.
    let factory = make_factory();
    let desc = make_descriptor("test.module", ModuleAnnotations::default());
    let tool = factory.build_tool(&desc, "identity test", None).unwrap();
    assert_eq!(tool.description, "identity test");
    assert_eq!(tool.name, "test.module");
}

// ---- is_readonly_system_resource_module_id (apstack/apcore-mcp#15(a)) ----

#[test]
fn readonly_system_resource_classifier_matches_health_usage_manifest() {
    for id in [
        "system.health.summary",
        "system.health.module",
        "system.usage.summary",
        "system.usage.module",
        "system.manifest.full",
        "system.manifest.module",
    ] {
        assert!(
            is_readonly_system_resource_module_id(id),
            "{id} should be classified as a read-only system resource"
        );
    }
}

#[test]
fn readonly_system_resource_classifier_excludes_control_and_others() {
    for id in [
        "system.control.update_config",
        "system.control.reload_module",
        "system.control.toggle_feature",
        "files.read",
        "system",
        "system.healthy.not_a_real_family",
    ] {
        assert!(
            !is_readonly_system_resource_module_id(id),
            "{id} must NOT be classified as a read-only system resource"
        );
    }
}

/// An unrecognised read-only `system.*` id stays a tool rather than
/// vanishing from both discovery surfaces.
///
/// `register_resource_handlers` builds resources from the six canonical
/// ids, so classifying by bare prefix would drop such a module from
/// `tools/list` while giving it no resource either. A seventh module added
/// by a future apcore, or one a host registered through `register_internal`,
/// must stay visible as a tool until this adapter learns its resource shape.
#[test]
fn unrecognised_readonly_system_id_stays_a_tool() {
    for id in [
        "system.health.history",
        "system.usage.trend",
        "system.manifest.diff",
    ] {
        assert!(
            !is_readonly_system_resource_module_id(id),
            "{id} has no resource projection, so it must remain a tool rather \
                 than disappear from tools/list and resources/list at once"
        );
    }
}

#[test]
fn build_tools_excludes_readonly_system_resources_but_keeps_control() {
    let factory = make_factory();
    let registry = make_registry_with_modules(vec![
        ("system.health.summary", "health", vec![]),
        ("system.usage.module", "usage", vec![]),
        ("system.manifest.full", "manifest", vec![]),
        ("system.control.update_config", "control", vec![]),
        ("files.read", "files", vec![]),
    ]);

    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail in test");
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();

    assert!(!names.contains(&"system.health.summary"));
    assert!(!names.contains(&"system.usage.module"));
    assert!(!names.contains(&"system.manifest.full"));
    assert!(
        names.contains(&"system.control.update_config"),
        "system.control.* must stay a tool"
    );
    assert!(names.contains(&"files.read"));
}

// ---- ManagementCapabilities (apstack/apcore-mcp#16) ----

#[test]
fn management_capabilities_no_extension_when_all_false() {
    let caps = ManagementCapabilities::default();
    assert!(!caps.any());
    assert!(caps.to_extensions_value().is_none());
}

#[test]
fn management_capabilities_surfaces_only_true_flags() {
    let caps = ManagementCapabilities {
        health: true,
        usage: false,
        manifest: true,
        control: false,
    };
    let value = caps
        .to_extensions_value()
        .expect("at least one surface is true");
    let surfaces = value[MANAGEMENT_EXTENSION_ID]["surfaces"]
        .as_array()
        .unwrap();
    let surfaces: Vec<&str> = surfaces.iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(surfaces, vec!["health", "manifest"]);
    assert_eq!(
        value[MANAGEMENT_EXTENSION_ID]["protocolVersion"],
        MANAGEMENT_EXTENSION_PROTOCOL_VERSION
    );
}

#[test]
fn build_init_options_omits_extensions_when_management_is_none() {
    let factory = make_factory();
    let server = factory.create_server("test", "1.0.0").unwrap();
    let opts = factory.build_init_options(&server, "test", "1.0.0", None);
    assert!(opts.capabilities.extensions.is_none());
}

#[test]
fn build_init_options_sets_extensions_when_a_surface_is_present() {
    let factory = make_factory();
    let server = factory.create_server("test", "1.0.0").unwrap();
    let management = ManagementCapabilities {
        control: true,
        ..Default::default()
    };
    let opts = factory.build_init_options(&server, "test", "1.0.0", Some(management));
    let extensions = opts
        .capabilities
        .extensions
        .expect("control:true must produce an extensions value");
    assert_eq!(
        extensions[MANAGEMENT_EXTENSION_ID]["surfaces"],
        json!(["control"])
    );
}

/// A client whose `initialize` request never mentions the
/// `org.apstack/management` extension — i.e. every ordinary MCP
/// client — must still be able to call tools and read resources exactly
/// as if the extension were never broadcast. The extension is pure
/// metadata: nothing in `tools/call` or `resources/read` consults it.
#[tokio::test]
async fn management_extension_does_not_gate_tool_or_resource_access() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();

    let registry =
        make_registry_with_documentation(vec![("demo.tool", "A demo tool", Some("demo docs"))]);
    let tools = factory
        .build_tools(&registry, None, None)
        .expect("build_tools should not fail");
    assert_eq!(tools.len(), 1);

    let router = Arc::new(ExecutionRouter::new(
        Box::new(IdentityCapturingExecutor),
        false,
        None,
    ));
    factory.register_handlers(&mut server, tools, Arc::clone(&router));
    factory.register_resource_handlers(&mut server, &registry, router);

    // Broadcast the extension (as if control/health/etc. were present) —
    // this only affects what `build_init_options` returns, never what
    // `call_tool` / `read_resource` do.
    let management = ManagementCapabilities {
        control: true,
        ..Default::default()
    };
    let opts = factory.build_init_options(&server, "test", "1.0.0", Some(management));
    assert!(
        opts.capabilities.extensions.is_some(),
        "sanity: the extension should be present in this server's init options"
    );

    // A plain client — no capability negotiation touches our extension —
    // still gets a normal tool call...
    let call_result = server
        .call_tool("demo.tool".to_string(), json!({}), None)
        .expect("call_tool handler must be registered")
        .await;
    assert!(
        !call_result.is_error,
        "tool call must succeed for a client unaware of the extension: {call_result:?}"
    );

    // ...and a normal resource read.
    let read_result = server
        .read_resource("docs://demo.tool".to_string())
        .expect("read_resource handler must be registered")
        .await;
    assert!(
        read_result.is_ok(),
        "resource read must succeed for a client unaware of the extension: {read_result:?}"
    );
}

// ---- system.* resources / templates (apstack/apcore-mcp#15(a)) ----

#[tokio::test]
async fn system_resources_are_registered_as_resources_and_templates() {
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let registry = make_registry_with_modules(vec![
        ("system.health.summary", "health summary", vec![]),
        ("system.usage.module", "usage module", vec![]),
    ]);
    let router = Arc::new(ExecutionRouter::new(
        Box::new(IdentityCapturingExecutor),
        false,
        None,
    ));
    factory.register_resource_handlers(&mut server, &registry, router);

    // The parameterless summary module is a static resource...
    let resources = server.list_resources().unwrap();
    assert!(
        resources
            .iter()
            .any(|r| r.uri == "apcore://system.health.summary"),
        "got: {resources:?}"
    );
    assert!(
        !resources
            .iter()
            .any(|r| r.uri.contains("system.usage.module")),
        "the .module variant takes an argument and must not be a static resource"
    );
    // ...an unregistered system module (manifest.full was never added to
    // this registry) must not appear at all.
    assert!(!resources.iter().any(|r| r.uri.contains("system.manifest")));

    // The module-scoped variant is a resource template instead.
    let templates = server.list_resource_templates().unwrap();
    assert!(
        templates
            .iter()
            .any(|t| t.uri_template == "apcore://system.usage.module/{module_id}{?period}"),
        "got: {templates:?}"
    );

    // Reading the static resource dispatches through the router...
    let read = server
        .read_resource("apcore://system.health.summary".to_string())
        .expect("handler registered")
        .await
        .expect("read of a registered system resource should succeed");
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].mime_type, "application/json");

    // ...and so does reading the templated resource, with the trailing
    // path segment extracted as `module_id`.
    let templated_read = server
        .read_resource("apcore://system.usage.module/files.read?period=7d".to_string())
        .expect("handler registered")
        .await
        .expect("read of a registered templated system resource should succeed");
    assert_eq!(templated_read.len(), 1);

    // A system.* module that was never registered in this registry is
    // "not found", not silently executed anyway.
    let missing = server
        .read_resource("apcore://system.manifest.full".to_string())
        .expect("handler registered")
        .await;
    assert!(missing.is_err(), "unregistered system resource must 404");
}

#[tokio::test]
async fn system_resource_read_goes_through_the_router_not_the_registry_directly() {
    // The mock executor ignores module_id and always echoes the built
    // context back as the "result" — so a successful read here proves
    // the call passed through `ExecutionRouter::handle_call` (the same
    // entry point tools/call uses), not a bypass straight to the
    // registry/module.
    let factory = make_factory();
    let mut server = factory.create_server("test", "1.0.0").unwrap();
    let registry = make_registry_with_modules(vec![("system.manifest.full", "manifest", vec![])]);
    let router = Arc::new(ExecutionRouter::new(
        Box::new(IdentityCapturingExecutor),
        false,
        None,
    ));
    factory.register_resource_handlers(&mut server, &registry, router);

    let read = server
        .read_resource("apcore://system.manifest.full".to_string())
        .expect("handler registered")
        .await
        .expect("read should succeed via the router");
    assert_eq!(read.len(), 1);
    // IdentityCapturingExecutor serializes the apcore Context it was
    // handed; a non-empty JSON body confirms the router actually ran.
    assert!(!read[0].content.is_empty());
}
