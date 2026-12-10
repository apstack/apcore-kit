//! Shared fixture locator and probe module for the migrated
//! `conformance/toolkit/fixtures` drivers.
//!
//! `$CONFORMANCE_FIXTURES` (a directory) overrides the repository checkout.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};

use apcore::context::Context;
use apcore::errors::ModuleError;
use apcore::module::Module;

#[must_use]
pub fn fixtures_dir() -> PathBuf {
    std::env::var_os("CONFORMANCE_FIXTURES").map_or_else(
        || PathBuf::from(env!("APCORE_KIT_FIXTURE_ROOT")).join("conformance/toolkit/fixtures"),
        PathBuf::from,
    )
}

#[must_use]
pub fn fixture_path(name: &str) -> PathBuf {
    fixtures_dir().join(name)
}

#[must_use]
pub fn load_json(name: &str) -> Value {
    let path = fixture_path(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|error| panic!("{} parses as JSON: {error}", path.display()))
}

#[must_use]
pub fn load_text(name: &str) -> String {
    let path = fixture_path(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()))
}

/// A trivial `Module` used as the factory product for discovery fixtures. The
/// discovery drivers assert the module IDs produced, not the module behaviour.
#[derive(Debug)]
pub struct ProbeModule;

#[async_trait]
impl Module for ProbeModule {
    fn input_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn output_schema(&self) -> Value {
        json!({"type": "object"})
    }
    fn description(&self) -> &'static str {
        "discovery probe module"
    }
    async fn execute(&self, _inputs: Value, _ctx: &Context<Value>) -> Result<Value, ModuleError> {
        Ok(json!({"ok": true}))
    }
}

#[must_use]
pub fn probe_module() -> Arc<dyn Module> {
    Arc::new(ProbeModule)
}
