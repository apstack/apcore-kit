//! Host-supplied `MiddlewareFactoryRegistry` for declarative YAML middleware chains.
//!
//! Strictly decoupled from `apcore_kit::runtime` — `config` owns only schema parsing
//! and this factory registry; `runtime` exports dependency-free factory callbacks, and
//! `app` (or the host) registers them at assembly time (0.3-layer-architecture.md §4.2.4).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use apcore::errors::{ErrorCode, ModuleError};
use apcore::middleware::{Middleware, OnErrorOutcome};
use apcore::Context;

/// A declarative middleware entry whose parameters are interpreted by its host factory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MiddlewareConfig {
    #[serde(rename = "type")]
    pub type_name: String,
    #[serde(flatten)]
    pub parameters: Map<String, Value>,
}

/// The top-level `middleware` sequence accepted by a host.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MiddlewareChainConfig {
    #[serde(default)]
    pub middleware: Vec<MiddlewareConfig>,
}

impl MiddlewareChainConfig {
    pub fn from_yaml(source: &str) -> Result<Self, ModuleError> {
        serde_yaml_ng::from_str(source).map_err(|error| {
            ModuleError::new(
                ErrorCode::PipelineConfigInvalid,
                format!("Invalid middleware YAML: {error}"),
            )
        })
    }

    pub fn from_json(source: &str) -> Result<Self, ModuleError> {
        serde_json::from_str(source).map_err(ModuleError::from)
    }
}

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
                ErrorCode::official("CONFIG_INVALID"),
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
                ErrorCode::official("CONFIG_INVALID"),
                "Middleware config entry must be a mapping",
            ));
        };
        let Some(type_name) = obj.get("type").and_then(Value::as_str) else {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                "Middleware config entry must specify a non-empty string 'type'",
            ));
        };
        let mut params = obj.clone();
        params.remove("type");
        self.build_entry(type_name, params)
    }

    fn build_entry(
        &self,
        type_name: &str,
        parameters: Map<String, Value>,
    ) -> Result<Arc<dyn Middleware>, ModuleError> {
        let type_name = type_name.trim();
        if type_name.is_empty() {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                "Middleware config entry must specify a non-empty string 'type'",
            ));
        }
        if type_name == "custom" {
            let handler = parameters
                .get("handler")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::official("CONFIG_INVALID"),
                        "Custom middleware requires a 'handler'",
                    )
                })?;
            let priority: Option<u16> = parameters
                .get("priority")
                .filter(|value| !value.is_null())
                .map(|value| serde_json::from_value(value.clone()))
                .transpose()
                .map_err(|error| {
                    ModuleError::new(
                        ErrorCode::official("CONFIG_INVALID"),
                        format!("Invalid middleware priority: {error}"),
                    )
                })?;
            let factory = self.factory(handler)?;
            let middleware = factory(parameters.get("config").unwrap_or(&Value::Null))?;
            if let Some(priority) = priority {
                return Ok(Arc::new(PriorityOverride {
                    middleware,
                    priority,
                }));
            }
            return Ok(middleware);
        }
        self.factory(type_name)?(&Value::Object(parameters))
    }

    fn factory(&self, type_name: &str) -> Result<&MiddlewareFactory, ModuleError> {
        self.factories.get(type_name).ok_or_else(|| {
            ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!(
                    "Unknown middleware type '{type_name}'. Registered types: {:?}",
                    self.list_types()
                ),
            )
        })
    }

    pub fn build_configured_chain(
        &self,
        config: MiddlewareChainConfig,
    ) -> Result<Vec<Arc<dyn Middleware>>, ModuleError> {
        config
            .middleware
            .into_iter()
            .map(|entry| self.build_entry(&entry.type_name, entry.parameters))
            .collect()
    }

    pub fn build_chain(&self, entries: &[Value]) -> Result<Vec<Arc<dyn Middleware>>, ModuleError> {
        entries.iter().map(|entry| self.build(entry)).collect()
    }
}

#[derive(Debug)]
struct PriorityOverride {
    middleware: Arc<dyn Middleware>,
    priority: u16,
}

#[async_trait]
impl Middleware for PriorityOverride {
    fn name(&self) -> &str {
        self.middleware.name()
    }

    fn priority(&self) -> u16 {
        self.priority
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        self.middleware.as_any()
    }

    async fn before(
        &self,
        module_id: &str,
        inputs: Value,
        context: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        self.middleware.before(module_id, inputs, context).await
    }

    async fn after(
        &self,
        module_id: &str,
        inputs: Value,
        output: Value,
        context: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        self.middleware
            .after(module_id, inputs, output, context)
            .await
    }

    async fn on_error(
        &self,
        module_id: &str,
        inputs: Value,
        error: &ModuleError,
        context: &Context<Value>,
    ) -> Result<Option<Value>, ModuleError> {
        self.middleware
            .on_error(module_id, inputs, error, context)
            .await
    }

    async fn on_error_outcome(
        &self,
        module_id: &str,
        inputs: Value,
        error: &ModuleError,
        context: &Context<Value>,
    ) -> Result<Option<OnErrorOutcome>, ModuleError> {
        self.middleware
            .on_error_outcome(module_id, inputs, error, context)
            .await
    }
}
