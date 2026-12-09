//! Host-supplied `MiddlewareFactoryRegistry` for declarative YAML middleware chains.
//!
//! Strictly decoupled from `apcore_kit::runtime` — `config` owns only schema parsing
//! and this factory registry; `runtime` exports dependency-free factory callbacks, and
//! `app` (or the host) registers them at assembly time (0.3-layer-architecture.md §4.2.4).

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map, Value};

use apcore::errors::{ErrorCode, ModuleError};
use apcore::middleware::Middleware;

pub type MiddlewareFactory =
    Box<dyn Fn(&Value) -> Result<Arc<dyn Middleware>, ModuleError> + Send + Sync>;

/// Registry mapping declarative middleware `type` names to host-supplied builder callbacks.
#[derive(Default)]
pub struct MiddlewareFactoryRegistry {
    factories: HashMap<String, MiddlewareFactory>,
}

impl std::fmt::Debug for MiddlewareFactoryRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MiddlewareFactoryRegistry")
            .field("types", &self.list_types())
            .finish()
    }
}

impl MiddlewareFactoryRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        type_name: impl Into<String>,
        factory: MiddlewareFactory,
    ) -> Result<(), ModuleError> {
        let name = type_name.into().trim().to_string();
        if name.is_empty() {
            return Err(ModuleError::new(
                ErrorCode::ConfigInvalid,
                "Middleware factory type_name must be a non-empty string",
            ));
        }
        self.factories.insert(name, factory);
        Ok(())
    }

    pub fn register_many(
        &mut self,
        factories: HashMap<String, MiddlewareFactory>,
    ) -> Result<(), ModuleError> {
        for (name, factory) in factories {
            self.register(name, factory)?;
        }
        Ok(())
    }

    pub fn unregister(&mut self, type_name: &str) -> bool {
        self.factories.remove(type_name).is_some()
    }

    #[must_use]
    pub fn has(&self, type_name: &str) -> bool {
        self.factories.contains_key(type_name)
    }

    #[must_use]
    pub fn list_types(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.factories.keys().cloned().collect();
        keys.sort();
        keys
    }

    pub fn build(&self, entry: &Value) -> Result<Arc<dyn Middleware>, ModuleError> {
        let Some(obj) = entry.as_object() else {
            return Err(ModuleError::new(
                ErrorCode::ConfigInvalid,
                "Middleware config entry must be a mapping",
            ));
        };
        let Some(type_name) = obj.get("type").and_then(Value::as_str).map(str::trim) else {
            return Err(ModuleError::new(
                ErrorCode::ConfigInvalid,
                "Middleware config entry must specify a non-empty string 'type'",
            ));
        };
        if type_name.is_empty() {
            return Err(ModuleError::new(
                ErrorCode::ConfigInvalid,
                "Middleware config entry must specify a non-empty string 'type'",
            ));
        }
        let Some(factory) = self.factories.get(type_name) else {
            return Err(ModuleError::new(
                ErrorCode::ConfigInvalid,
                format!(
                    "Unknown middleware type '{type_name}'. Registered types: {:?}",
                    self.list_types()
                ),
            ));
        };
        let mut params = Map::new();
        for (k, v) in obj {
            if k != "type" {
                params.insert(k.clone(), v.clone());
            }
        }
        factory(&Value::Object(params))
    }

    pub fn build_chain(&self, entries: &[Value]) -> Result<Vec<Arc<dyn Middleware>>, ModuleError> {
        entries.iter().map(|entry| self.build(entry)).collect()
    }
}
