//! In-memory and YAML/ENV Configuration Bus for `apcore_kit::config`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use apcore::errors::{ErrorCode, ModuleError};
use serde_json::{json, Map, Value};

const LEGACY_DOCUMENT_VERSION: &str = "1.66.0";
const CURRENT_DOCUMENT_VERSION: &str = "2.1.0";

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
    "obs",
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

pub(crate) fn negotiate_document_version(declaration: &str) -> Result<(), ModuleError> {
    let declaration = declaration.trim();
    let normalized;
    let declaration = if declaration.split('.').count() == 2 {
        normalized = format!("{declaration}.0");
        normalized.as_str()
    } else {
        declaration
    };
    let supported = if declaration.starts_with("1.") {
        LEGACY_DOCUMENT_VERSION
    } else {
        CURRENT_DOCUMENT_VERSION
    };
    apcore::negotiate_version(declaration, supported).map(|_| ())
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

fn write_setting(tree: &mut Value, parts: &[&str], value: Value) {
    let (key, parents) = parts.split_last().expect("validated setting path");
    let mut node = tree;
    for parent in parents {
        if !node.is_object() {
            *node = json!({});
        }
        node = node
            .as_object_mut()
            .expect("mapping")
            .entry(*parent)
            .or_insert(Value::Null);
    }
    if !node.is_object() {
        *node = json!({});
    }
    node.as_object_mut()
        .expect("mapping")
        .insert((*key).into(), value);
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

fn path_env_key(suffix: &str, legacy_key: &str) -> Option<&'static str> {
    PATH_TYPED_KEYS.iter().copied().find(|key| {
        let key = key.trim_end_matches("[]");
        key == legacy_key
            || key
                .replace('_', "__")
                .replace('.', "_")
                .eq_ignore_ascii_case(suffix)
    })
}

fn nested_env_path(suffix: &str, max_depth: usize) -> String {
    let lower = suffix.to_lowercase();
    let mut chars = lower.chars().peekable();
    let mut separators_left = max_depth.saturating_sub(1);
    let mut path = String::with_capacity(lower.len());
    while let Some(ch) = chars.next() {
        if ch == '_' && chars.next_if_eq(&'_').is_some() {
            path.push('_');
        } else if ch == '_' && separators_left != 0 {
            path.push('.');
            separators_left -= 1;
        } else {
            path.push(ch);
        }
    }
    path
}

fn match_env_suffix(suffix: &str, defaults: &Value, depth: usize) -> Option<String> {
    let keys = defaults.as_object()?;
    if keys.contains_key(suffix) {
        return Some(suffix.into());
    }
    if depth <= 1 {
        return None;
    }
    suffix.match_indices('_').find_map(|(split, _)| {
        let key = &suffix[..split];
        match_env_suffix(&suffix[split + 1..], keys.get(key)?, depth - 1)
            .map(|tail| format!("{key}.{tail}"))
    })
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

impl NamespaceRegistration {
    fn env_path(&self, suffix: &str) -> String {
        let depth = if self.max_depth == 0 {
            5
        } else {
            self.max_depth
        };
        match self.env_style {
            EnvStyle::Flat => suffix.to_lowercase(),
            EnvStyle::Nested => nested_env_path(suffix, depth),
            EnvStyle::Auto => self
                .defaults
                .as_ref()
                .and_then(|defaults| match_env_suffix(&suffix.to_lowercase(), defaults, depth))
                .unwrap_or_else(|| nested_env_path(suffix, depth)),
        }
    }
}

/// Self-contained configuration bus supporting YAML loading, `APCORE_*` env overrides,
/// dot-path reads/writes, and namespace registration.
#[derive(Debug, Clone)]
pub struct Config {
    data: Value,
    declared: Value,
    namespaces: HashMap<String, NamespaceRegistration>,
    env_map: HashMap<String, String>,
    namespaced: bool,
    project_root: PathBuf,
    source_path: Option<PathBuf>,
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
            data: super::schemas::canonical_defaults(),
            declared: json!({}),
            namespaces: HashMap::new(),
            env_map: HashMap::new(),
            namespaced: false,
            project_root: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            source_path: None,
        }
    }

    #[must_use]
    pub fn from_value(overlay: Value) -> Self {
        let mut config = Self::new();
        config.declared = overlay.clone();
        deep_merge(&mut config.data, overlay);
        config
    }

    #[must_use]
    pub fn path_typed_keys() -> HashSet<&'static str> {
        PATH_TYPED_KEYS.iter().copied().collect()
    }

    #[must_use]
    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    /// The absolute path used to open the configuration document, when file-backed.
    #[must_use]
    pub fn source_path(&self) -> Option<&Path> {
        self.source_path.as_deref()
    }

    #[must_use]
    pub fn with_project_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.project_root = root.into();
        self
    }

    #[must_use]
    pub fn resolve_path(&self, key: &str) -> Option<PathBuf> {
        let raw = self.get(key)?.as_str()?;
        self.resolve_path_value(raw)
    }

    pub(crate) fn resolve_path_value(&self, raw: &str) -> Option<PathBuf> {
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

    /// Resolve the configured extension roots in declaration order.
    #[must_use]
    pub fn extension_roots(&self) -> Vec<PathBuf> {
        if let Some(entries) = self.get("extensions.roots").and_then(Value::as_array) {
            let roots: Vec<_> = entries
                .iter()
                .filter_map(|entry| {
                    let raw = entry.as_str().or_else(|| entry.get("root")?.as_str())?;
                    self.resolve_path_value(raw)
                })
                .collect();
            if !roots.is_empty() {
                return roots;
            }
        }
        self.resolve_path("extensions.root").into_iter().collect()
    }

    pub fn load_from_path(
        path: Option<&Path>,
        env: Option<&HashMap<String, String>>,
    ) -> Result<Self, ModuleError> {
        Self::new().load(path, env)
    }

    /// Load a document and apply environment overrides using this instance's namespace registrations.
    pub fn load(
        mut self,
        path: Option<&Path>,
        env: Option<&HashMap<String, String>>,
    ) -> Result<Self, ModuleError> {
        self.data = super::schemas::canonical_defaults();
        self.declared = json!({});
        self.source_path = None;
        self.namespaced = path.is_none();
        if let Some(p) = path {
            if !p.exists() {
                return Err(ModuleError::new(
                    ErrorCode::official("CONFIG_NOT_FOUND"),
                    format!("Configuration file not found: {}", p.display()),
                ));
            }
            let raw = std::fs::read_to_string(p).map_err(|e| {
                ModuleError::new(
                    ErrorCode::official("CONFIG_INVALID"),
                    format!("Failed to read config file {}: {e}", p.display()),
                )
            })?;
            let mut parsed: Value = serde_yaml_ng::from_str(&raw).map_err(|e| {
                ModuleError::new(
                    ErrorCode::official("CONFIG_INVALID"),
                    format!("Invalid YAML in {}: {e}", p.display()),
                )
            })?;
            if !parsed.is_null() && !parsed.is_object() {
                return Err(ModuleError::new(
                    ErrorCode::official("CONFIG_INVALID"),
                    "Configuration document root must be a YAML mapping",
                ));
            }
            let apcore_namespace = parsed.get("apcore").filter(|section| section.is_object());
            let declared = apcore_namespace.unwrap_or(&parsed);
            if let Some(version) = declared.get("version") {
                let version = version.as_str().ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::VersionIncompatible,
                        "Configuration version must be a string",
                    )
                })?;
                negotiate_document_version(version)?;
            }
            self.namespaced = apcore_namespace.is_some();
            if self.namespaced {
                self.register_builtin_namespaces();
                let root = parsed
                    .as_object_mut()
                    .expect("configuration root is a mapping");
                self.apply_unknown_namespace_policy(root)?;
                let section = root
                    .remove("apcore")
                    .expect("the configuration contains an apcore namespace");
                deep_merge(&mut parsed, section);
                self.seed_namespace_defaults();
            }
            if parsed.is_object() {
                self.declared = parsed.clone();
                deep_merge(&mut self.data, parsed);
            }
            let abs_path = if p.is_absolute() {
                p.to_path_buf()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(p)
            };
            self.project_root = abs_path.parent().unwrap_or(Path::new(".")).to_path_buf();
            self.source_path = Some(abs_path);
        } else {
            self.register_builtin_namespaces();
            self.seed_namespace_defaults();
        }

        if let Some(vars) = env {
            for (variable, value) in vars {
                if variable == "APCORE_CONFIG_FILE" {
                    continue;
                }
                let Some(key) = self.env_path(variable) else {
                    continue;
                };
                self.apply_env_value(variable, &key, value)?;
            }
        }
        if self.data["_config"]["strict"].as_bool() == Some(true) {
            let unknown = super::schemas::unknown_framework_keys(&self.data);
            if !unknown.is_empty() {
                return Err(ModuleError::new(
                    ErrorCode::official("CONFIG_INVALID"),
                    format!("Unknown configuration keys: {}", unknown.join(", ")),
                ));
            }
        }
        let invalid = super::schemas::invalid_config_values(&self.data);
        if !invalid.is_empty() {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                invalid.join("; "),
            ));
        }
        Ok(self)
    }

    fn apply_unknown_namespace_policy(
        &self,
        root: &mut Map<String, Value>,
    ) -> Result<(), ModuleError> {
        let unknown: Vec<_> = root
            .keys()
            .filter(|key| {
                !RESERVED_NAMESPACES.contains(&key.as_str()) && !self.namespaces.contains_key(*key)
            })
            .cloned()
            .collect();
        if unknown.is_empty() {
            return Ok(());
        }
        let settings = root.get("_config").unwrap_or(&Value::Null);
        if settings["strict"].as_bool().unwrap_or(false) {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!(
                    "Unregistered configuration namespaces: {}",
                    unknown.join(", ")
                ),
            ));
        }
        if settings["allow_unknown"].as_bool().unwrap_or(true) {
            tracing::warn!(namespaces = %unknown.join(", "), "Configuration namespaces have no registered validator");
        } else {
            for key in unknown {
                root.remove(&key);
            }
        }
        Ok(())
    }

    fn env_path(&self, variable: &str) -> Option<String> {
        if let Some(path) = self.env_map.get(variable) {
            return Some(path.clone());
        }
        if self.namespaced {
            if let Some(path) = self.namespaces.values().find_map(|registration| {
                let key = registration.env_map.as_ref()?.get(variable)?;
                Some(format!("{}.{key}", registration.name))
            }) {
                return Some(path);
            }
            if let Some((registration, suffix, _)) = self
                .namespaces
                .values()
                .filter_map(|registration| {
                    let prefix = registration.env_prefix.as_deref()?;
                    let suffix = variable.strip_prefix(prefix)?.strip_prefix('_')?;
                    (!suffix.is_empty()).then_some((registration, suffix, prefix.len()))
                })
                .max_by_key(|(_, _, prefix_len)| *prefix_len)
            {
                return Some(format!(
                    "{}.{}",
                    registration.name,
                    registration.env_path(suffix)
                ));
            }
        }
        let suffix = variable
            .strip_prefix("APCORE_")
            .filter(|suffix| !suffix.is_empty())?;
        let legacy_key = suffix.to_lowercase().replace("__", ".");
        if let Some(key) = path_env_key(suffix, &legacy_key) {
            return Some(key.trim_end_matches("[]").into());
        }
        let canonical = nested_env_path(suffix, usize::MAX);
        // Preserve the former Kit spelling for existing fields during the RC.
        if self.get(&canonical).is_none() && self.get(&legacy_key).is_some() {
            return Some(legacy_key);
        }
        Some(canonical)
    }

    fn apply_env_value(
        &mut self,
        variable: &str,
        key: &str,
        value: &str,
    ) -> Result<(), ModuleError> {
        let canonical = key.strip_prefix("apcore.").unwrap_or(key);
        if canonical == "extensions.roots" {
            return Ok(());
        }
        if PATH_TYPED_KEYS.contains(&canonical) {
            if value.is_empty() {
                tracing::warn!(env = variable, key, "Ignoring an empty path override");
                return Ok(());
            }
            return self.set(key, Value::String(value.into()));
        }
        self.set(key, parse_env_scalar(value))
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.key_path(key)
            .split('.')
            .try_fold(&self.data, |node, part| node.get(part))
    }

    /// Read a supplied setting before namespace and canonical defaults.
    #[must_use]
    pub fn get_declared(&self, key: &str) -> Option<&Value> {
        self.key_path(key)
            .split('.')
            .try_fold(&self.declared, |node, part| node.get(part))
    }

    fn key_path<'a>(&self, key: &'a str) -> &'a str {
        if self.namespaced {
            key.strip_prefix("apcore.").unwrap_or(key)
        } else {
            key
        }
    }

    pub fn set(&mut self, key: &str, value: Value) -> Result<(), ModuleError> {
        let key = self.key_path(key);
        let parts: Vec<&str> = key.split('.').collect();
        if parts.iter().any(|p| p.is_empty()) {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!("Invalid configuration key: '{key}'"),
            ));
        }
        write_setting(&mut self.declared, &parts, value.clone());
        write_setting(&mut self.data, &parts, value);
        Ok(())
    }

    pub fn register_namespace(
        &mut self,
        name: impl Into<String>,
        defaults: Value,
    ) -> Result<(), ModuleError> {
        self.register_namespace_full(NamespaceRegistration {
            name: name.into(),
            defaults: Some(defaults),
            ..NamespaceRegistration::default()
        })
    }

    pub fn register_namespace_full(
        &mut self,
        mut registration: NamespaceRegistration,
    ) -> Result<(), ModuleError> {
        let normalized = registration.name.trim().to_lowercase();
        if normalized.is_empty() {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                "Namespace name must be non-empty",
            ));
        }
        if RESERVED_NAMESPACES.contains(&normalized.as_str())
            || registration.env_prefix.as_deref() == Some("APCORE")
        {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_NAMESPACE_RESERVED"),
                format!("Namespace '{normalized}' is reserved"),
            ));
        }
        if self.namespaces.contains_key(&normalized) {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_NAMESPACE_DUPLICATE"),
                format!("Namespace '{normalized}' is already registered"),
            ));
        }
        let prefix = registration
            .env_prefix
            .get_or_insert_with(|| normalized.to_uppercase().replace('-', "_"));
        if self
            .namespaces
            .values()
            .any(|current| current.env_prefix.as_ref() == Some(prefix))
        {
            return Err(ModuleError::config_env_prefix_conflict(prefix));
        }
        if let Some(env_map) = &registration.env_map {
            self.check_env_map(env_map)?;
        }
        if let Some(obj) = self.data.as_object_mut() {
            obj.entry(normalized.clone())
                .or_insert_with(|| registration.defaults.clone().unwrap_or_else(|| json!({})));
        }
        registration.name = normalized.clone();
        self.namespaces.insert(normalized, registration);
        Ok(())
    }

    pub fn register_env_map(
        &mut self,
        mapping: HashMap<String, String>,
    ) -> Result<(), ModuleError> {
        self.check_env_map(&mapping)?;
        self.env_map.extend(mapping);
        Ok(())
    }

    fn check_env_map(&self, mapping: &HashMap<String, String>) -> Result<(), ModuleError> {
        for variable in mapping.keys() {
            if self.env_map.contains_key(variable) {
                return Err(ModuleError::config_env_map_conflict(variable, "global"));
            }
            for registration in self.namespaces.values() {
                if registration
                    .env_map
                    .as_ref()
                    .is_some_and(|map| map.contains_key(variable))
                {
                    return Err(ModuleError::config_env_map_conflict(
                        variable,
                        &registration.name,
                    ));
                }
            }
        }
        Ok(())
    }

    fn seed_namespace_defaults(&mut self) {
        for registration in self.namespaces.values() {
            let defaults = registration.defaults.clone().unwrap_or_else(|| json!({}));
            deep_merge(&mut self.data[&registration.name], defaults);
        }
    }

    fn register_builtin_namespaces(&mut self) {
        for (name, prefix) in [
            ("observability", "APCORE_OBSERVABILITY"),
            ("sys_modules", "APCORE_SYS"),
            ("obs", "APCORE_OBS"),
        ] {
            // An explicit host registration owns its prefix before defaults are installed.
            if self
                .namespaces
                .values()
                .any(|registration| registration.env_prefix.as_deref() == Some(prefix))
            {
                continue;
            }
            self.namespaces.insert(
                name.into(),
                NamespaceRegistration {
                    name: name.into(),
                    env_prefix: Some(prefix.into()),
                    defaults: super::schemas::namespace_defaults(name),
                    ..NamespaceRegistration::default()
                },
            );
        }
    }

    /// Load the first configured document in the project and user search order.
    /// A user-level document supplies defaults relative to the current project.
    ///
    /// # Errors
    ///
    /// Returns a [`ModuleError`] when the selected configuration cannot be loaded.
    pub fn discover() -> Result<Self, ModuleError> {
        Self::new().discover_registered()
    }

    /// Discover a document using this instance's namespace registrations.
    pub fn discover_registered(self) -> Result<Self, ModuleError> {
        let env = std::env::vars_os()
            .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
            .collect();
        if let Some(path) = std::env::var_os("APCORE_CONFIG_FILE").filter(|path| !path.is_empty()) {
            return self.load(Some(Path::new(&path)), Some(&env));
        }
        let project_file = ["project.yaml", "project.yml", "apcore.yaml", "apcore.yml"]
            .into_iter()
            .map(Path::new)
            .find(|path| path.exists());
        if let Some(path) = project_file {
            return self.load(Some(path), Some(&env));
        }
        if let Some(path) = std::env::var_os("HOME")
            .map(PathBuf::from)
            .and_then(|home| {
                let platform_config = if cfg!(target_os = "macos") {
                    "Library/Application Support/apcore/config.yaml"
                } else {
                    ".config/apcore/config.yaml"
                };
                [home.join(platform_config), home.join(".apcore/config.yaml")]
                    .into_iter()
                    .find(|candidate| candidate.exists())
            })
        {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            return self
                .load(Some(&path), Some(&env))
                .map(|config| config.with_project_root(cwd));
        }
        self.load(None, Some(&env))
    }

    #[must_use]
    pub fn registered_namespaces(&self) -> Vec<&str> {
        self.namespaces.keys().map(String::as_str).collect()
    }

    /// Return the prefix claimed by a registered namespace in this instance.
    #[must_use]
    pub fn namespace_env_prefix(&self, name: &str) -> Option<&str> {
        self.namespaces.get(name)?.env_prefix.as_deref()
    }

    #[must_use]
    pub fn as_value(&self) -> &Value {
        &self.data
    }
}
