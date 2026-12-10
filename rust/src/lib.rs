//! APCore application toolkit: Core re-export plus Toolkit, MCP, A2A, and CLI
//! integrations for the [APCore runtime](https://crates.io/crates/apcore).
//!
//! [`core`] re-exports the `apcore` crate, so a crate that depends on this Kit
//! alone can use Core without adding `apcore` to its own manifest. Enable the
//! `core-*` features to switch on Core capabilities; enable `mcp`, `a2a`, or
//! `cli` (or `all`) for the integrations.
//!
//! Inside this crate, write `::core::...` for the standard library's `core`
//! module: the re-export below shadows the bare `core` path at this level.

/// The APCore crate, re-exported under a short name.
///
/// Every item is the upstream Core item, so types and runtime state are shared
/// with code that depends on `apcore` directly. Core remains the canonical path
/// for crates that only need the runtime.
pub use apcore as core;

// Share a tracing callsite per module and level for message-only diagnostics.
// Events with structured fields keep their original callsites.
macro_rules! surface_message_loggers {
    ($($writer:ident => $level:ident),+ $(,)?) => {
        $(
            fn $writer(message: std::fmt::Arguments<'_>) {
                ::tracing::$level!("{message}");
            }
        )+
    };
}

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
#[cfg(feature = "toolkit")]
pub mod toolkit;

pub mod packs;
#[cfg(all(test, feature = "mcp", feature = "cli"))]
#[path = "../tests/schema_retrieval.rs"]
mod schema_retrieval_tests;
