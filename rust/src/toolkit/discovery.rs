//! Minimal explicit bounded filesystem discovery for `apcore_kit::toolkit`.
//!
//! Provides `scan_extensions`, `scan_multi_root`, and `DefaultDiscoverer` with
//! ZERO retired reflection magic (`multi_class`, `entry_point`, `dependencies`,
//! `conflicts`) and ZERO OS file watching (OS file watching)
//! (0.3-layer-architecture.md §2.4, §4.5.4).

#![allow(clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use apcore::errors::{ErrorCode, ModuleError};
use apcore::module::{Module, ModuleAnnotations};
use apcore::registry::{ModuleDescriptor, MAX_MODULE_ID_LENGTH, RESERVED_WORDS};
use apcore::Registry;

const EPHEMERAL_NAMESPACE_PREFIX: &str = "ephemeral.";
/// A module found by Kit discovery, ready for registration in a Core registry.
pub struct DiscoveredModule {
    pub name: String,
    pub source: String,
    pub descriptor: ModuleDescriptor,
    pub module: Box<dyn Module>,
}

impl std::fmt::Debug for DiscoveredModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscoveredModule")
            .field("name", &self.name)
            .field("source", &self.source)
            .field("descriptor", &self.descriptor)
            .field("module", &"<Module>")
            .finish()
    }
}

/// Kit-owned discovery contract. Hosts implement this to scan their own
/// source layout and hand modules to [`DefaultDiscoverer::register_into`].
#[async_trait]
pub trait Discoverer: Send + Sync {
    async fn discover(&self, roots: &[String]) -> Result<Vec<DiscoveredModule>, ModuleError>;
}

fn is_ephemeral_module_id(id: &str) -> bool {
    id.starts_with(EPHEMERAL_NAMESPACE_PREFIX)
}
use async_trait::async_trait;
use serde_json::Value;
use serde_yaml_ng as serde_yaml;

use crate::toolkit::binding_loader::match_binding_pattern;

/// Directory names skipped unconditionally during bounded filesystem scanning.
const SKIP_DIR_NAMES: &[&str] = &["__pycache__", "node_modules", "target", ".git"];

/// File suffixes skipped unconditionally during bounded filesystem scanning.
const SKIP_FILE_SUFFIXES: &[&str] = &[".pyc", ".pyo", "_meta.yaml", "_meta.yml"];

/// Default file extensions considered as module source files.
const DEFAULT_MODULE_EXTENSIONS: &[&str] = &[".rs"];

/// A module source file discovered under an extension root.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscoveredFile {
    /// Dot-separated canonical module ID derived from the file's relative path.
    pub canonical_id: String,
    /// Path to the discovered file on disk.
    pub file_path: PathBuf,
    /// Optional companion `<stem>_meta.yaml` (or `_meta.yml`) path.
    #[serde(default)]
    pub meta_path: Option<PathBuf>,
    /// Optional namespace prefix applied by `scan_multi_root`.
    #[serde(default)]
    pub namespace: Option<String>,
}

/// Explicit factory callback turning a [`DiscoveredFile`] into a live `Arc<dyn Module>`.
///
/// Returning `Ok(None)` skips the file; returning `Err(...)` aborts discovery.
pub type ModuleFactory =
    Arc<dyn Fn(&DiscoveredFile) -> Result<Option<Box<dyn Module>>, ModuleError> + Send + Sync>;

/// Recursively scan a single extensions directory with explicit depth and ignore bounds.
///
/// # Errors
/// Returns [`ErrorCode::official("CONFIG_NOT_FOUND")`] if `root` does not exist or cannot be canonicalized.
pub fn scan_extensions(
    root: &Path,
    max_depth: u32,
    follow_symlinks: bool,
    extensions: Option<&[&str]>,
    ignore_patterns: &[String],
) -> Result<Vec<DiscoveredFile>, ModuleError> {
    let canonical_root = crate::physical_path::resolve_physical_path(root);
    if !canonical_root.is_dir() {
        return Err(ModuleError::new(
            ErrorCode::official("CONFIG_NOT_FOUND"),
            format!("Extensions root not found: {}", root.display()),
        ));
    }

    let ext_list = extensions.unwrap_or(DEFAULT_MODULE_EXTENSIONS);
    let mut results = Vec::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();

    scan_dir(
        &canonical_root,
        &canonical_root,
        1,
        max_depth,
        follow_symlinks,
        ext_list,
        ignore_patterns,
        &mut results,
        &mut visited_dirs,
    );

    results.sort_by(|a, b| {
        a.canonical_id
            .cmp(&b.canonical_id)
            .then_with(|| a.file_path.cmp(&b.file_path))
    });
    results.dedup_by(|later, earlier| later.file_path == earlier.file_path);
    Ok(results)
}

#[allow(clippy::too_many_arguments)]
fn scan_dir(
    root: &Path,
    dir: &Path,
    depth: u32,
    max_depth: u32,
    follow_symlinks: bool,
    extensions: &[&str],
    ignore_patterns: &[String],
    results: &mut Vec<DiscoveredFile>,
    visited_dirs: &mut HashSet<PathBuf>,
) {
    if depth > max_depth {
        return;
    }
    if !visited_dirs.insert(dir.to_path_buf()) {
        return;
    }

    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();

        if name_str.starts_with('.') || name_str.starts_with('_') {
            continue;
        }
        if SKIP_DIR_NAMES.contains(&name_str.as_ref()) {
            continue;
        }
        if ignore_patterns
            .iter()
            .any(|p| !p.is_empty() && match_binding_pattern(p, &name_str))
        {
            continue;
        }

        let entry_path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };

        let (resolved_path, is_dir, is_file) = if file_type.is_symlink() {
            if !follow_symlinks {
                continue;
            }
            let Ok(real) = entry_path.canonicalize() else {
                continue;
            };
            if !real.starts_with(root) {
                continue;
            }
            let is_d = real.is_dir();
            let is_f = real.is_file();
            (real, is_d, is_f)
        } else {
            (entry_path, file_type.is_dir(), file_type.is_file())
        };

        if is_dir {
            scan_dir(
                root,
                &resolved_path,
                depth + 1,
                max_depth,
                follow_symlinks,
                extensions,
                ignore_patterns,
                results,
                visited_dirs,
            );
            continue;
        }

        if !is_file {
            continue;
        }

        let Some(resolved_name) = resolved_path.file_name() else {
            continue;
        };
        let resolved_name = resolved_name.to_string_lossy();
        if SKIP_FILE_SUFFIXES
            .iter()
            .any(|s| resolved_name.ends_with(s))
        {
            continue;
        }
        let matched_ext = extensions.iter().find(|ext| resolved_name.ends_with(**ext));
        let Some(ext) = matched_ext else {
            continue;
        };

        let Ok(rel) = resolved_path.strip_prefix(root) else {
            continue;
        };
        let mut segments: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if let Some(last) = segments.last_mut() {
            if let Some(stem) = last.strip_suffix(ext) {
                *last = stem.to_string();
            }
        }
        let canonical_id = segments.join(".");
        if canonical_id.is_empty() {
            continue;
        }

        let stem = resolved_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parent = resolved_path.parent().unwrap_or(root);
        let meta_yaml = parent.join(format!("{stem}_meta.yaml"));
        let meta_yml = parent.join(format!("{stem}_meta.yml"));
        let meta_path = confined_metadata(meta_yaml, root, follow_symlinks)
            .or_else(|| confined_metadata(meta_yml, root, follow_symlinks));

        results.push(DiscoveredFile {
            canonical_id,
            file_path: resolved_path,
            meta_path,
            namespace: None,
        });
    }
}

fn confined_metadata(path: PathBuf, root: &Path, follow_symlinks: bool) -> Option<PathBuf> {
    let entry = path.symlink_metadata().ok()?;
    if !entry.is_symlink() {
        return entry.is_file().then_some(path);
    }
    if !follow_symlinks {
        return None;
    }
    let target = path.canonicalize().ok()?;
    (target.starts_with(root) && target.is_file()).then_some(target)
}

/// Scan multiple extension roots with per-root namespace isolation.
///
/// Each entry in `roots` is a map containing `"root"` and optional `"namespace"`
/// (defaulting to the root directory's basename). Duplicate namespaces are rejected
/// before scanning.
pub fn scan_multi_root(
    roots: &[HashMap<String, String>],
    max_depth: u32,
    follow_symlinks: bool,
    extensions: Option<&[&str]>,
    ignore_patterns: &[String],
) -> Result<Vec<DiscoveredFile>, ModuleError> {
    let mut seen_namespaces: HashSet<String> = HashSet::new();
    let mut planned: Vec<(PathBuf, String)> = Vec::with_capacity(roots.len());

    for entry in roots {
        let Some(root_str) = entry.get("root").filter(|s| !s.is_empty()) else {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                "Each multi-root discovery entry requires a non-empty 'root'",
            ));
        };
        let root_path = PathBuf::from(root_str);
        let ns = entry
            .get("namespace")
            .filter(|s| !s.is_empty())
            .cloned()
            .or_else(|| {
                root_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .ok_or_else(|| {
                ModuleError::new(
                    ErrorCode::official("CONFIG_INVALID"),
                    format!("Cannot derive namespace for root '{root_str}'"),
                )
            })?;

        if !seen_namespaces.insert(ns.clone()) {
            return Err(ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!("Duplicate discovery root namespace: '{ns}'"),
            ));
        }
        planned.push((root_path, ns));
    }

    let mut all = Vec::new();
    for (root_path, ns) in planned {
        let mut files = scan_extensions(
            &root_path,
            max_depth,
            follow_symlinks,
            extensions,
            ignore_patterns,
        )?;
        for file in &mut files {
            file.canonical_id = format!("{ns}.{}", file.canonical_id);
            file.namespace = Some(ns.clone());
        }
        all.extend(files);
    }

    all.sort_by(|a, b| a.canonical_id.cmp(&b.canonical_id));
    Ok(all)
}

fn load_yaml_map(path: &Path) -> Result<HashMap<String, Value>, ModuleError> {
    let raw = std::fs::read_to_string(path).map_err(|e| {
        ModuleError::new(
            ErrorCode::official("CONFIG_NOT_FOUND"),
            format!("Failed to read YAML file '{}': {e}", path.display()),
        )
    })?;
    let parsed: Value = serde_yaml::from_str(&raw).map_err(|e| {
        ModuleError::new(
            ErrorCode::official("CONFIG_INVALID"),
            format!("Failed to parse YAML file '{}': {e}", path.display()),
        )
    })?;
    match parsed {
        Value::Null => Ok(HashMap::new()),
        Value::Object(map) => Ok(map.into_iter().collect()),
        _ => Err(ModuleError::new(
            ErrorCode::official("CONFIG_INVALID"),
            format!("Expected YAML mapping in '{}'", path.display()),
        )),
    }
}

fn load_id_map(path: &Path) -> Result<HashMap<String, String>, ModuleError> {
    let raw = load_yaml_map(path)?;
    let mut out = HashMap::new();
    if let Some(entries) = raw.get("overrides").and_then(Value::as_array) {
        for item in entries {
            if let (Some(file), Some(id)) = (
                item.get("file").and_then(Value::as_str),
                item.get("id").and_then(Value::as_str),
            ) {
                out.insert(file.to_string(), id.to_string());
            }
        }
    } else {
        for (k, v) in raw {
            if let Some(id) = v.as_str() {
                out.insert(k, id.to_string());
            } else if let Some(id) = v.get("id").and_then(Value::as_str) {
                out.insert(k, id.to_string());
            }
        }
    }
    Ok(out)
}

fn path_relative_to_root(file: &Path, roots: &[PathBuf]) -> Option<String> {
    let canonical_file = std::fs::canonicalize(file).ok();
    roots
        .iter()
        .filter_map(|root| {
            let rel = file
                .strip_prefix(root)
                .ok()
                .map(Path::to_path_buf)
                .or_else(|| {
                    let c_root = std::fs::canonicalize(root).ok()?;
                    canonical_file
                        .as_ref()?
                        .strip_prefix(c_root)
                        .ok()
                        .map(Path::to_path_buf)
                })?;
            Some((root.components().count(), rel))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, rel)| {
            rel.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
        })
}

/// Minimal explicit [`Discoverer`] implementation for `apcore_kit::toolkit`.
///
/// Scans configured roots with bounded depth, applies optional `id_map.yaml`
/// overrides and companion `*_meta.yaml` metadata, and instantiates modules
/// through an explicit caller-supplied [`ModuleFactory`].
pub struct DefaultDiscoverer {
    id_map_path: Option<PathBuf>,
    root_namespaces: HashMap<String, String>,
    extensions: Vec<String>,
    max_depth: u32,
    follow_symlinks: bool,
    ignore_patterns: Vec<String>,
    factory: Option<ModuleFactory>,
}

impl std::fmt::Debug for DefaultDiscoverer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DefaultDiscoverer")
            .field("id_map_path", &self.id_map_path)
            .field("root_namespaces", &self.root_namespaces)
            .field("extensions", &self.extensions)
            .field("max_depth", &self.max_depth)
            .field("follow_symlinks", &self.follow_symlinks)
            .field("ignore_patterns", &self.ignore_patterns)
            .field("has_factory", &self.factory.is_some())
            .finish()
    }
}

impl Default for DefaultDiscoverer {
    fn default() -> Self {
        Self::new()
    }
}

impl DefaultDiscoverer {
    /// Create a new `DefaultDiscoverer` with default bounds (`max_depth = 8`, `extensions = [".rs"]`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            id_map_path: None,
            root_namespaces: HashMap::new(),
            extensions: vec![".rs".to_string()],
            max_depth: 8,
            follow_symlinks: false,
            ignore_patterns: Vec::new(),
            factory: None,
        }
    }

    /// Build a discoverer from `crate::config::Config`.
    #[cfg(feature = "config")]
    #[must_use]
    pub fn from_config(config: &crate::config::Config) -> Self {
        let mut me = Self::new();
        if let Some(v) = config.get("extensions.max_depth").and_then(Value::as_u64) {
            me.max_depth = u32::try_from(v).unwrap_or(8);
        }
        if let Some(v) = config
            .get("extensions.follow_symlinks")
            .and_then(Value::as_bool)
        {
            me.follow_symlinks = v;
        }
        if let Some(items) = config
            .get("extensions.ignore_patterns")
            .and_then(Value::as_array)
        {
            me.ignore_patterns = items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
        }
        if let Some(items) = config.get("extensions.roots").and_then(Value::as_array) {
            for item in items {
                let root = item.as_str().or_else(|| item.get("root")?.as_str());
                let Some(resolved) = root.and_then(|root| config.resolve_path_value(root)) else {
                    continue;
                };
                let namespace = item
                    .get("namespace")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        resolved
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                    });
                if let Some(namespace) = namespace {
                    me.root_namespaces
                        .insert(resolved.to_string_lossy().into_owned(), namespace);
                }
            }
        }
        me.id_map_path = config.resolve_path("id_map.overrides");
        me
    }

    #[must_use]
    pub fn with_id_map(mut self, path: Option<impl AsRef<Path>>) -> Self {
        self.id_map_path = path.map(|p| p.as_ref().to_path_buf());
        self
    }

    #[must_use]
    pub fn with_extensions(mut self, exts: &[&str]) -> Self {
        self.extensions = exts.iter().map(|s| (*s).to_string()).collect();
        self
    }

    #[must_use]
    pub fn with_max_depth(mut self, depth: u32) -> Self {
        self.max_depth = depth;
        self
    }

    #[must_use]
    pub fn with_follow_symlinks(mut self, follow: bool) -> Self {
        self.follow_symlinks = follow;
        self
    }

    #[must_use]
    pub fn with_ignore_patterns<I, S>(mut self, patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.ignore_patterns = patterns.into_iter().map(Into::into).collect();
        self
    }

    /// Discover modules and register them into a Core registry.
    ///
    /// This is the Kit-owned replacement for the retired Core
    /// `Registry::discover` convenience API.
    pub async fn register_into(
        &self,
        registry: &Registry,
        roots: &[String],
    ) -> Result<usize, ModuleError> {
        let entries = self.discover(roots).await?;
        let mut count = 0usize;
        for entry in entries {
            crate::exact_probe::register_checked(
                registry,
                &entry.name,
                entry.module,
                entry.descriptor,
            )?;
            count += 1;
        }
        Ok(count)
    }

    #[must_use]
    pub fn with_factory(mut self, factory: ModuleFactory) -> Self {
        self.factory = Some(factory);
        self
    }
}

#[async_trait]
impl Discoverer for DefaultDiscoverer {
    async fn discover(&self, roots: &[String]) -> Result<Vec<DiscoveredModule>, ModuleError> {
        let ext_refs: Vec<&str> = self.extensions.iter().map(String::as_str).collect();
        let mut discovered_files = if roots.iter().any(|r| self.root_namespaces.contains_key(r)) {
            let entries: Vec<HashMap<String, String>> = roots
                .iter()
                .map(|root| {
                    let mut entry = HashMap::new();
                    entry.insert("root".to_string(), root.clone());
                    if let Some(ns) = self.root_namespaces.get(root) {
                        entry.insert("namespace".to_string(), ns.clone());
                    }
                    entry
                })
                .collect();
            scan_multi_root(
                &entries,
                self.max_depth,
                self.follow_symlinks,
                Some(&ext_refs),
                &self.ignore_patterns,
            )?
        } else {
            let mut all = Vec::new();
            for root in roots {
                let mut files = scan_extensions(
                    Path::new(root),
                    self.max_depth,
                    self.follow_symlinks,
                    Some(&ext_refs),
                    &self.ignore_patterns,
                )?;
                all.append(&mut files);
            }
            all
        };

        let id_overrides = match &self.id_map_path {
            Some(path) => load_id_map(path)?,
            None => HashMap::new(),
        };
        let root_paths: Vec<PathBuf> = roots.iter().map(PathBuf::from).collect();
        for file in &mut discovered_files {
            if let Some(rel) = path_relative_to_root(&file.file_path, &root_paths) {
                if let Some(new_id) = id_overrides.get(&rel) {
                    file.canonical_id = new_id.clone();
                }
            }
        }

        let mut offenders: Vec<String> = discovered_files
            .iter()
            .filter(|dm| is_ephemeral_module_id(&dm.canonical_id))
            .map(|dm| dm.canonical_id.clone())
            .collect();
        if !offenders.is_empty() {
            offenders.sort();
            offenders.dedup();
            return Err(ModuleError::new(
                ErrorCode::InvalidModuleId,
                format!(
                    "Filesystem discovery produced module ID(s) in reserved '{EPHEMERAL_NAMESPACE_PREFIX}*' namespace: {offenders:?}"
                ),
            ));
        }

        let mut seen_ids_lower: HashSet<String> = HashSet::new();
        let mut results: Vec<DiscoveredModule> = Vec::new();

        for file in discovered_files {
            let first_seg = file.canonical_id.split('.').next().unwrap_or("");
            if RESERVED_WORDS.contains(&first_seg) || file.canonical_id.len() > MAX_MODULE_ID_LENGTH
            {
                continue;
            }

            let lower = file.canonical_id.to_lowercase();
            if !seen_ids_lower.insert(lower) {
                return Err(ModuleError::new(
                    ErrorCode::ModuleIdConflict,
                    format!(
                        "Duplicate module ID '{}' (case-insensitive) discovered in roots {roots:?}",
                        file.canonical_id
                    ),
                ));
            }

            let Some(factory) = self.factory.as_ref() else {
                return Err(ModuleError::new(
                    ErrorCode::ModuleLoadError,
                    format!(
                        "DefaultDiscoverer found '{}' but has no module factory; supply one with with_factory()",
                        file.file_path.display()
                    ),
                ));
            };
            let Some(module) = factory(&file)? else {
                continue;
            };

            let meta = match &file.meta_path {
                Some(meta_path) => Some(load_yaml_map(meta_path)?),
                None => None,
            };
            let descriptor = build_descriptor(&file, module.as_ref(), meta.as_ref())?;
            results.push(DiscoveredModule {
                name: file.canonical_id.clone(),
                source: file.file_path.to_string_lossy().into_owned(),
                descriptor,
                module,
            });
        }

        results.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(results)
    }
}

fn build_descriptor(
    file: &DiscoveredFile,
    module: &dyn Module,
    meta: Option<&HashMap<String, Value>>,
) -> Result<ModuleDescriptor, ModuleError> {
    let yaml = meta.cloned().unwrap_or_default();
    let description = yaml
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map_or_else(|| module.description().to_string(), str::to_string);
    let version = yaml
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("1.0.0")
        .to_string();
    let tags: Vec<String> = yaml
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let documentation = yaml
        .get("documentation")
        .and_then(Value::as_str)
        .map(String::from);

    let annotations = if let Some(ann_val) = yaml.get("annotations").filter(|v| !v.is_null()) {
        let mut base = serde_json::to_value(module.annotations()).map_err(|e| {
            ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!("Failed to serialize module annotations: {e}"),
            )
        })?;
        if let (Some(base_obj), Some(overlay_obj)) = (base.as_object_mut(), ann_val.as_object()) {
            for (k, v) in overlay_obj {
                base_obj.insert(k.clone(), v.clone());
            }
        }
        serde_json::from_value::<ModuleAnnotations>(base).map_err(|e| {
            ModuleError::new(
                ErrorCode::official("CONFIG_INVALID"),
                format!(
                    "Invalid annotations for discovered module '{}': {e}",
                    file.canonical_id
                ),
            )
        })?
    } else {
        module.annotations()
    };

    let dependencies = yaml
        .get("dependencies")
        .and_then(Value::as_array)
        .map(|entries| {
            apcore::registry::parse_dependencies(entries)
                .into_iter()
                .map(apcore::registry::DependencyInfo::from)
                .collect()
        })
        .unwrap_or_default();

    Ok(ModuleDescriptor {
        module_id: file.canonical_id.clone(),
        name: yaml.get("name").and_then(Value::as_str).map(String::from),
        description,
        documentation,
        input_schema: module.input_schema(),
        output_schema: module.output_schema(),
        version,
        tags,
        annotations: Some(annotations),
        examples: Vec::new(),
        metadata: yaml,
        display: None,
        sunset_date: None,
        dependencies,
        enabled: true,
    })
}
