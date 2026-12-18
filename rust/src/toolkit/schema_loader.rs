//! Filesystem `SchemaLoader` and `FileRefResolver` for `apcore_kit::toolkit`.
//!
//! Handles filesystem schema loading (`.schema.yaml`, `.schema.yml`, `.schema.json`)
//! and strict path-traversal confinement under `schemas_dir`. All `$ref` expansion,
//! cycle detection (`SCHEMA_CIRCULAR_REF`), and recursion-depth enforcement
//! (`SCHEMA_MAX_DEPTH_EXCEEDED`) are delegated to Core's pure in-memory
//! [`apcore::schema::InMemoryRefResolver`] (0.3-layer-architecture.md §2.2, §4.5.3).

#![allow(clippy::result_large_err)]

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use apcore::errors::{ErrorCode, ModuleError};
use apcore::schema::{InMemoryRefResolver, SchemaDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use serde_yaml_ng as serde_yaml;

/// Canonical cross-file reference URI scheme (`apcore://common.types.error/ErrorDetail`).
const CANONICAL_SCHEME: &str = "apcore://";

/// Filename suffixes tried when resolving a canonical or relative schema reference.
const SCHEMA_FILE_SUFFIXES: &[&str] = &[".schema.yaml", ".schema.yml", ".schema.json"];

/// Default maximum `$ref` recursion depth handed to Core's [`InMemoryRefResolver`].
pub const DEFAULT_MAX_REF_DEPTH: usize = 32;

/// Strategy for loading schemas when both YAML and native definitions exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaStrategy {
    /// Prefer YAML schema files over native code definitions.
    YamlFirst,
    /// Prefer native code definitions over YAML files.
    NativeFirst,
    /// Use only YAML files; ignore native definitions.
    YamlOnly,
}

/// Check that `candidate` resolves to an existing regular file strictly contained
/// within the canonicalized `physical_root`.
///
/// Returns `Ok(Some(canonical_path))` if the file exists and is confined,
/// `Ok(None)` if the file does not exist, or `Err(SchemaNotFound)` if the
/// resolved path escapes `physical_root` (e.g., via `..` or symlinks).
pub fn contained_schema_file(
    physical_root: &Path,
    candidate: &Path,
) -> Result<Option<PathBuf>, ModuleError> {
    if !candidate.exists() {
        return Ok(None);
    }
    let canonical = candidate.canonicalize().map_err(|e| {
        ModuleError::new(
            ErrorCode::SchemaNotFound,
            format!("Cannot resolve schema path '{}': {e}", candidate.display()),
        )
    })?;
    if !canonical.starts_with(physical_root) {
        return Err(ModuleError::new(
            ErrorCode::SchemaNotFound,
            format!(
                "Schema path '{}' escapes configured schemas root '{}'",
                candidate.display(),
                physical_root.display()
            ),
        ));
    }
    if !canonical.is_file() {
        return Ok(None);
    }
    Ok(Some(canonical))
}

fn read_schema_file(path: &Path) -> Result<Value, ModuleError> {
    let contents = std::fs::read_to_string(path).map_err(|e| {
        ModuleError::new(
            ErrorCode::SchemaNotFound,
            format!("Failed to read schema file '{}': {e}", path.display()),
        )
    })?;
    let value: Value = if path.extension().is_some_and(|ext| ext == "json") {
        serde_json::from_str(&contents).map_err(|e| {
            ModuleError::new(
                ErrorCode::SchemaParseError,
                format!("Failed to parse JSON schema '{}': {e}", path.display()),
            )
        })?
    } else {
        serde_yaml::from_str(&contents).map_err(|e| {
            ModuleError::new(
                ErrorCode::SchemaParseError,
                format!("Failed to parse YAML schema '{}': {e}", path.display()),
            )
        })?
    };
    let is_definition = (value.get("input_schema").is_some() || value.get("inputSchema").is_some())
        && (value.get("output_schema").is_some() || value.get("outputSchema").is_some());
    if is_definition {
        if let Some(version) = value.get("version") {
            let declared = version.as_str().ok_or_else(|| {
                ModuleError::new(
                    ErrorCode::VersionIncompatible,
                    "Schema version must be a string",
                )
            })?;
            crate::config::config::negotiate_document_version(declared)?;
        }
    }
    Ok(value)
}

fn is_valid_canonical_module_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 192 {
        return false;
    }
    id.split('.').all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && seg.as_bytes()[0].is_ascii_lowercase()
    })
}

/// Filesystem `$ref` loader that enforces strict path confinement under `schemas_dir`
/// and hands pre-loaded document maps to Core's [`InMemoryRefResolver`] so Core
/// remains the single authority for `SCHEMA_CIRCULAR_REF` and `SCHEMA_MAX_DEPTH_EXCEEDED`.
#[derive(Debug, Clone)]
pub struct FileRefResolver {
    documents: HashMap<String, Value>,
    max_depth: usize,
    schemas_dir: Option<PathBuf>,
    current_file: Option<PathBuf>,
}

impl Default for FileRefResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl FileRefResolver {
    /// Create a new resolver with the default recursion limit (`32`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            documents: HashMap::new(),
            max_depth: DEFAULT_MAX_REF_DEPTH,
            schemas_dir: None,
            current_file: None,
        }
    }

    /// Create a new resolver with an explicit `max_depth`.
    #[must_use]
    pub fn with_max_depth(max_depth: usize) -> Self {
        Self {
            max_depth,
            ..Self::new()
        }
    }

    /// Set the confinement root directory for relative and `apcore://` file references.
    #[must_use]
    pub fn with_schemas_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.schemas_dir = Some(dir.into());
        self
    }

    /// Set the file path of the document currently being resolved.
    #[must_use]
    pub fn with_current_file(mut self, file: impl Into<PathBuf>) -> Self {
        self.current_file = Some(file.into());
        self
    }

    /// Register an in-memory schema document under `name`.
    pub fn register(&mut self, name: impl Into<String>, schema: Value) {
        self.documents.insert(name.into(), schema);
    }

    /// Resolve all `$ref` nodes in `schema`.
    ///
    /// External file references are loaded and confined under `schemas_dir`, then
    /// handed to Core's [`InMemoryRefResolver`] for expansion, cycle detection,
    /// and depth enforcement.
    pub fn resolve(&self, schema: &Value) -> Result<Value, ModuleError> {
        self.resolve_document(schema, false)
    }

    fn resolve_document(
        &self,
        schema: &Value,
        uses_schema_fields: bool,
    ) -> Result<Value, ModuleError> {
        let mut docs = self.documents.clone();
        let mut pending_files = Vec::new();

        let physical_root = self.schemas_dir.as_ref().and_then(|dir| {
            let resolved = crate::physical_path::resolve_physical_path(dir);
            resolved.exists().then_some(resolved)
        });
        if self.schemas_dir.is_some() && physical_root.is_none() {
            return Err(ModuleError::new(
                ErrorCode::SchemaNotFound,
                "Schemas root cannot be resolved",
            ));
        }

        let root_file = self
            .current_file
            .as_ref()
            .and_then(|f| f.canonicalize().ok().or_else(|| Some(f.clone())));

        if let Some(ref rf) = root_file {
            docs.insert(rf.to_string_lossy().into_owned(), schema.clone());
        }

        let rewritten_root = self.preload_and_rewrite(
            schema,
            root_file.as_deref(),
            physical_root.as_deref(),
            &mut docs,
            &mut pending_files,
        )?;

        if let Some(ref rf) = root_file {
            let root_key = rf.to_string_lossy().into_owned();
            docs.insert(root_key, rewritten_root.clone());
        }

        // Walk the file graph with an explicit worklist. A long chain of file
        // references must reach Core's depth check without consuming the host call stack.
        while let Some(file) = pending_files.pop() {
            let key = file.to_string_lossy().into_owned();
            let document = docs[&key].clone();
            let rewritten = self.preload_and_rewrite(
                &document,
                Some(&file),
                physical_root.as_deref(),
                &mut docs,
                &mut pending_files,
            )?;
            docs.insert(key, rewritten);
        }

        let core_resolver = InMemoryRefResolver::new(docs, self.max_depth);
        match core_resolver.resolve(&rewritten_root) {
            Err(error) if uses_schema_fields && error.code == ErrorCode::SchemaNotFound => {
                let Some(fields) = rewritten_root.as_object() else {
                    return Err(error);
                };
                if !fields.keys().any(|key| is_schema_field(key)) {
                    return Err(error);
                }
                let mut resolved = Map::with_capacity(fields.len());
                for (key, value) in fields {
                    let fallback = is_schema_field(key).then_some(value);
                    let node =
                        core_resolver.resolve_in_document(value, &rewritten_root, fallback)?;
                    resolved.insert(key.clone(), node);
                }
                Ok(Value::Object(resolved))
            }
            result => result,
        }
    }

    fn preload_and_rewrite(
        &self,
        node: &Value,
        current_file: Option<&Path>,
        physical_root: Option<&Path>,
        docs: &mut HashMap<String, Value>,
        pending_files: &mut Vec<PathBuf>,
    ) -> Result<Value, ModuleError> {
        match node {
            Value::Object(map) => {
                let mut out = Map::with_capacity(map.len());
                for (k, v) in map {
                    if k == "$ref" {
                        if let Some(ref_str) = v.as_str() {
                            let rewritten = self.rewrite_ref(
                                ref_str,
                                current_file,
                                physical_root,
                                docs,
                                pending_files,
                            )?;
                            out.insert(k.clone(), Value::String(rewritten));
                            continue;
                        }
                    }
                    out.insert(
                        k.clone(),
                        self.preload_and_rewrite(
                            v,
                            current_file,
                            physical_root,
                            docs,
                            pending_files,
                        )?,
                    );
                }
                Ok(Value::Object(out))
            }
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.preload_and_rewrite(
                        item,
                        current_file,
                        physical_root,
                        docs,
                        pending_files,
                    )?);
                }
                Ok(Value::Array(out))
            }
            other => Ok(other.clone()),
        }
    }

    fn rewrite_ref(
        &self,
        ref_str: &str,
        current_file: Option<&Path>,
        physical_root: Option<&Path>,
        docs: &mut HashMap<String, Value>,
        pending_files: &mut Vec<PathBuf>,
    ) -> Result<String, ModuleError> {
        let (doc_part, pointer) = match ref_str.split_once('#') {
            Some((d, p)) => (d, Some(p)),
            None => (ref_str, None),
        };

        // Pure local JSON Pointer (`#` or `#/...`) — pass straight through to Core.
        if doc_part.is_empty() {
            return Ok(ref_str.to_string());
        }

        // Exact match in pre-registered in-memory documents — pass straight through.
        if docs.contains_key(doc_part) {
            return Ok(ref_str.to_string());
        }

        // Cross-file reference requires a configured schemas root.
        let Some(root) = physical_root else {
            return Err(ModuleError::new(
                ErrorCode::SchemaNotFound,
                format!("External schema reference '{ref_str}' requires a configured schemas_dir"),
            ));
        };

        let (target_file, mut effective_pointer) =
            if let Some(rest) = doc_part.strip_prefix(CANONICAL_SCHEME) {
                // Canonical form: `apcore://common.types.error/ErrorDetail`
                let (mod_id, def_pointer) = match rest.split_once('/') {
                    Some((m, def)) if !def.is_empty() => (m, format!("/{def}")),
                    _ => (rest, String::new()),
                };
                if !is_valid_canonical_module_id(mod_id) {
                    return Err(ModuleError::new(
                        ErrorCode::SchemaNotFound,
                        format!("Invalid canonical schema reference: '{ref_str}'"),
                    ));
                }
                let rel = mod_id.replace('.', "/");
                let file = resolve_candidate_with_suffixes(root, &root.join(&rel), ref_str)?;
                let ptr = match pointer {
                    Some(p) if !p.is_empty() => p.to_string(),
                    _ => def_pointer,
                };
                (file, ptr)
            } else {
                // Relative file path (e.g. `./common.schema.yaml` or `sub/types.yaml`).
                let base_dir = current_file.and_then(Path::parent).unwrap_or(root);
                let raw_target = base_dir.join(doc_part);
                let file = if raw_target.extension().is_some() {
                    contained_schema_file(root, &raw_target)?.ok_or_else(|| {
                        ModuleError::new(
                            ErrorCode::SchemaNotFound,
                            format!("Referenced schema file not found: '{ref_str}'"),
                        )
                    })?
                } else {
                    resolve_candidate_with_suffixes(root, &raw_target, ref_str)?
                };
                (file, pointer.unwrap_or("").to_string())
            };

        let doc_key = target_file.to_string_lossy().into_owned();
        let target = match docs.entry(doc_key.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let raw_doc = read_schema_file(&target_file)?;
                pending_files.push(target_file);
                entry.insert(raw_doc)
            }
        };

        if !effective_pointer.is_empty() && target.pointer(&effective_pointer).is_none() {
            for container in ["/definitions", "/$defs"] {
                let candidate = format!("{container}{effective_pointer}");
                if target.pointer(&candidate).is_some() {
                    effective_pointer = candidate;
                    break;
                }
            }
        }
        if effective_pointer.is_empty() {
            Ok(doc_key)
        } else {
            Ok(format!("{doc_key}#{effective_pointer}"))
        }
    }
}

fn is_schema_field(key: &str) -> bool {
    matches!(
        key,
        "input_schema"
            | "output_schema"
            | "error_schema"
            | "inputSchema"
            | "outputSchema"
            | "errorSchema"
    )
}

fn resolve_candidate_with_suffixes(
    physical_root: &Path,
    base_no_ext: &Path,
    ref_str: &str,
) -> Result<PathBuf, ModuleError> {
    if let Some(exact) = contained_schema_file(physical_root, base_no_ext)? {
        return Ok(exact);
    }
    let stem = base_no_ext.to_string_lossy();
    for suffix in SCHEMA_FILE_SUFFIXES {
        let candidate = PathBuf::from(format!("{stem}{suffix}"));
        if let Some(found) = contained_schema_file(physical_root, &candidate)? {
            return Ok(found);
        }
    }
    Err(ModuleError::new(
        ErrorCode::SchemaNotFound,
        format!("Referenced schema not found: '{ref_str}'"),
    ))
}

/// Loads JSON/YAML schemas from disk or memory and resolves `$ref` chains via Core.
#[derive(Debug, Clone)]
pub struct SchemaLoader {
    schemas: HashMap<String, Value>,
    pub strategy: SchemaStrategy,
    schemas_dir: Option<PathBuf>,
    max_ref_depth: usize,
}

impl Default for SchemaLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl SchemaLoader {
    /// Create a new `SchemaLoader` with default strategy (`YamlFirst`) and depth limit (`32`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            schemas: HashMap::new(),
            strategy: SchemaStrategy::YamlFirst,
            schemas_dir: None,
            max_ref_depth: DEFAULT_MAX_REF_DEPTH,
        }
    }

    /// Create a loader with a specific [`SchemaStrategy`].
    #[must_use]
    pub fn with_strategy(strategy: SchemaStrategy) -> Self {
        Self {
            strategy,
            ..Self::new()
        }
    }

    /// Set the schemas directory used for on-disk lookups and `$ref` confinement.
    #[must_use]
    pub fn with_schemas_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.schemas_dir = Some(dir.into());
        self
    }

    /// Set the maximum `$ref` recursion depth.
    #[must_use]
    pub fn with_max_ref_depth(mut self, max_ref_depth: usize) -> Self {
        self.max_ref_depth = max_ref_depth;
        self
    }

    /// Build a loader from a `crate::config::Config` and optional explicit `schemas_dir`.
    #[cfg(feature = "config")]
    #[must_use]
    pub fn with_config(config: &crate::config::Config, schemas_dir: Option<&Path>) -> Self {
        let resolved_dir = schemas_dir
            .map(Path::to_path_buf)
            .or_else(|| config.resolve_path("schema.root"));
        let max_ref_depth = config
            .get("schema.max_ref_depth")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(DEFAULT_MAX_REF_DEPTH);
        let strategy = config
            .get("schema.strategy")
            .and_then(Value::as_str)
            .and_then(|s| match s {
                "yaml_first" => Some(SchemaStrategy::YamlFirst),
                "native_first" => Some(SchemaStrategy::NativeFirst),
                "yaml_only" => Some(SchemaStrategy::YamlOnly),
                _ => None,
            })
            .unwrap_or(SchemaStrategy::YamlFirst);
        Self {
            schemas: HashMap::new(),
            strategy,
            schemas_dir: resolved_dir,
            max_ref_depth,
        }
    }

    /// Return the configured `$ref` recursion cap.
    #[must_use]
    pub fn max_ref_depth(&self) -> usize {
        self.max_ref_depth
    }

    fn build_resolver(&self, current_file: Option<&Path>) -> FileRefResolver {
        let mut resolver = FileRefResolver::with_max_depth(self.max_ref_depth);
        if let Some(dir) = self.schemas_dir.as_deref() {
            resolver = resolver.with_schemas_dir(dir);
        }
        if let Some(file) = current_file {
            resolver = resolver.with_current_file(file);
        }
        for (name, value) in &self.schemas {
            resolver.register(name, value.clone());
        }
        resolver
    }

    /// Resolve all `$ref` nodes in `schema` using this loader's directory and registered docs.
    pub fn resolve(
        &self,
        schema: &Value,
        current_file: Option<&Path>,
    ) -> Result<Value, ModuleError> {
        self.build_resolver(current_file)
            .resolve_document(schema, true)
    }

    /// Load a schema definition for `module_id` from memory or `<schemas_dir>/<module_id>.schema.{yaml,yml,json}`.
    pub fn load(&mut self, module_id: &str) -> Result<SchemaDefinition, ModuleError> {
        if let Some(value) = self.get(module_id) {
            return Self::value_to_schema_def(module_id, value.clone());
        }
        if !is_valid_canonical_module_id(module_id) {
            return Err(ModuleError::new(
                ErrorCode::SchemaNotFound,
                "A canonical module ID is required for on-disk schema lookup",
            ));
        }

        let base = crate::physical_path::resolve_physical_path(
            &self
                .schemas_dir
                .clone()
                .unwrap_or_else(|| PathBuf::from(".")),
        );
        let module_path = module_id.replace('.', "/");
        let candidates = [
            base.join(format!("{module_path}.schema.yaml")),
            base.join(format!("{module_path}.schema.yml")),
            base.join(format!("{module_path}.schema.json")),
        ];

        let physical_root = base.canonicalize().ok();
        let mut last_err: Option<ModuleError> = None;
        for path in &candidates {
            if let Some(root) = physical_root.as_ref() {
                if let Some(physical) = contained_schema_file(root, path)? {
                    let raw = read_schema_file(&physical)?;
                    let resolved = self.resolve(&raw, Some(&physical))?;
                    let def = Self::value_to_schema_def(module_id, resolved.clone())?;
                    self.schemas.insert(module_id.to_string(), resolved);
                    return Ok(def);
                }
            }
            last_err = Some(ModuleError::new(
                ErrorCode::SchemaNotFound,
                format!(
                    "Schema file not found for module '{}' (tried {})",
                    module_id,
                    path.display()
                ),
            ));
        }

        Err(last_err.unwrap_or_else(|| {
            ModuleError::new(
                ErrorCode::SchemaNotFound,
                format!("Schema not found for module '{module_id}'"),
            )
        }))
    }

    /// Resolve `module_id`'s schema using `self.strategy` (`YamlFirst`, `NativeFirst`, `YamlOnly`).
    pub fn get_schema(
        &mut self,
        module_id: &str,
        native_input_schema: Option<&Value>,
        native_output_schema: Option<&Value>,
    ) -> Result<SchemaDefinition, ModuleError> {
        match self.strategy {
            SchemaStrategy::YamlFirst => match self.load(module_id) {
                Ok(sd) => Ok(sd),
                Err(err) if err.code == ErrorCode::SchemaNotFound => {
                    match (native_input_schema, native_output_schema) {
                        (Some(input), Some(output)) => {
                            Ok(Self::wrap_native(module_id, input.clone(), output.clone()))
                        }
                        _ => Err(err),
                    }
                }
                Err(err) => Err(err),
            },
            SchemaStrategy::NativeFirst => match (native_input_schema, native_output_schema) {
                (Some(input), Some(output)) => {
                    Ok(Self::wrap_native(module_id, input.clone(), output.clone()))
                }
                _ => self.load(module_id),
            },
            SchemaStrategy::YamlOnly => self.load(module_id),
        }
    }

    fn wrap_native(module_id: &str, input_schema: Value, output_schema: Value) -> SchemaDefinition {
        SchemaDefinition {
            module_id: module_id.to_string(),
            description: String::new(),
            input_schema,
            output_schema,
            error_schema: None,
            definitions: None,
            version: None,
        }
    }

    fn value_to_schema_def(module_id: &str, value: Value) -> Result<SchemaDefinition, ModuleError> {
        if value.get("input_schema").is_some() && value.get("output_schema").is_some() {
            return serde_json::from_value::<SchemaDefinition>(value).map_err(|e| {
                ModuleError::new(
                    ErrorCode::SchemaParseError,
                    format!("Failed to deserialize SchemaDefinition for '{module_id}': {e}"),
                )
            });
        }
        Ok(SchemaDefinition {
            module_id: module_id.to_string(),
            description: value
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            input_schema: value
                .get("input_schema")
                .or_else(|| value.get("inputSchema"))
                .cloned()
                .unwrap_or_else(|| value.clone()),
            output_schema: value
                .get("output_schema")
                .or_else(|| value.get("outputSchema"))
                .cloned()
                .unwrap_or_else(|| serde_json::json!({})),
            error_schema: None,
            definitions: None,
            version: None,
        })
    }

    /// Load a schema from a JSON/YAML file into memory under `name`.
    pub fn load_from_file(&mut self, name: &str, path: &Path) -> Result<(), ModuleError> {
        let value = read_schema_file(path)?;
        self.schemas.insert(name.to_string(), value);
        Ok(())
    }

    /// Register an in-memory schema JSON value under `name`.
    pub fn load_from_value(&mut self, name: &str, schema: Value) -> Result<(), ModuleError> {
        self.schemas.insert(name.to_string(), schema);
        Ok(())
    }

    /// Look up a loaded schema by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.schemas.get(name)
    }

    /// List all loaded schema names.
    #[must_use]
    pub fn list(&self) -> Vec<&str> {
        self.schemas.keys().map(String::as_str).collect()
    }
}
