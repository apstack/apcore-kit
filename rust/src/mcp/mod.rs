//! # apcore-mcp
//!
//! MCP bridge for apcore — expose apcore modules as MCP tools.
//!
//! This crate provides the bridge layer that translates apcore module
//! registries and executors into MCP-compatible tool servers.

// [D2-001] Brand-consistent public types `APCoreMCP*` and `OpenAIToolsConfig`
// preserve cross-language naming parity with the Python and TypeScript SDKs.
// Suppress clippy::upper_case_acronyms to keep the same public surface across
// the three SDKs.
#![allow(clippy::upper_case_acronyms)]

#[cfg(feature = "mcp-host")]
pub mod acl_builder;
pub mod adapters;
pub mod apcore_mcp;
pub mod approval_store;
#[cfg(test)]
mod artifact_wire_tests;
mod artifacts;
pub mod auth;
#[cfg(feature = "mcp-host")]
pub mod cli;
#[cfg(feature = "mcp-host")]
pub mod config;
#[cfg(test)]
#[path = "../../tests/mcp/common/mod.rs"]
mod conformance_fixtures;
pub mod constants;
pub mod converters;
pub mod explorer;
pub mod helpers;
/// Markdown rendering for tool descriptions via apcore-toolkit's
/// `format_module(style = Markdown)`. LLMs select tools primarily from
/// the `description` string; richer Markdown packs more decision
/// signal per token than a one-line summary. apcore-toolkit 0.6+.
#[cfg(feature = "toolkit")]
pub mod markdown;
#[cfg(feature = "mcp-host")]
pub mod middleware_builder;
pub mod multi_round;
#[cfg(feature = "mcp-host")]
pub mod openapi_backend;
pub mod server;
mod stdio;
/// Crate version, kept in sync with Cargo.toml.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---- Re-exports: core bridge ------------------------------------------------
pub use crate::mcp::apcore_mcp::{
    mcp_defaults, APCoreMCP, APCoreMCPBuilder, APCoreMCPConfig, APCoreMCPError, AsyncServeConfig,
    BackendSource, ServeConfig,
};
#[cfg(feature = "mcp-openai")]
pub use crate::mcp::apcore_mcp::{to_openai_tools, OpenAIToolsConfig};
pub use crate::mcp::apcore_mcp::{AsyncServeOptions, ExplorerOptions, ServeOptions};
pub use crate::mcp::artifacts::{ArtifactStoreError, MCPArtifactStore, ARTIFACT_URI_PREFIX};

// ---- Re-exports: top-level convenience functions ----------------------------
pub use crate::mcp::apcore_mcp::{async_serve, serve};

// ---- Re-exports: auth -------------------------------------------------------
pub use crate::mcp::auth::jwt::{ClaimMapping, DelegatedClaims, JWTAuthenticator};
// [D9-009] extract_headers is internal (pub(crate)) — not re-exported.
pub use crate::mcp::auth::middleware::{AuthMiddlewareLayer, AuthMiddlewareService, AUTH_IDENTITY};
pub use crate::mcp::auth::protocol::{Authenticator, Identity};

// ---- Re-exports: server -----------------------------------------------------
pub use crate::mcp::server::factory::MCPServerFactory;
pub use crate::mcp::server::listener::RegistryListener;
pub use crate::mcp::server::router::ExecutionRouter;
// [B-RS-9] `APCoreMCPBuilder::output_format` takes this type, so it belongs at
// the crate root like every other type in a public builder signature —
// `use crate::mcp::OutputFormat;` is what the README documents.
pub use crate::mcp::server::router::OutputFormat;
pub use crate::mcp::server::server::{
    MCPServer, MCPServerConfig, RegistryOrExecutor, TransportKind,
};
pub use crate::mcp::server::transport::TransportManager;

// ---- Re-exports: adapters ---------------------------------------------------
pub use crate::mcp::adapters::internal_error_response;
pub use crate::mcp::adapters::register_mcp_formatter;
pub use crate::mcp::adapters::AdapterError;
pub use crate::mcp::adapters::AnnotationMapper;
pub use crate::mcp::adapters::ElicitationApprovalHandler;
pub use crate::mcp::adapters::ErrorMapper;
pub use crate::mcp::adapters::McpErrorFormatter;
pub use crate::mcp::adapters::ModuleIDNormalizer;
pub use crate::mcp::adapters::SchemaConverter;

// ---- Re-exports: config bus -------------------------------------------------
#[cfg(feature = "mcp-host")]
pub use crate::mcp::config::{register_mcp_namespace, MCP_ENV_PREFIX, MCP_NAMESPACE};

// ---- Re-exports: converters -------------------------------------------------
#[cfg(feature = "mcp-openai")]
pub use crate::mcp::converters::openai::{ConvertOptions, ConverterError, OpenAIConverter};
pub use crate::mcp::converters::AnthropicConverter;

// ---- Re-exports: helpers ----------------------------------------------------
pub use crate::mcp::helpers::{
    elicit, report_progress, ElicitResult, MCP_ELICIT_KEY, MCP_PROGRESS_KEY,
};
pub use crate::mcp::multi_round::{MultiRound, MultiRoundContext, MultiRoundOutcome};

// ---- Re-exports: constants --------------------------------------------------
// Match top-level surface of apcore-mcp-python (REGISTRY_EVENTS, ERROR_CODES,
// MODULE_ID_PATTERN, APCORE_META_TOOL_PREFIX) and apcore-mcp-typescript
// (REGISTRY_EVENTS, ErrorCodes, MODULE_ID_PATTERN, APCORE_EVENTS,
// APCORE_META_TOOL_PREFIX).
//
// `apcore_events`: re-exported for cross-SDK parity with Python `apcore_mcp.APCORE_EVENTS`
// and TypeScript `APCORE_EVENTS`. Has no internal callers in this crate; do not delete.
pub use crate::mcp::constants::{apcore_events, ErrorCode, RegistryEvent, MODULE_ID_PATTERN};

// `APCORE_META_TOOL_PREFIX`: the `"__apcore_"` namespace reserved for
// apcore-mcp meta-tools. Re-exported under the cross-SDK canonical name
// while the internal short name `META_TOOL_PREFIX` remains for backwards
// compatibility with existing call sites inside this crate. [A-001]
pub use crate::mcp::server::async_task_bridge::META_TOOL_PREFIX as APCORE_META_TOOL_PREFIX;

// [D1-002] Cross-SDK parity: Python and TypeScript expose
// `AsyncTaskBridge` and `META_TOOL_NAMES` at their package top level.
// Re-export the same surface here so consumers of all three SDKs see a
// uniform public API.
pub use crate::mcp::server::async_task_bridge::{
    AsyncTaskBridge, META_TOOL_CANCEL, META_TOOL_LIST, META_TOOL_PREVIEW, META_TOOL_STATUS,
    META_TOOL_SUBMIT,
};

/// Names of all apcore-mcp meta-tools (the `__apcore_*` reserved
/// namespace). Mirrors `META_TOOL_NAMES` in the Python and TypeScript
/// SDKs.
pub const META_TOOL_NAMES: [&str; 5] = [
    META_TOOL_SUBMIT,
    META_TOOL_STATUS,
    META_TOOL_CANCEL,
    META_TOOL_LIST,
    META_TOOL_PREVIEW,
];

// ---- Re-exports: approval store & bridge ------------------------------------
pub use crate::mcp::adapters::GovernedStorageBackedApprovalHandler;
pub use crate::mcp::adapters::StorageBackedApprovalHandler;
pub use crate::mcp::approval_store::{
    ApprovalRecord, ApprovalStatus, ApprovalStore, InMemoryApprovalStore,
};
pub use crate::mcp::server::approval_bridge::{ApprovalBridge, APPROVAL_META_TOOL_NAMES};
