//! In-memory and YAML/ENV Configuration Bus for `apcore_kit::config`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use apcore::errors::{ErrorCode, ModuleError};
use serde_json::{json, Map, Value};

const PATH_TYPED_KEYS: &[&str] = &[
    "acl.root",
    "bindings.dir",
    "extensions.root",
    "extensions.roots[]",
    "id_map.overrides",
    "schema.root",
];

const RESERVED_NAMESPACES: &[&str] = &[
    "_config",
    "apcore",
    "acl",
    "bindings",
    "executor",
    "extensions",
    "id_map",
    "logging",
    "observability",
    "pipeline",
    "project",
    "schema",
    "security",
    "stream",
    "sys_modules",
    "validation",
    "version",
];

fn default_data() -> Value {
    json!({
        "extensions": {
            "root": "./extensions",
            "auto_discover": true,
            "max_depth": 8,
            "follow_symlinks": false
        },
        "schema": {
            "root": "./schemas",
            "strategy": "yaml_first",
            "max_ref_depth": 32
        },
        "acl": {
            "root": "./acl",
            "default_effect": "deny"
        },
        "executor": {
            "default_timeout": 30_000,
            "global_timeout": 60_000,
            "max_call_depth": 32,
            "max_module_repeat": 3
        },
        "sys_modules": {
            "enabled": false
        },
        "observability": {
            "tracing": {
                "enabled": false,
                "sampling_rate": 1.0,
                "strategy": "full",
                "exporter": "stdout",
                "otlp_endpoint": null
            },
            "metrics": { "enabled": false }
        },
        "stream": {
            "max_merge_depth": 32
        },
        "validation": {
            "binding": { "version_require_semver": false }
        },
        "bindings": {
            "dir": "./bindings",
            "pattern": "*.binding.yaml"
        }
    })
}

fn deep_merge(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                if let Some(existing) = b.get_mut(&k) {
                    deep_merge(existing, v);
                } else {
                    b.insert(k, v);
                }
            }
        }
        (b, o) => *b = o,
    }
}

fn parse_env_scalar(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed == "true" {
        return Value::Bool(true);
    }
    if trimmed == "false" {
        return Value::Bool(false);
    }
    if trimmed == "null" {
        return Value::Null;
    }
    if let Ok(i) = trimmed.parse::<i64>() {
        return Value::Number(i.into());
    }
    if let Ok(f) = trimmed.parse::<f64>() {
        if let Some(n) = serde_json::Number::from_f64(f) {
            return Value::Number(n);
        }
    }
    Value::String(raw.to_string())
}

/// Environment-variable style for a registered namespace.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EnvStyle {
    Nested,
    Flat,
    #[default]
    Auto,
}

/// Registration descriptor for a host namespace.
#[derive(Debug, Clone, Default)]
pub struct NamespaceRegistration {
    pub name: String,
    pub env_prefix: Option<String>,
    pub defaults: Option<Value>,
    pub schema: Option<Value>,
    pub env_style: EnvStyle,
    pub max_depth: usize,
    pub env_map: Option<HashMap<String, String>>,
}

/// Self-contained configuration bus supporting YAML loading, `APCORE_*` env overrides,
/// dot-path reads/writes, and namespace registration.
#[derive(Debug, Clone)]
pub struct Config {
    data: Value,
    namespaces: HashMap<String, Value>,
    project_root: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

impl Config {
    #[must_use]
    pub fn new() -> Self {
        Self {
            data: default_data(),
            namespaces: HashMap::new(),
            project_root: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }

    #[must_use]
    pub fn from_value(overlay: Value) -> Self {
        let mut data = default_data();
        deep_merge(&mut data, overlay);
        Self {
            data,
            namespaces: HashMap::new(),
            project_root: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    }

    #[must_use]
    pub fn path_typed_keys() -> HashSet<&'static str> {
        PATH_TYPED_KEYS.iter().copied().collect()
    }

    #[must_use]
    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    #[must_use]
    pub fn with_project_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.project_root = root.into();
        self
    }

    #[must_use]
    pub fn resolve_path(&self, key: &str) -> Option<PathBuf> {
        let raw = self.get(key)?.as_str()?;
        if raw.is_empty() {
            return None;
        }
        let p = Path::new(raw);
        Some(if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.project_root.join(p)
        })
    }

    pub fn load_from_path(
        path: Option<&Path>,
        env: Option<&HashMap<String, String>>,
    ) -> Result<Self, ModuleError> {
        let mut cfg = if let Some(p) = path {
            if !p.exists() {
                return Err(ModuleError::new(
                    ErrorCode::ConfigNotFound,
                    format!("Configuration file not found: {}", p.display()),
                ));
            }
            let raw = std::fs::read_to_string(p).map_err(|e| {
                ModuleError::new(
                    ErrorCode::ConfigInvalid,
                    format!("Failed to read config file {}: {e}", p.display()),
                )
            })?;
            let parsed: Value = serde_yaml_ng::from_str(&raw).map_err(|e| {
                ModuleError::new(
                    ErrorCode::ConfigInvalid,
                    format!("Invalid YAML in {}: {e}", p.display()),
                )
            })?;
            if !parsed.is_null() && !parsed.is_object() {
                return Err(ModuleError::new(
                    ErrorCode::ConfigInvalid,
                    "Configuration document root must be a YAML mapping",
                ));
            }
            let base = if parsed.is_object() {
                Self::from_value(parsed)
            } else {
                Self::new()
            };
            let abs_path = if p.is_absolute() {
                p.to_path_buf()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(p)
            };
            if let Some(parent) = abs_path.parent() {
                base.with_project_root(parent)
            } else {
                base
            }
        } else {
            Self::new()
        };

        if let Some(vars) = env {
            for (k, v) in vars {
                if !k.starts_with("APCORE_") || k == "APCORE_CONFIG_FILE" {
                    continue;
                }
                let dot_path = k["APCORE_".len()..].to_lowercase().replace("__", ".");
                if dot_path == "extensions.roots" {
                    continue;
                }
                if !dot_path.is_empty() {
                    cfg.set(&dot_path, parse_env_scalar(v))?;
                }
            }
        }
        Ok(cfg)
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        let mut cur = &self.data;
        for part in key.split('.') {
            cur = cur.as_object()?.get(part)?;
        }
        Some(cur)
    }

    pub fn set(&mut self, key: &str, value: Value) -> Result<(), ModuleError> {
        let parts: Vec<&str> = key.split('.').collect();
        if parts.is_empty() || parts.iter().any(|p| p.is_empty()) {
            return Err(ModuleError::new(
                ErrorCode::ConfigInvalid,
                format!("Invalid configuration key: '{key}'"),
            ));
        }
        let mut cur = &mut self.data;
        for part in &parts[..parts.len() - 1] {
            if !cur.is_object() {
                *cur = Value::Object(Map::new());
            }
            let obj = cur.as_object_mut().expect("object guaranteed");
            if !obj.get(*part).is_some_and(Value::is_object) {
                obj.insert((*part).to_string(), Value::Object(Map::new()));
            }
            cur = obj.get_mut(*part).expect("inserted above");
        }
        if let Some(obj) = cur.as_object_mut() {
            obj.insert(parts[parts.len() - 1].to_string(), value);
        }
        Ok(())
    }

    pub fn register_namespace(
        &mut self,
        name: impl Into<String>,
        defaults: Value,
    ) -> Result<(), ModuleError> {
        let normalized = name.into().trim().to_lowercase();
        if normalized.is_empty() {
            return Err(ModuleError::new(
                ErrorCode::ConfigInvalid,
                "Namespace name must be non-empty",
            ));
        }
        if RESERVED_NAMESPACES.contains(&normalized.as_str()) {
            return Err(ModuleError::new(
                ErrorCode::ConfigNamespaceReserved,
                format!("Namespace '{normalized}' is reserved"),
            ));
        }
        if self.namespaces.contains_key(&normalized) {
            return Err(ModuleError::new(
                ErrorCode::ConfigNamespaceDuplicate,
                format!("Namespace '{normalized}' is already registered"),
            ));
        }
        self.namespaces.insert(normalized.clone(), defaults.clone());
        if let Some(obj) = self.data.as_object_mut() {
            obj.entry(normalized).or_insert(defaults);
        }
        Ok(())
    }

    /// Load the configuration file named by `APCORE_CONFIG_FILE`, if any.
    ///
    /// # Errors
    ///
    /// Returns a [`ModuleError`] when the configured file exists but is not a
    /// valid YAML mapping.
    pub fn discover() -> Result<Self, ModuleError> {
        let Some(path) = std::env::var("APCORE_CONFIG_FILE")
            .ok()
            .filter(|p| !p.is_empty())
        else {
            return Ok(Self::new());
        };
        let path = PathBuf::from(path);
        if !path.exists() {
            return Ok(Self::new());
        }
        let raw = std::fs::read_to_string(&path).map_err(|error| {
            ModuleError::new(
                ErrorCode::ConfigNotFound,
                format!("Failed to read config file '{}': {error}", path.display()),
            )
        })?;
        let parsed: Value = serde_yaml_ng::from_str(&raw).map_err(|error| {
            ModuleError::new(
                ErrorCode::ConfigInvalid,
                format!("Invalid YAML in '{}': {error}", path.display()),
            )
        })?;
        if !parsed.is_object() {
            return Err(ModuleError::new(
                ErrorCode::ConfigInvalid,
                "Configuration document root must be a YAML mapping",
            ));
        }
        let root = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Ok(Self::from_value(parsed).with_project_root(root))
    }

    pub fn register_namespace_full(
        &mut self,
        registration: NamespaceRegistration,
    ) -> Result<(), ModuleError> {
        let defaults = registration.defaults.unwrap_or(Value::Object(Map::new()));
        self.register_namespace(registration.name, defaults)
    }

    #[must_use]
    pub fn registered_namespaces(&self) -> Vec<&str> {
        self.namespaces.keys().map(String::as_str).collect()
    }

    #[must_use]
    pub fn as_value(&self) -> &Value {
        &self.data
    }
}
