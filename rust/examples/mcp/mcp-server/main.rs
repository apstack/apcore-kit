//! Launch MCP server with example extension modules.
//!
//! Usage (from the project root):
//!
//!     cargo run --example mcp-server
//!
//! Set `APCORE_JWT_SECRET`, `APCORE_MCP_ACL_FILE`, and `APCORE_MCP_AUDIT_FILE`
//! before running the example. Send a signed JWT to access `/mcp` or `/explorer`.
//!
//! Test with curl:
//!
//!     curl http://localhost:8000/health                              # 200 (exempt)
//!     curl -X POST http://localhost:8000/mcp ...                     # 401 (no token)
//!     curl -H "Authorization: Bearer <token>" -X POST localhost:8000/mcp  # 200
//!
//! Available tools:
//!   - text.echo     — echo text back, optionally uppercase
//!   - math.calc     — basic arithmetic (add, sub, mul, div)
//!   - greeting      — personalized greeting in different styles

#[path = "../governance.rs"]
mod governance;
mod modules;

use std::sync::Arc;

use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::registry::{ModuleDescriptor, Registry};
use apcore_kit::mcp::{APCoreMCP, ExplorerOptions, ServeOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Initialize tracing (respects RUST_LOG env var)
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // 1. Create a registry and register example modules.
    let registry = Registry::new();

    registry.register(
        "text.echo",
        Box::new(modules::TextEcho),
        ModuleDescriptor {
            module_id: "text.echo".into(),
            name: None,
            description: "Echo text back".into(),
            documentation: None,
            input_schema: modules::TextEcho.input_schema(),
            output_schema: modules::TextEcho.output_schema(),
            version: "1.0.0".into(),
            tags: vec!["text".into(), "utility".into()],
            annotations: Some(ModuleAnnotations {
                readonly: true,
                idempotent: true,
                open_world: false,
                ..Default::default()
            }),
            examples: vec![],
            metadata: std::collections::HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        },
    )?;

    registry.register(
        "math.calc",
        Box::new(modules::MathCalc),
        ModuleDescriptor {
            module_id: "math.calc".into(),
            name: None,
            description: "Calculate math expressions".into(),
            documentation: None,
            input_schema: modules::MathCalc.input_schema(),
            output_schema: modules::MathCalc.output_schema(),
            version: "1.0.0".into(),
            tags: vec!["math".into(), "utility".into()],
            annotations: Some(ModuleAnnotations {
                readonly: true,
                idempotent: true,
                open_world: false,
                ..Default::default()
            }),
            examples: vec![],
            metadata: std::collections::HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        },
    )?;

    registry.register(
        "greeting",
        Box::new(modules::Greeting),
        ModuleDescriptor {
            module_id: "greeting".into(),
            name: None,
            description: "Generate a greeting".into(),
            documentation: None,
            input_schema: modules::Greeting.input_schema(),
            output_schema: modules::Greeting.output_schema(),
            version: "1.0.0".into(),
            tags: vec!["text".into(), "fun".into()],
            annotations: Some(ModuleAnnotations {
                readonly: true,
                open_world: false,
                ..Default::default()
            }),
            examples: vec![],
            metadata: std::collections::HashMap::new(),
            display: None,
            sunset_date: None,
            dependencies: vec![],
            enabled: true,
        },
    )?;

    tracing::info!(
        "Registered {} modules",
        registry.list(None, None, None).len()
    );

    let mcp = governance::configure(APCoreMCP::builder())?
        .backend(Arc::new(registry))
        .name("apcore-mcp-examples")
        .transport("streamable-http")
        .host("127.0.0.1")
        .port(8000)
        .include_explorer(true)
        .allow_execute(true)
        .validate_inputs(true)
        .explorer_title("APCore MCP Examples Explorer")
        .explorer_project_name("apcore-mcp")
        .explorer_project_url("https://github.com/apstack/apcore-mcp-rust")
        .build()?;

    tracing::info!("Registered tools: {:?}", mcp.tools());
    tracing::info!("Explorer UI:      http://127.0.0.1:8000/explorer");

    // 4. Serve (blocks the current thread).
    mcp.serve_with_options(ServeOptions {
        explorer: ExplorerOptions {
            explorer: true,
            allow_execute: true,
            explorer_prefix: "/explorer".to_string(),
            explorer_title: "APCore MCP Examples Explorer".to_string(),
            explorer_project_name: Some("apcore-mcp".to_string()),
            explorer_project_url: Some("https://github.com/apstack/apcore-mcp-rust".to_string()),
        },
        on_startup: Some(Box::new(|| {
            println!("\n  MCP server ready at http://127.0.0.1:8000");
            println!("  Explorer UI at     http://127.0.0.1:8000/explorer\n");
        })),
        on_shutdown: Some(Box::new(|| {
            println!("MCP server shut down.");
        })),
        dynamic: false,
    })?;

    Ok(())
}
