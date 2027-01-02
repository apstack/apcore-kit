// BindingLoader — parse `.binding.yaml` files back into `ScannedModule`.
//
// The metadata entry point produces `ScannedModule` for validation and
// round trips. The registration entry point uses a host-supplied handler map.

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

use crate::config::Config;
use crate::toolkit::openai_strict::assert_openai_strict_compatible;
use crate::toolkit::types::ScannedModule;

mod validation;

use validation::ValidationLimits;

const SUPPORTED_SPEC_VERSIONS: &[&str] = &["1.0"];

/// The closed binding-document surface supported by this pure-data loader.
///
/// Runtime binding modes such as `auto_schema` and `schema_ref` are omitted:
/// accepting either without resolving schemas would silently create a module
/// with permissive empty schemas. This loader intentionally never imports or
/// resolves a target.
const ALLOWED_DOCUMENT_KEYS: &[&str] = &["spec_version", "bindings"];
const REGISTRATION_ENTRY_KEYS: &[&str] = &["auto_schema", "schema_ref", "resources"];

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
/// let loader = BindingLoader::new();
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
pub struct BindingLoader {
    schema_root: Option<PathBuf>,
    bindings_dir: Option<PathBuf>,
    pattern: Option<String>,
    limits: ValidationLimits,
}

impl BindingLoader {
    /// Create a new BindingLoader.
    pub fn new() -> Self {
        Self::default()
    }

    /// Resolve the schema root and binding validation limits from host configuration.
    pub fn with_config(config: &Config) -> Result<Self, ModuleError> {
        Ok(Self {
            schema_root: config.resolve_path("schema.root"),
            bindings_dir: config.resolve_path("bindings.dir"),
            pattern: config
                .get("bindings.pattern")
                .and_then(Value::as_str)
                .filter(|pattern| !pattern.is_empty())
                .map(str::to_owned),
            limits: ValidationLimits::from_config(config)?,
        })
    }

    /// Authorize file-backed binding schemas under an explicit schema root.
    /// References are still written relative to the declaring binding file.
    #[must_use]
    pub fn with_schema_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.schema_root = Some(root.into());
        self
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
        let files = Self::binding_files(path, recursive, pattern.or(self.pattern.as_deref()))?;
        let mut modules = Vec::new();
        for path in files {
            let raw = Self::read_binding_document(&path)?;
            if raw.is_null() {
                log_warn(format_args!(
                    "BindingLoader: {} is empty, skipping",
                    path.display()
                ));
                continue;
            }
            modules.extend(self.parse_document(&raw, Some(&path.to_string_lossy()), strict)?);
        }
        Ok(modules)
    }

    /// Scan the configured binding directory, with optional directory and pattern overrides.
    pub fn load_directory(
        &self,
        dir: Option<&Path>,
        strict: bool,
        recursive: bool,
        pattern: Option<&str>,
    ) -> Result<Vec<ScannedModule>, BindingLoadError> {
        let dir = self.binding_directory(dir)?;
        self.load_with_pattern(dir, strict, recursive, pattern)
    }

    fn binding_directory<'a>(
        &'a self,
        dir: Option<&'a Path>,
    ) -> Result<&'a Path, BindingLoadError> {
        let dir = dir
            .or(self.bindings_dir.as_deref())
            .unwrap_or_else(|| Path::new("bindings"));
        if !dir.is_dir() {
            return Err(BindingLoadError::PathNotFound {
                path: dir.display().to_string(),
            });
        }
        Ok(dir)
    }

    fn binding_files(
        path: &Path,
        recursive: bool,
        pattern: Option<&str>,
    ) -> Result<Vec<PathBuf>, BindingLoadError> {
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

        Ok(files)
    }

    fn read_binding_document(path: &Path) -> Result<Value, BindingLoadError> {
        let content = Self::read_limited_file(path)?;
        Self::parse_yaml_document(&content, &path.to_string_lossy())
    }

    fn read_limited_file(path: &Path) -> Result<String, BindingLoadError> {
        use std::io::Read;

        let read_error = |source| BindingLoadError::FileRead {
            path: path.display().to_string(),
            source,
        };
        let file = fs::File::open(path).map_err(read_error)?;
        let size = file.metadata().map_err(read_error)?.len();
        let too_large = |size| BindingLoadError::FileTooLarge {
            path: path.display().to_string(),
            size,
            max: MAX_BINDING_FILE_SIZE,
        };
        if size > MAX_BINDING_FILE_SIZE {
            return Err(too_large(size));
        }

        // The file can change between metadata and reading it.
        let mut contents = Vec::new();
        file.take(MAX_BINDING_FILE_SIZE + 1)
            .read_to_end(&mut contents)
            .map_err(read_error)?;
        let size = contents.len() as u64;
        if size > MAX_BINDING_FILE_SIZE {
            return Err(too_large(size));
        }
        String::from_utf8(contents).map_err(|error| {
            read_error(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
        })
    }

    fn parse_yaml_document(contents: &str, source_path: &str) -> Result<Value, BindingLoadError> {
        let raw: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(contents).map_err(|source| BindingLoadError::YamlParse {
                path: source_path.to_string(),
                source,
            })?;
        serde_json::to_value(raw).map_err(|error| BindingLoadError::InvalidStructure {
            path: Some(source_path.to_string()),
            reason: format!("YAML → JSON conversion failed: {error}"),
        })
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
        let (doc, bindings) = Self::document_parts(raw, file_path)?;
        Self::check_spec_version(doc.get("spec_version"), file_path);
        let mut modules: Vec<ScannedModule> = Vec::with_capacity(bindings.len());
        for entry in bindings {
            let entry_obj =
                entry
                    .as_object()
                    .ok_or_else(|| BindingLoadError::InvalidStructure {
                        path: file_path.map(String::from),
                        reason: "binding entry must be a mapping".into(),
                    })?;
            modules.push(self.parse_entry(entry_obj, file_path, strict, false)?);
        }
        Ok(modules)
    }

    fn document_parts<'a>(
        raw: &'a Value,
        file_path: Option<&str>,
    ) -> Result<(&'a serde_json::Map<String, Value>, &'a [Value]), BindingLoadError> {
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

        let bindings = obj
            .get("bindings")
            .and_then(|v| v.as_array())
            .ok_or_else(|| BindingLoadError::InvalidStructure {
                path: file_path.map(String::from),
                reason: "'bindings' key missing or not a list".into(),
            })?;

        Ok((obj, bindings))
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
        &self,
        entry: &serde_json::Map<String, Value>,
        file_path: Option<&str>,
        strict: bool,
        for_registration: bool,
    ) -> Result<ScannedModule, BindingLoadError> {
        if let Some(key) = entry.keys().find(|key| {
            let key = key.as_str();
            !ALLOWED_ENTRY_KEYS.contains(&key)
                && !(for_registration && REGISTRATION_ENTRY_KEYS.contains(&key))
        }) {
            return Err(BindingLoadError::InvalidStructure {
                path: file_path.map(String::from),
                reason: format!("unknown binding entry key: {key}"),
            });
        }

        let has_input_schema = entry.contains_key("input_schema");
        let has_output_schema = entry.contains_key("output_schema");
        let other_schema_mode = ["auto_schema", "schema_ref"]
            .into_iter()
            .any(|key| entry.get(key).is_some_and(|value| !value.is_null()));
        if has_input_schema != has_output_schema && !(for_registration && other_schema_mode) {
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

        let annotations = if for_registration {
            let value = entry.get("annotations").filter(|value| !value.is_null());
            let mut annotations = value
                .cloned()
                .map(serde_json::from_value::<ModuleAnnotations>)
                .transpose()
                .map_err(|error| BindingLoadError::InvalidStructure {
                    path: file_path.map(String::from),
                    reason: format!("invalid annotations for '{module_id}': {error}"),
                })?
                .unwrap_or_default();
            if let Some(resources) = entry.get("resources").filter(|value| !value.is_null()) {
                annotations
                    .extra
                    .insert("resources".to_string(), resources.clone());
            }
            Some(annotations)
        } else {
            Self::parse_annotations(entry.get("annotations"), &module_id)
        };
        let examples = Self::parse_examples(entry.get("examples"), &module_id);

        let module = ScannedModule {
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
        };
        self.limits
            .check(&module)
            .map_err(|reason| BindingLoadError::InvalidStructure {
                path: file_path.map(String::from),
                reason,
            })?;
        Ok(module)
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
        let files = Self::binding_files(path, recursive, pattern.or(self.pattern.as_deref()))
            .map_err(binding_file_error)?;
        let mut registered = Vec::new();
        for file in files {
            let raw = Self::read_binding_document(&file).map_err(binding_file_error)?;
            if raw.is_null() {
                continue;
            }
            let ids =
                self.register_document(&raw, registry, handlers, Some(&file.to_string_lossy()))?;
            registered.extend(ids);
        }
        Ok(registered)
    }

    /// Register the configured binding directory, with optional directory and pattern overrides.
    pub fn register_directory(
        &self,
        dir: Option<&Path>,
        registry: &Registry,
        handlers: &HashMap<String, TypedBindingHandler>,
        recursive: bool,
        pattern: Option<&str>,
    ) -> Result<Vec<String>, ModuleError> {
        self.register_into(
            self.binding_directory(dir).map_err(binding_file_error)?,
            registry,
            handlers,
            recursive,
            pattern,
        )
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
        let parsed = Self::parse_yaml_document(yaml_content, source_path.unwrap_or("<inline>"))
            .map_err(binding_file_error)?;
        self.register_document(&parsed, registry, handlers, source_path)
    }

    fn register_document(
        &self,
        parsed: &Value,
        registry: &Registry,
        handlers: &HashMap<String, TypedBindingHandler>,
        source_path: Option<&str>,
    ) -> Result<Vec<String>, ModuleError> {
        let location = source_path.unwrap_or("<inline>");
        if parsed
            .as_object()
            .is_some_and(|document| !document.contains_key("bindings"))
        {
            return Err(ModuleError::new(
                ErrorCode::official("BINDING_FILE_INVALID"),
                format!(
                    "Invalid binding file '{location}': missing required top-level key 'bindings'"
                ),
            ));
        }
        let (doc, entries) =
            Self::document_parts(parsed, source_path).map_err(binding_file_error)?;
        Self::check_spec_version(doc.get("spec_version"), source_path);
        let mut registered_ids = Vec::with_capacity(entries.len());
        for entry in entries {
            let obj = entry.as_object().ok_or_else(|| {
                ModuleError::new(
                    ErrorCode::official("BINDING_FILE_INVALID"),
                    "Each binding entry must be a YAML mapping",
                )
            })?;
            let mut module = self
                .parse_entry(obj, source_path, false, true)
                .map_err(binding_file_error)?;
            let module_id = module.module_id;
            let target = module.target.as_str();
            if !target
                .split_once(':')
                .is_some_and(|(path, symbol)| !path.is_empty() && !symbol.is_empty())
            {
                return Err(ModuleError::new(
                    ErrorCode::official("BINDING_INVALID_TARGET"),
                    format!("Invalid binding target '{target}'. Expected format: 'module.path:callable_name'."),
                ));
            }

            let typed_handler = handlers.get(target).ok_or_else(|| {
                ModuleError::new(
                    ErrorCode::official("BINDING_MODULE_NOT_FOUND"),
                    format!("Handler not found for binding '{module_id}' target '{target}'"),
                )
            })?;

            let auto_schema = obj.get("auto_schema").filter(|value| !value.is_null());
            let schema_ref = obj.get("schema_ref").filter(|value| !value.is_null());
            let auto_mode = match auto_schema {
                None => None,
                Some(raw) => {
                    let parsed_auto: AutoSchemaValue = serde_json::from_value(raw.clone())
                        .map_err(|e| {
                            ModuleError::new(
                                ErrorCode::official("BINDING_FILE_INVALID"),
                                format!("Invalid auto_schema for '{module_id}': {e}"),
                            )
                        })?;
                    parsed_auto
                        .normalize()
                        .map_err(|msg| {
                            ModuleError::new(ErrorCode::official("BINDING_FILE_INVALID"), msg)
                        })?
                        .map(str::to_string)
                }
            };

            let explicit_input = obj.get("input_schema").filter(|v| !v.is_null()).cloned();
            let explicit_output = obj.get("output_schema").filter(|v| !v.is_null()).cloned();

            let explicit = explicit_input.is_some() || explicit_output.is_some();
            let modes = [
                ("auto_schema", auto_schema.is_some()),
                ("input_schema/output_schema", explicit),
                ("schema_ref", schema_ref.is_some()),
            ]
            .into_iter()
            .filter_map(|(name, present)| present.then_some(name))
            .collect::<Vec<_>>();
            if modes.len() > 1 {
                return Err(ModuleError::new(
                    ErrorCode::official("BINDING_SCHEMA_MODE_CONFLICT"),
                    format!("{location}: binding '{module_id}' specifies multiple schema modes ({}). Choose one. See protocol-spec §5.12.2", modes.join(", ")),
                ));
            }

            let inference_failed = |reason: &str| {
                ModuleError::new(
                    ErrorCode::official("BINDING_SCHEMA_INFERENCE_FAILED"),
                    format!("{location}: binding '{module_id}' auto schema inference failed for target '{target}': {reason}. See protocol-spec §5.12.5"),
                )
                .with_details(HashMap::from([
                    ("module_id".to_owned(), Value::String(module_id.clone())),
                    ("target".to_owned(), Value::String(target.to_owned())),
                    ("file_path".to_owned(), source_path.map_or(Value::Null, |path| Value::String(path.to_owned()))),
                ]))
            };
            if auto_schema.is_some() && auto_mode.is_none() {
                return Err(inference_failed(
                    "auto_schema is disabled without explicit schemas",
                ));
            }

            let inference_mode = auto_mode.as_deref().or_else(|| {
                (auto_schema.is_none() && !explicit && schema_ref.is_none()).then_some("implicit")
            });

            let (input_schema, output_schema) = if let Some(reference) = schema_ref {
                self.read_schema_ref(reference, source_path)?
            } else if let Some(mode) = inference_mode {
                let in_s = typed_handler
                    .input_schema
                    .clone()
                    .ok_or_else(|| inference_failed("handler has no inferred input_schema"))?;
                let out_s = typed_handler
                    .output_schema
                    .clone()
                    .ok_or_else(|| inference_failed("handler has no inferred output_schema"))?;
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
                        ErrorCode::official("BINDING_SCHEMA_MISSING"),
                        format!("Binding '{module_id}' is missing 'input_schema'"),
                    )
                })?;
                let out_s = explicit_output.ok_or_else(|| {
                    ModuleError::new(
                        ErrorCode::official("BINDING_SCHEMA_MISSING"),
                        format!("Binding '{module_id}' is missing 'output_schema'"),
                    )
                })?;
                (in_s, out_s)
            };

            if let Some(display) = module.display.as_ref() {
                module
                    .metadata
                    .insert("display".to_string(), display.clone());
                module
                    .metadata
                    .entry("apcore.display".to_string())
                    .or_insert_with(|| display.clone());
            }
            let annotations = module.annotations.unwrap_or_default();
            let handler = Arc::clone(&typed_handler.handler);
            let func_mod = FunctionModule::with_description(
                annotations.clone(),
                input_schema.clone(),
                output_schema.clone(),
                module.description.clone(),
                module.documentation.clone(),
                module.tags.clone(),
                module.version.clone(),
                module.metadata.clone(),
                module.examples.clone(),
                move |inputs, ctx| handler(inputs, ctx),
            );
            let descriptor = ModuleDescriptor {
                module_id: module_id.clone(),
                name: Some(module_id.clone()),
                description: module.description,
                documentation: module.documentation,
                input_schema,
                output_schema,
                version: module.version,
                tags: module.tags,
                annotations: Some(annotations),
                examples: module.examples,
                metadata: module.metadata,
                display: module.display,
                sunset_date: None,
                dependencies: Vec::new(),
                enabled: true,
            };

            crate::exact_probe::register_checked(
                registry,
                &module_id,
                Box::new(func_mod),
                descriptor,
            )?;
            registered_ids.push(module_id);
        }
        Ok(registered_ids)
    }

    fn read_schema_ref(
        &self,
        reference: &Value,
        source_path: Option<&str>,
    ) -> Result<(Value, Value), ModuleError> {
        let invalid = |reason| {
            ModuleError::new(
                ErrorCode::official("BINDING_FILE_INVALID"),
                format!("{}: schema_ref {reason}", source_path.unwrap_or("<inline>")),
            )
        };
        let reference = reference
            .as_str()
            .filter(|value| !value.is_empty())
            .map(Path::new)
            .ok_or_else(|| invalid("must be a non-empty relative path"))?;
        if reference.has_root()
            || matches!(
                reference.components().next(),
                Some(std::path::Component::Prefix(_))
            )
        {
            return Err(invalid("must be a non-empty relative path"));
        }
        let source = source_path
            .map(Path::new)
            .ok_or_else(|| invalid("requires a declaring binding file"))?;
        let binding_root = source
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()
            .map_err(|_| invalid("binding directory is not readable"))?;
        let target = binding_root
            .join(reference)
            .canonicalize()
            .map_err(|_| invalid("file is not readable"))?;
        let in_schema_root = match self.schema_root.as_ref() {
            Some(root) => root
                .canonicalize()
                .is_ok_and(|root| target.starts_with(root)),
            None => binding_root
                .parent()
                .is_some_and(|parent| target.starts_with(parent.join("schemas"))),
        };
        if !target.starts_with(&binding_root) && !in_schema_root {
            return Err(invalid(
                "resolves outside the binding directory and schema root",
            ));
        }
        if !target.is_file() {
            return Err(invalid("reference must point to a regular file"));
        }
        let contents = Self::read_limited_file(&target).map_err(binding_file_error)?;
        let document: Value =
            serde_yaml_ng::from_str(&contents).map_err(|_| invalid("file has invalid YAML"))?;
        let fields = document
            .as_object()
            .ok_or_else(|| invalid("file must be a mapping"))?;
        let schema = |name| match fields.get(name) {
            Some(value @ Value::Object(_)) => Ok(value.clone()),
            Some(_) => Err(invalid("input_schema and output_schema must be mappings")),
            None => Ok(Value::Object(serde_json::Map::new())),
        };
        Ok((schema("input_schema")?, schema("output_schema")?))
    }
}

fn binding_file_error(error: BindingLoadError) -> ModuleError {
    ModuleError::new(
        ErrorCode::official("BINDING_FILE_INVALID"),
        error.to_string(),
    )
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

/// Convert a synchronous typed handler into a binding handler with inferred schemas.
pub fn typed_handler<I, O>(
    function: impl Fn(I) -> Result<O, ModuleError> + Send + Sync + 'static,
) -> TypedBindingHandler
where
    I: schemars::JsonSchema + serde::de::DeserializeOwned + Send + 'static,
    O: schemars::JsonSchema + serde::Serialize + Send + 'static,
{
    let function = Arc::new(function);
    TypedBindingHandler {
        handler: Arc::new(move |input, _| {
            let function = Arc::clone(&function);
            Box::pin(async move {
                let input = serde_json::from_value(input).map_err(|error| {
                    ModuleError::new(
                        ErrorCode::GeneralInvalidInput,
                        format!("Failed to deserialize input: {error}"),
                    )
                })?;
                serde_json::to_value(function(input)?).map_err(|error| {
                    ModuleError::new(
                        ErrorCode::GeneralInternalError,
                        format!("Failed to serialize output: {error}"),
                    )
                })
            })
        }),
        input_schema: Some(serde_json::to_value(schemars::schema_for!(I)).unwrap_or_default()),
        output_schema: Some(serde_json::to_value(schemars::schema_for!(O)).unwrap_or_default()),
    }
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
