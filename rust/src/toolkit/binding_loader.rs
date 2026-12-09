// BindingLoader — parse `.binding.yaml` files back into `ScannedModule`.
//
// Inverse of `output::yaml_writer::YAMLWriter`. Unlike apcore's own
// `BindingLoader` (which imports the target and registers a runtime module),
// this loader is pure data: it parses YAML into `ScannedModule` objects for
// validation, merging, diffing, or round-trip workflows. No code is loaded.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use walkdir::WalkDir;

use apcore::context::Context;
use apcore::decorator::FunctionModule;
use apcore::errors::{ErrorCode, ModuleError};
use apcore::module::{ModuleAnnotations, ModuleExample};
use apcore::registry::{ModuleDescriptor, Registry};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tracing::warn;

use crate::toolkit::openai_strict::assert_openai_strict_compatible;
use crate::toolkit::types::ScannedModule;

const SUPPORTED_SPEC_VERSIONS: &[&str] = &["1.0"];

/// The closed binding-document surface supported by this pure-data loader.
///
/// Runtime binding modes such as `auto_schema` and `schema_ref` are omitted:
/// accepting either without resolving schemas would silently create a module
/// with permissive empty schemas. This loader intentionally never imports or
/// resolves a target.
const ALLOWED_DOCUMENT_KEYS: &[&str] = &["spec_version", "bindings"];

/// The closed binding-entry surface supported by this toolkit.
///
/// This includes every field the loader has historically preserved from a
/// [`ScannedModule`], including toolkit data (`suggested_alias`, `examples`,
/// and `warnings`). It deliberately excludes apcore runtime-only schema
/// sources (`auto_schema`, `schema_ref`) because this loader is pure data.
const ALLOWED_ENTRY_KEYS: &[&str] = &[
    "module_id",
    "target",
    "description",
    "documentation",
    "input_schema",
    "output_schema",
    "annotations",
    "tags",
    "version",
    "metadata",
    "display",
    "suggested_alias",
    "examples",
    "warnings",
];

/// Keys whose presence in a metadata dict is unsafe for cross-runtime
/// round-trip — they correspond to JS prototype-pollution sinks. They are
/// stripped at parse time so a malicious or malformed binding YAML cannot
/// carry an attacker-controlled `__proto__` / `constructor` / `prototype`
/// entry into downstream consumers (matches the TypeScript loader's
/// `PROTO_DENY` guard in `src/binding-parser.ts`).
const FORBIDDEN_METADATA_KEYS: &[&str] = &["__proto__", "constructor", "prototype"];

/// Maximum size of a single `.binding.yaml` file (16 MiB).
///
/// A binding file is a structured YAML document, not a data store.
/// Files larger than this are almost certainly pathological and would
/// cause the full content to be loaded into memory twice (raw bytes +
/// serde_yaml_ng::Value + serde_json::Value).
const MAX_BINDING_FILE_SIZE: u64 = 16 * 1024 * 1024;

/// Maximum number of `.binding.yaml` files loaded from a single directory.
///
/// Prevents a maliciously large directory from causing unbounded memory
/// consumption in `load_data` callers that accumulate results.
const MAX_BINDING_FILES_PER_DIR: usize = 10_000;

/// Default value of the `bindings.pattern` configuration key
/// (`apcore` `schemas/defaults.schema.json`), used when a caller passes
/// `None` to [`BindingLoader::load_with_pattern`].
pub const DEFAULT_BINDING_PATTERN: &str = "*.binding.yaml";

/// Errors produced by [`BindingLoader`].
#[derive(Debug, Error)]
pub enum BindingLoadError {
    /// The path does not exist or cannot be stat'd.
    #[error("path does not exist: {path}")]
    PathNotFound { path: String },

    /// A binding file exceeds the maximum allowed size.
    #[error("binding file {path} is too large ({size} bytes > {max} byte limit)")]
    FileTooLarge { path: String, size: u64, max: u64 },

    /// The directory contains more binding files than the per-directory limit.
    #[error("directory {path} contains more than {max} binding files")]
    TooManyFiles { path: String, max: usize },

    /// Failure reading a binding file from disk.
    #[error("failed to read {path}: {source}")]
    FileRead {
        path: String,
        #[source]
        source: std::io::Error,
    },

    /// The file content is not valid YAML.
    #[error("failed to parse YAML in {path}: {source}")]
    YamlParse {
        path: String,
        #[source]
        source: serde_yaml_ng::Error,
    },

    /// A binding entry is missing or has an invalid value for one or more
    /// required fields. Covers three cases: absent key, explicit `null`, and
    /// wrong-type scalar (e.g. `module_id: 42`, `target: true`). All three
    /// are treated as "required field not supplied" rather than silently
    /// coerced to empty strings or zero values downstream.
    #[error("missing or invalid required fields {missing_fields:?} (file={}, module_id={})",
        .path.as_deref().unwrap_or("<inline>"),
        .module_id.as_deref().unwrap_or("<unknown>"))]
    MissingFields {
        path: Option<String>,
        module_id: Option<String>,
        missing_fields: Vec<String>,
    },

    /// The document structure is invalid (e.g. top-level is not a mapping,
    /// or `bindings` is not a list).
    #[error("invalid binding structure in {}: {reason}", .path.as_deref().unwrap_or("<inline>"))]
    InvalidStructure {
        path: Option<String>,
        reason: String,
    },
}

/// Match a binding file **name** against a `bindings.pattern` glob.
///
/// This is the normative matcher shared by the Python, TypeScript, and Rust
/// SDKs — see `docs/features/binding-loader.md#normative-matching-algorithm`
/// and the shared fixture `conformance/fixtures/binding_pattern.json`.
///
/// Exactly two metacharacters are recognised:
///
/// | Token | Meaning |
/// |---|---|
/// | `*` | Zero or more characters, including `.` |
/// | `?` | Exactly one character |
/// | anything else | A literal, including `[`, `]`, `{`, `}`, `!`, `^`, `-` |
///
/// Character classes and brace expansion are deliberately **not** supported;
/// matching is case-sensitive on every platform, applies no Unicode
/// normalization, and does not exclude leading-dot names.
///
/// The implementation is the standard two-pointer glob match with
/// single-star backtracking, which bounds the work at
/// `O(pattern.len() * name.len())` — the naive recursive matcher is
/// exponential on inputs such as `*a*a*a*a*b`, and `pattern` arrives from
/// configuration.
///
/// Comparison is over Unicode **code points**, not bytes: both inputs are
/// collected into `char` vectors first, so a single astral character is
/// consumed by exactly one `?`.
pub fn match_binding_pattern(pattern: &str, name: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let nam: Vec<char> = name.chars().collect();

    // Cursors into `pat` and `nam`.
    let mut p: usize = 0;
    let mut n: usize = 0;
    // Position of the most recent `*`, and where to resume `nam` when
    // backtracking into it.
    let mut star: Option<usize> = None;
    let mut mark: usize = 0;

    while n < nam.len() {
        if p < pat.len() && pat[p] == '?' {
            p += 1;
            n += 1;
        } else if p < pat.len() && pat[p] == '*' {
            // Consume zero characters for now; widen on backtrack.
            star = Some(p);
            mark = n;
            p += 1;
        } else if p < pat.len() && pat[p] == nam[n] {
            p += 1;
            n += 1;
        } else if let Some(star_pos) = star {
            // Let the most recent `*` eat one more character.
            p = star_pos + 1;
            mark += 1;
            n = mark;
        } else {
            return false;
        }
    }

    // Trailing stars may match nothing.
    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }

    p == pat.len()
}

/// Loads `.binding.yaml` files into [`ScannedModule`] objects.
///
/// # Usage
///
/// ```ignore
/// let loader = BindingLoader;
/// let modules = loader.load(Path::new("bindings/"), false, false)?;
/// let strict = loader.load(Path::new("foo.binding.yaml"), true, false)?;
///
/// // Honour a configured `bindings.pattern` — the caller resolves, the
/// // loader matches.
/// let cli = loader.load_with_pattern(
///     Path::new("bindings/"),
///     false,
///     true,
///     Some("api-*.cli.yaml"),
/// )?;
/// ```
///
/// In loose mode (`strict=false`, default), only `module_id` and `target`
/// are required; missing optional fields fall back to defaults.
///
/// In strict mode (`strict=true`), `input_schema` and `output_schema` are
/// additionally required.
#[derive(Debug, Default)]
pub struct BindingLoader;

impl BindingLoader {
    /// Create a new BindingLoader.
    pub fn new() -> Self {
        Self
    }

    /// Load one file or every [`DEFAULT_BINDING_PATTERN`] match in a directory.
    ///
    /// Delegates to [`BindingLoader::load_with_pattern`] with `pattern = None`.
    /// Kept at three arguments so existing callers keep compiling; this is the
    /// same two-tier shape `apcore` uses for `load_binding_dir` /
    /// `load_binding_dir_with_config`.
    pub fn load(
        &self,
        path: &Path,
        strict: bool,
        recursive: bool,
    ) -> Result<Vec<ScannedModule>, BindingLoadError> {
        self.load_with_pattern(path, strict, recursive, None)
    }

    /// Load one file, or every file in a directory whose **name** matches
    /// `pattern`.
    ///
    /// `pattern` is the resolved value of `apcore`'s `bindings.pattern`
    /// configuration key; `None` selects [`DEFAULT_BINDING_PATTERN`]. The
    /// loader takes a value and does not read a `Config` itself —
    /// environment > file > default resolution belongs to the caller, which
    /// is the layer that holds the `Config`. See
    /// [`match_binding_pattern`] for the supported syntax.
    ///
    /// `pattern` and `recursive` are orthogonal: `recursive` governs **which
    /// directories are traversed**, `pattern` governs **which file names
    /// match** at whatever depth traversal reached. A caller never writes a
    /// `**/` prefix and the loader never synthesises one. When `path` names a
    /// file, `pattern` is ignored for *matching* — exactly like `recursive` —
    /// and no syntactic validation is performed: every string is valid.
    ///
    /// Directories are never candidates at any depth: a directory whose name
    /// matches `pattern` is skipped, not selected and then failed on at read
    /// time. The file-type check **follows symlinks** — a symlink to a regular
    /// file is selected, a broken symlink is skipped like any non-file.
    /// Traversal still does not descend into a symlinked *directory*, so such
    /// a link is neither selected nor walked.
    ///
    /// Matched files are sorted lexicographically by path before parsing, the
    /// directory load stays all-or-nothing, and the safety caps still apply to
    /// the matched set. `pattern` narrows *which* files are read; it changes
    /// nothing about how they are read.
    ///
    /// # Pattern validity
    ///
    /// Every string is a valid pattern; this never returns an error for a
    /// syntactic reason. `/`, `\`, `[`, `]`, `{` and `}` are literals, so an
    /// odd pattern simply matches no file name. Matches apcore's Algorithm
    /// A25 requirement 2 (PROTOCOL_SPEC §9.2.3) and §5.12.6 clause 6.
    ///
    /// # OS error handling vs. TypeScript
    ///
    /// Note: unlike the TypeScript implementation which warns and continues on OS
    /// permission errors (EACCES/EPERM), this implementation propagates any IO error
    /// as `BindingLoadError::FileRead` and aborts the entire load. This is the
    /// fail-fast behavior.
    pub fn load_with_pattern(
        &self,
        path: &Path,
        strict: bool,
        recursive: bool,
        pattern: Option<&str>,
    ) -> Result<Vec<ScannedModule>, BindingLoadError> {
        let pattern: &str = pattern.unwrap_or(DEFAULT_BINDING_PATTERN);
        let files: Vec<PathBuf> = if path.is_file() {
            vec![path.to_path_buf()]
        } else if path.is_dir() {
            let mut entries: Vec<PathBuf> = if recursive {
                // Surface per-entry traversal failures (permission denied,
                // broken symlink, I/O errors) rather than silently dropping
                // them — matches the non-recursive branch's policy so a
                // caller switching `recursive=false` → `true` gets a
                // consistent error contract.
                let mut flat: Vec<PathBuf> = Vec::new();
                for entry_result in WalkDir::new(path).max_depth(64).follow_links(false) {
                    let entry = entry_result.map_err(|e| {
                        let io_err = e
                            .into_io_error()
                            .unwrap_or_else(|| std::io::Error::other("walkdir traversal error"));
                        BindingLoadError::FileRead {
                            path: path.display().to_string(),
                            source: io_err,
                        }
                    })?;
                    // Directories are never candidates. The file-type
                    // check follows symlinks — `Path::is_file` stats the
                    // target — so a symlink to a regular file is selected,
                    // while a symlink to a directory and a broken symlink
                    // (whose stat fails) are not. `DirEntry::file_type()`
                    // would report on the link itself and silently drop every
                    // symlinked binding file.
                    //
                    // Following file symlinks is not following directory
                    // symlinks: `follow_links(false)` above stays, so
                    // traversal never descends into a symlinked directory,
                    // which is where cycles and tree-escape live.
                    if match_binding_pattern(pattern, &entry.file_name().to_string_lossy())
                        && entry.path().is_file()
                    {
                        flat.push(entry.into_path());
                    }
                }
                flat
            } else {
                let read_dir = fs::read_dir(path).map_err(|e| BindingLoadError::FileRead {
                    path: path.display().to_string(),
                    source: e,
                })?;
                let mut flat: Vec<PathBuf> = Vec::new();
                for entry_result in read_dir {
                    match entry_result {
                        Ok(entry) => {
                            let p = entry.path();
                            let name_matches = p
                                .file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| match_binding_pattern(pattern, n));
                            // Directories are never candidates: a directory
                            // named `x.binding.yaml` is skipped rather than
                            // selected and then failed on at read time. Same
                            // following-stat rule as the recursive branch —
                            // test the target, not the link.
                            if name_matches && p.is_file() {
                                flat.push(p);
                            }
                        }
                        Err(e) => {
                            // Surface per-entry failures rather than silently
                            // discarding them; a permission error on a single
                            // file should not make the directory load partial.
                            return Err(BindingLoadError::FileRead {
                                path: path.display().to_string(),
                                source: e,
                            });
                        }
                    }
                }
                flat
            };
            entries.sort();
            entries
        } else {
            return Err(BindingLoadError::PathNotFound {
                path: path.display().to_string(),
            });
        };

        if files.len() > MAX_BINDING_FILES_PER_DIR {
            return Err(BindingLoadError::TooManyFiles {
                path: path.display().to_string(),
                max: MAX_BINDING_FILES_PER_DIR,
            });
        }

        let mut modules: Vec<ScannedModule> = Vec::new();
        for f in files {
            let file_size = fs::metadata(&f)
                .map_err(|e| BindingLoadError::FileRead {
                    path: f.display().to_string(),
                    source: e,
                })?
                .len();
            if file_size > MAX_BINDING_FILE_SIZE {
                return Err(BindingLoadError::FileTooLarge {
                    path: f.display().to_string(),
                    size: file_size,
                    max: MAX_BINDING_FILE_SIZE,
                });
            }
            let content = fs::read_to_string(&f).map_err(|e| BindingLoadError::FileRead {
                path: f.display().to_string(),
                source: e,
            })?;
            let raw: serde_yaml_ng::Value =
                serde_yaml_ng::from_str(&content).map_err(|e| BindingLoadError::YamlParse {
                    path: f.display().to_string(),
                    source: e,
                })?;
            if raw.is_null() {
                log_warn(format_args!(
                    "BindingLoader: {} is empty, skipping",
                    f.display()
                ));
                continue;
            }
            let json_value =
                serde_json::to_value(raw).map_err(|e| BindingLoadError::InvalidStructure {
                    path: Some(f.display().to_string()),
                    reason: format!("YAML → JSON conversion failed: {e}"),
                })?;
            modules.extend(self.parse_document(
                &json_value,
                Some(&f.display().to_string()),
                strict,
            )?);
        }
        Ok(modules)
    }

    /// Parse a pre-loaded binding JSON value (`{"bindings": [...]}`).
    pub fn load_data(
        &self,
        data: &Value,
        strict: bool,
    ) -> Result<Vec<ScannedModule>, BindingLoadError> {
        self.parse_document(data, None, strict)
    }

    // ------------------------------------------------------------------
    // Internal helpers
    // ------------------------------------------------------------------

    fn parse_document(
        &self,
        raw: &Value,
        file_path: Option<&str>,
        strict: bool,
    ) -> Result<Vec<ScannedModule>, BindingLoadError> {
        let obj = raw
            .as_object()
            .ok_or_else(|| BindingLoadError::InvalidStructure {
                path: file_path.map(String::from),
                reason: "top-level binding document must be a mapping".into(),
            })?;

        if let Some(key) = obj
            .keys()
            .find(|key| !ALLOWED_DOCUMENT_KEYS.contains(&key.as_str()))
        {
            return Err(BindingLoadError::InvalidStructure {
                path: file_path.map(String::from),
                reason: format!("unknown top-level binding document key: {key}"),
            });
        }

        Self::check_spec_version(obj.get("spec_version"), file_path);

        let bindings = obj
            .get("bindings")
            .and_then(|v| v.as_array())
            .ok_or_else(|| BindingLoadError::InvalidStructure {
                path: file_path.map(String::from),
                reason: "'bindings' key missing or not a list".into(),
            })?;

        let mut modules: Vec<ScannedModule> = Vec::with_capacity(bindings.len());
        for entry in bindings {
            let entry_obj =
                entry
                    .as_object()
                    .ok_or_else(|| BindingLoadError::InvalidStructure {
                        path: file_path.map(String::from),
                        reason: "binding entry must be a mapping".into(),
                    })?;
            modules.push(Self::parse_entry(entry_obj, file_path, strict)?);
        }
        Ok(modules)
    }

    fn check_spec_version(spec_version: Option<&Value>, file_path: Option<&str>) {
        let where_str = file_path.unwrap_or("<inline>");
        match spec_version {
            None | Some(Value::Null) => {
                log_warn(format_args!(
                    "BindingLoader: {} missing 'spec_version'; defaulting to '1.0'.",
                    where_str
                ));
            }
            Some(v) => {
                let as_str = v.as_str();
                if !as_str.is_some_and(|s| SUPPORTED_SPEC_VERSIONS.contains(&s)) {
                    log_warn(format_args!("BindingLoader: {} has spec_version={} newer than supported {:?}; proceeding best-effort.",
                        where_str, v, SUPPORTED_SPEC_VERSIONS
                    ));
                }
            }
        }
    }

    fn parse_entry(
        entry: &serde_json::Map<String, Value>,
        file_path: Option<&str>,
        strict: bool,
    ) -> Result<ScannedModule, BindingLoadError> {
        if let Some(key) = entry
            .keys()
            .find(|key| !ALLOWED_ENTRY_KEYS.contains(&key.as_str()))
        {
            return Err(BindingLoadError::InvalidStructure {
                path: file_path.map(String::from),
                reason: format!("unknown binding entry key: {key}"),
            });
        }

        let has_input_schema = entry.contains_key("input_schema");
        let has_output_schema = entry.contains_key("output_schema");
        if has_input_schema != has_output_schema {
            return Err(BindingLoadError::InvalidStructure {
                path: file_path.map(String::from),
                reason: "input_schema and output_schema must be supplied together".into(),
            });
        }

        let required: &[&str] = if strict {
            &["module_id", "target", "input_schema", "output_schema"]
        } else {
            &["module_id", "target"]
        };

        // A required field is "missing or invalid" when absent, null, or of
        // the wrong type. Previously only None/Null was rejected, so
        // `module_id: 42` or `target: true` would silently coerce to an
        // empty string downstream and corrupt the registered module.
        let missing: Vec<String> = required
            .iter()
            .filter(|f| match entry.get(**f) {
                None | Some(Value::Null) => true,
                Some(v) => match **f {
                    // Schemas must be objects.
                    "input_schema" | "output_schema" => !v.is_object(),
                    // Identifiers must be non-empty strings.
                    _ => v.as_str().is_none_or(|s| s.is_empty()),
                },
            })
            .map(|f| (*f).to_string())
            .collect();
        if !missing.is_empty() {
            return Err(BindingLoadError::MissingFields {
                path: file_path.map(String::from),
                module_id: entry
                    .get("module_id")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                missing_fields: missing,
            });
        }

        let module_id = entry
            .get("module_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();

        let target = entry
            .get("target")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();

        let description = entry
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let version = entry
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("1.0.0")
            .to_string();

        let documentation = entry
            .get("documentation")
            .and_then(|v| v.as_str())
            .map(String::from);

        let suggested_alias = entry
            .get("suggested_alias")
            .and_then(|v| v.as_str())
            .map(String::from);

        let input_schema =
            Self::parse_schema(entry.get("input_schema"), "input_schema", &module_id);
        let output_schema =
            Self::parse_schema(entry.get("output_schema"), "output_schema", &module_id);

        if let Some(value) = entry
            .get("tags")
            .filter(|value| !value.is_null() && !value.is_array())
        {
            if strict {
                return Err(BindingLoadError::InvalidStructure {
                    path: file_path.map(String::from),
                    reason: format!("tags for module {module_id} must be a list"),
                });
            }
            log_warn(format_args!(
                "BindingLoader: tags for module {} is not a list ({}); using empty []",
                module_id, value
            ));
        }

        let tags: Vec<String> = entry
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let warnings: Vec<String> = entry
            .get("warnings")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let metadata: HashMap<String, Value> = entry
            .get("metadata")
            .and_then(|v| v.as_object())
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| {
                        if FORBIDDEN_METADATA_KEYS.contains(&k.as_str()) {
                            warn!(
                                module_id = %module_id,
                                key = %k,
                                "BindingLoader: dropping forbidden metadata key (prototype-pollution guard)"
                            );
                            None
                        } else {
                            Some((k.clone(), v.clone()))
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let display = Self::parse_display(entry.get("display"), &module_id);

        let annotations = Self::parse_annotations(entry.get("annotations"), &module_id);
        let examples = Self::parse_examples(entry.get("examples"), &module_id);

        Ok(ScannedModule {
            module_id,
            description,
            input_schema,
            output_schema,
            tags,
            target,
            version,
            annotations,
            documentation,
            suggested_alias,
            examples,
            metadata,
            display,
            warnings,
        })
    }

    fn parse_schema(value: Option<&Value>, field: &str, module_id: &str) -> Value {
        match value {
            Some(value) if value.is_object() => value.clone(),
            None | Some(Value::Null) => Value::Object(serde_json::Map::new()),
            Some(_) => {
                log_warn(format_args!(
                    "BindingLoader: {} for module {} is not an object; using empty {{}}",
                    field, module_id
                ));
                Value::Object(serde_json::Map::new())
            }
        }
    }

    fn parse_display(value: Option<&Value>, module_id: &str) -> Option<Value> {
        let v = value?;
        if v.is_null() {
            return None;
        }
        if !v.is_object() {
            log_warn(format_args!(
                "BindingLoader: display for module {} is not an object; ignoring",
                module_id
            ));
            return None;
        }
        Some(v.clone())
    }

    fn parse_annotations(value: Option<&Value>, module_id: &str) -> Option<ModuleAnnotations> {
        let v = value?;
        if v.is_null() {
            return None;
        }
        if !v.is_object() {
            log_warn(format_args!(
                "BindingLoader: annotations for module {} is not a dict; treating as None",
                module_id
            ));
            return None;
        }
        match serde_json::from_value::<ModuleAnnotations>(v.clone()) {
            Ok(ann) => Some(ann),
            Err(e) => {
                log_warn(format_args!("BindingLoader: failed to parse annotations for module {}: {}; treating as None",
                    module_id, e
                ));
                None
            }
        }
    }

    fn parse_examples(value: Option<&Value>, module_id: &str) -> Vec<ModuleExample> {
        let Some(v) = value else {
            return Vec::new();
        };
        if v.is_null() {
            return Vec::new();
        }
        let Some(arr) = v.as_array() else {
            log_warn(format_args!(
                "BindingLoader: examples for module {} is not a list; ignoring",
                module_id
            ));
            return Vec::new();
        };
        let mut result = Vec::with_capacity(arr.len());
        for (i, ex) in arr.iter().enumerate() {
            if !ex.is_object() {
                log_warn(format_args!(
                    "BindingLoader: examples[{}] of module {} is not a dict; ignoring",
                    i, module_id
                ));
                continue;
            }
            match serde_json::from_value::<ModuleExample>(ex.clone()) {
                Ok(parsed) => result.push(parsed),
                Err(e) => log_warn(format_args!(
                    "BindingLoader: examples[{}] of module {} malformed: {}; ignoring",
                    i, module_id, e
                )),
            }
        }
        result
    }
    /// Trusted direct registration entry point: load `.binding.yaml` file(s) from
    /// `path`, resolve callable targets from `handlers`, enforce `auto_schema: strict`
    /// via `toolkit::openai_strict` (emitting `BINDING_STRICT_SCHEMA_INCOMPATIBLE`
    /// with zero `mcp` dependency), and register live modules into `registry`.
    #[allow(clippy::result_large_err)]
    pub fn register_into(
        &self,
        path: &Path,
        registry: &Registry,
        handlers: &HashMap<String, TypedBindingHandler>,
        recursive: bool,
        pattern: Option<&str>,
    ) -> Result<Vec<String>, ModuleError> {
        let pattern = pattern.unwrap_or(DEFAULT_BINDING_PATTERN);
        let files: Vec<PathBuf> = if path.is_file() {
            vec![path.to_path_buf()]
        } else if path.is_dir() {
            let mut found = Vec::new();
            let walker = if recursive {
                WalkDir::new(path).max_depth(64).follow_links(false)
            } else {
                WalkDir::new(path).max_depth(1).follow_links(false)
            };
            for entry in walker {
                let entry = entry.map_err(|e| {
                    ModuleError::new(
                        ErrorCode::BindingFileInvalid,
                        format!("Failed to traverse binding directory: {e}"),
                    )
                })?;
                let p = entry.path();
                if p.is_file() {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        if match_binding_pattern(pattern, name) {
                            found.push(p.to_path_buf());
                        }
                    }
                }
            }
            found.sort();
            found
        } else {
            return Err(ModuleError::new(
                ErrorCode::BindingFileInvalid,
                format!("Binding path does not exist: {}", path.display()),
            ));
        };

        let mut registered = Vec::new();
        for file in files {
            let content = fs::read_to_string(&file).map_err(|e| {
                ModuleError::new(
                    ErrorCode::BindingFileInvalid,
                    format!("Failed to read binding file '{}': {e}", file.display()),
                )
            })?;
            let path_str = file.to_string_lossy();
            let ids = self.register_yaml_into(&content, registry, handlers, Some(&path_str))?;
            registered.extend(ids);
        }
        Ok(registered)
    }

    /// Parse a YAML binding document and register its modules directly into `registry`
    /// using the trusted `handlers` map.
    #[allow(clippy::result_large_err)]
    pub fn register_yaml_into(
        &self,
        yaml_content: &str,
        registry: &Registry,
        handlers: &HashMap<String, TypedBindingHandler>,
        source_path: Option<&str>,
    ) -> Result<Vec<String>, ModuleError> {
        let parsed: Value = serde_yaml_ng::from_str(yaml_content).map_err(|e| {
            ModuleError::new(
                ErrorCode::BindingFileInvalid,
                format!("Failed to parse binding YAML: {e}"),
            )
        })?;
        let doc = parsed.as_object().ok_or_else(|| {
            ModuleError::new(
                ErrorCode::BindingFileInvalid,
                "Binding document root must be a YAML mapping",
            )
        })?;
        if let Some(sv) = doc.get("spec_version").and_then(Value::as_str) {
            if !SUPPORTED_SPEC_VERSIONS.contains(&sv) {
                return Err(ModuleError::new(
                    ErrorCode::BindingFileInvalid,
                    format!("Unsupported binding spec_version '{sv}'"),
                ));
            }
        }
        let entries = doc
            .get("bindings")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ModuleError::new(
                    ErrorCode::BindingFileInvalid,
                    "Binding document requires a 'bindings' list",
                )
            })?;

        let mut registered_ids = Vec::with_capacity(entries.len());
        for entry in entries {
            let obj = entry.as_object().ok_or_else(|| {
                ModuleError::new(
                    ErrorCode::BindingFileInvalid,
                    "Each binding entry must be a YAML mapping",
                )
            })?;
            let module_id = obj
                .get("module_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::BindingFileInvalid,
                        "Binding entry requires a non-empty 'module_id'",
                    )
                })?
                .to_string();
            let target = obj
                .get("target")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::BindingInvalidTarget,
                        format!("Binding '{module_id}' requires a non-empty 'target'"),
                    )
                })?;

            let typed_handler = handlers.get(target).ok_or_else(|| {
                ModuleError::new(
                    ErrorCode::BindingCallableNotFound,
                    format!("Handler not found for binding '{module_id}' target '{target}'"),
                )
            })?;

            let auto_mode = match obj.get("auto_schema") {
                None | Some(Value::Null) => None,
                Some(raw) => {
                    let parsed_auto: AutoSchemaValue =
                        serde_json::from_value(raw.clone()).map_err(|e| {
                            ModuleError::new(
                                ErrorCode::BindingFileInvalid,
                                format!("Invalid auto_schema for '{module_id}': {e}"),
                            )
                        })?;
                    parsed_auto
                        .normalize()
                        .map_err(|msg| ModuleError::new(ErrorCode::BindingFileInvalid, msg))?
                        .map(str::to_string)
                }
            };

            let explicit_input = obj.get("input_schema").filter(|v| !v.is_null()).cloned();
            let explicit_output = obj.get("output_schema").filter(|v| !v.is_null()).cloned();

            if auto_mode.is_some() && (explicit_input.is_some() || explicit_output.is_some()) {
                return Err(ModuleError::new(
                    ErrorCode::BindingSchemaModeConflict,
                    format!(
                        "Binding '{module_id}' cannot specify both auto_schema and explicit input_schema/output_schema"
                    ),
                ));
            }

            let (input_schema, output_schema) = if let Some(mode) = auto_mode.as_deref() {
                let in_s = typed_handler.input_schema.clone().ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::BindingSchemaInferenceFailed,
                        format!(
                            "Binding '{module_id}' uses auto_schema: {mode} but handler '{target}' has no inferred input_schema"
                        ),
                    )
                })?;
                let out_s = typed_handler.output_schema.clone().ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::BindingSchemaInferenceFailed,
                        format!(
                            "Binding '{module_id}' uses auto_schema: {mode} but handler '{target}' has no inferred output_schema"
                        ),
                    )
                })?;
                if mode == "strict" {
                    assert_openai_strict_compatible(&in_s, &module_id, Some("input"), source_path)?;
                    assert_openai_strict_compatible(
                        &out_s,
                        &module_id,
                        Some("output"),
                        source_path,
                    )?;
                }
                (in_s, out_s)
            } else {
                let in_s = explicit_input.ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::BindingSchemaMissing,
                        format!("Binding '{module_id}' is missing 'input_schema'"),
                    )
                })?;
                let out_s = explicit_output.ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::BindingSchemaMissing,
                        format!("Binding '{module_id}' is missing 'output_schema'"),
                    )
                })?;
                (in_s, out_s)
            };

            let description = obj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let documentation = obj
                .get("documentation")
                .and_then(Value::as_str)
                .map(str::to_string);
            let version = obj
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("1.0.0")
                .to_string();
            let tags: Vec<String> = obj
                .get("tags")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let annotations = Self::parse_annotations(obj.get("annotations"), &module_id)
                .unwrap_or_default();
            let examples = Self::parse_examples(obj.get("examples"), &module_id);
            let metadata: HashMap<String, Value> = obj
                .get("metadata")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter(|(k, _)| !FORBIDDEN_METADATA_KEYS.contains(&k.as_str()))
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let display = Self::parse_display(obj.get("display"), &module_id);

            let handler_arc = Arc::clone(&typed_handler.handler);
            let mut func_mod = FunctionModule::new::<_, ()>(
                annotations.clone(),
                input_schema.clone(),
                output_schema.clone(),
                move |inputs, ctx| handler_arc(inputs, ctx),
            );
            func_mod.documentation = documentation.clone();
            func_mod.tags = tags.clone();
            func_mod.version = version.clone();
            func_mod.metadata = metadata.clone();
            func_mod.examples = examples.clone();

            let descriptor = ModuleDescriptor {
                module_id: module_id.clone(),
                name: Some(module_id.clone()),
                description,
                documentation,
                input_schema,
                output_schema,
                version,
                tags,
                annotations: Some(annotations),
                examples,
                metadata,
                display,
                sunset_date: None,
                dependencies: Vec::new(),
                enabled: true,
            };

            registry.register(&module_id, Box::new(func_mod), descriptor)?;
            registered_ids.push(module_id);
        }
        Ok(registered_ids)
    }
}

/// Boxed async handler function type used by [`BindingLoader::register_into`].
pub type BindingHandlerFn = Arc<
    dyn for<'a> Fn(
            Value,
            &'a Context<Value>,
        ) -> Pin<
            Box<dyn std::future::Future<Output = Result<Value, ModuleError>> + Send + 'a>,
        > + Send
        + Sync,
>;

/// A trusted binding handler paired with optional inferred JSON Schemas.
pub struct TypedBindingHandler {
    pub handler: BindingHandlerFn,
    pub input_schema: Option<Value>,
    pub output_schema: Option<Value>,
}

/// `auto_schema` field accepting either a boolean or a mode string (`"permissive"` / `"strict"`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum AutoSchemaValue {
    Bool(bool),
    Mode(String),
}

impl AutoSchemaValue {
    /// Normalize to canonical mode string (`"permissive"` or `"strict"`), or `None` when `false`.
    pub fn normalize(&self) -> Result<Option<&str>, String> {
        match self {
            Self::Bool(true) => Ok(Some("permissive")),
            Self::Bool(false) => Ok(None),
            Self::Mode(s) => match s.as_str() {
                "true" | "permissive" => Ok(Some("permissive")),
                "strict" => Ok(Some("strict")),
                other => Err(format!(
                    "auto_schema must be a boolean or one of [\"true\", \"permissive\", \"strict\"]; got {other:?}"
                )),
            },
        }
    }
}

#[cfg(test)]
mod tests;

surface_message_loggers!(log_warn => warn);
