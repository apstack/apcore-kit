//! APCore application toolkit: Core re-export plus Toolkit, MCP, A2A, and CLI
//! integrations for the [APCore runtime](https://crates.io/crates/apcore).
//!
//! [`core`] re-exports the `apcore` crate, so a crate that depends on this Kit
//! alone can use Core without adding `apcore` to its own manifest. Enable
//! `mcp`, `a2a`, or `cli` (or `all`) for the integrations.
//!
//! Inside this crate, write `::core::...` for the standard library's `core`
//! module: the re-export below shadows the bare `core` path at this level.

/// The APCore crate, re-exported under a short name.
///
/// Every item is the upstream Core item, so types and runtime state are shared
/// with code that depends on `apcore` directly. Core remains the canonical path
/// for crates that only need the runtime.
pub use apcore as core;

pub mod exact_probe;

// Share a tracing callsite per module and level for message-only diagnostics.
// Events with structured fields keep their original callsites.
#[cfg(any(feature = "toolkit", feature = "cli", feature = "mcp"))]
macro_rules! surface_message_loggers {
    ($($writer:ident => $level:ident),+ $(,)?) => {
        $(
            fn $writer(message: std::fmt::Arguments<'_>) {
                ::tracing::$level!("{message}");
            }
        )+
    };
}

#[allow(dead_code)]
mod physical_path;

#[cfg(feature = "a2a")]
pub mod a2a;
#[cfg(feature = "app")]
pub mod app;
#[cfg(feature = "cli")]
pub mod cli;
#[cfg(feature = "config")]
pub mod config;
#[cfg(any(feature = "mcp", feature = "a2a"))]
mod internal;
#[cfg(feature = "mcp")]
pub mod mcp;
#[cfg(feature = "ops")]
pub mod ops;
#[cfg(feature = "runtime")]
pub mod runtime;
#[cfg(any(feature = "a2a", feature = "mcp", feature = "toolkit"))]
mod schema_projection;
#[cfg(any(feature = "mcp", feature = "toolkit"))]
mod schema_validation;
#[cfg(any(feature = "toolkit", feature = "cli"))]
#[cfg_attr(not(feature = "toolkit"), allow(dead_code))]
mod surface_format;
#[cfg(any(feature = "mcp", feature = "toolkit", feature = "cli"))]
mod tabular;
#[cfg(any(feature = "mcp", feature = "runtime"))]
mod task_management;
#[cfg(feature = "toolkit")]
pub mod toolkit;

// Run conformance fixtures against the prototype without shipping a Packs API.
#[cfg(test)]
mod packs;
#[cfg(test)]
#[path = "../tests/toolkit/pack_canonical_json_conformance.rs"]
mod toolkit_pack_canonical_json_conformance;

#[cfg(test)]
#[path = "../tests/toolkit/pack_ed25519_conformance.rs"]
mod toolkit_pack_ed25519_conformance;

#[cfg(test)]
#[path = "../tests/toolkit/pack_archive_conformance.rs"]
mod toolkit_pack_archive_conformance;

#[cfg(test)]
#[path = "../tests/toolkit/pack_anti_rollback_conformance.rs"]
mod toolkit_pack_anti_rollback_conformance;

#[cfg(all(test, feature = "mcp", feature = "cli"))]
#[path = "../tests/schema_retrieval.rs"]
mod schema_retrieval_tests;
#[cfg(test)]
#[path = "../tests/toolkit/pack_lifecycle_conformance.rs"]
mod toolkit_pack_lifecycle_conformance;
