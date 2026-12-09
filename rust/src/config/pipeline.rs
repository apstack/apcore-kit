//! Public typed `mcp.pipeline` configuration compiler (0.3-layer-architecture.md §4.2.3).
//!
//! Converges Rust with Python and TypeScript per `conformance/config/mcp_pipeline_convergence.json`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use apcore::builtin_steps::{
    build_internal_strategy, build_minimal_strategy, build_performance_strategy,
    build_standard_strategy, build_testing_strategy,
};
use apcore::errors::{ErrorCode, ModuleError};
use apcore::pipeline::{ExecutionStrategy, Step};

/// Factory callback constructing a custom Core pipeline `Step` from a JSON config entry.
pub type StepFactory = Arc<dyn Fn(&Value) -> Result<Box<dyn Step>, ModuleError> + Send + Sync>;

static STEP_FACTORIES: LazyLock<RwLock<HashMap<String, StepFactory>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Register a custom pipeline step factory under `step_type`.
pub fn register_step_type(step_type: impl Into<String>, factory: StepFactory) {
    STEP_FACTORIES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(step_type.into(), factory);
}

/// Remove a previously registered custom pipeline step factory.
pub fn unregister_step_type(step_type: &str) -> bool {
    STEP_FACTORIES
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(step_type)
        .is_some()
}

/// Return sorted names of all currently registered custom pipeline step types.
#[must_use]
pub fn registered_step_types() -> Vec<String> {
    let mut keys: Vec<String> = STEP_FACTORIES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}

fn instantiate_custom_step(entry: &Value) -> Result<Box<dyn Step>, ModuleError> {
    let Some(step_type) = entry
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Err(pipeline_config_error(
            "Pipeline step entry requires a non-empty string 'type'",
        ));
    };
    let factory = STEP_FACTORIES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(step_type)
        .cloned();
    let Some(factory) = factory else {
        return Err(pipeline_config_error(format!(
            "Unknown custom pipeline step type: '{step_type}'"
        )));
    };
    factory(entry)
}

/// Core PEP invariant steps that Governed Assembly Mode forbids removing or replacing.
pub const PROTECTED_PEP_STEPS: &[&str] = &[
    "context_creation",
    "call_chain_guard",
    "module_lookup",
    "acl_check",
    "input_validation",
    "approval_gate",
    "execute",
    "output_validation",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PipelineConfigInput {
    #[serde(default)]
    pub strategy: Option<String>,
    #[serde(default)]
    pub remove: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct PipelineCompileOptions {
    pub governed: bool,
    pub prebuilt_executor_present: bool,
}

impl Default for PipelineCompileOptions {
    fn default() -> Self {
        Self {
            governed: true,
            prebuilt_executor_present: false,
        }
    }
}

pub struct PipelineCompileResult {
    pub strategy: ExecutionStrategy,
    pub warnings: Vec<String>,
    pub prebuilt_precedence: bool,
}

impl std::fmt::Debug for PipelineCompileResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipelineCompileResult")
            .field("strategy", &self.strategy.name())
            .field("warnings", &self.warnings)
            .field("prebuilt_precedence", &self.prebuilt_precedence)
            .finish()
    }
}

fn pipeline_config_error(message: impl Into<String>) -> ModuleError {
    ModuleError::new(ErrorCode::PipelineConfigurationError, message)
}

fn strategy_not_found_error(name: &str) -> ModuleError {
    let available = ["internal", "minimal", "performance", "standard", "testing"];
    let mut details = HashMap::new();
    details.insert("strategy_name".to_string(), json!(name));
    details.insert("available".to_string(), json!(available));
    ModuleError::new(
        ErrorCode::StrategyNotFound,
        format!("Unknown pipeline strategy '{name}'. Available strategies: {available:?}"),
    )
    .with_details(details)
}

/// Validate and compile declarative `mcp.pipeline` configuration into a Core `ExecutionStrategy`.
pub fn compile_pipeline_config(
    pipeline_config: Option<&Value>,
    options: PipelineCompileOptions,
) -> Result<PipelineCompileResult, ModuleError> {
    let Some(raw) = pipeline_config else {
        return Ok(PipelineCompileResult {
            strategy: build_standard_strategy(),
            warnings: Vec::new(),
            prebuilt_precedence: options.prebuilt_executor_present,
        });
    };
    let Some(obj) = raw.as_object() else {
        return Err(pipeline_config_error(
            "pipeline configuration must be an object",
        ));
    };

    let strategy_name = match obj.get("strategy") {
        None => "standard",
        Some(Value::String(s)) if !s.is_empty() => s.as_str(),
        _ => {
            return Err(pipeline_config_error(
                "pipeline.strategy must be a non-empty string",
            ))
        }
    };

    let mut strategy = match strategy_name {
        "standard" => build_standard_strategy(),
        "internal" => build_internal_strategy(),
        "testing" => build_testing_strategy(),
        "performance" => build_performance_strategy(),
        "minimal" => build_minimal_strategy(),
        other => return Err(strategy_not_found_error(other)),
    };

    let protected: HashSet<&str> = PROTECTED_PEP_STEPS.iter().copied().collect();

    if options.governed {
        let present: HashSet<String> = strategy.step_names().into_iter().collect();
        let mut missing: Vec<&str> = PROTECTED_PEP_STEPS
            .iter()
            .copied()
            .filter(|s| !present.contains(*s))
            .collect();
        missing.sort_unstable();
        if !missing.is_empty() {
            return Err(pipeline_config_error(format!(
                "Strategy '{strategy_name}' cannot be used in Governed Assembly Mode: missing required PEP steps {missing:?}"
            )));
        }
    }

    if let Some(rem_val) = obj.get("remove") {
        let Some(rem_arr) = rem_val.as_array() else {
            return Err(pipeline_config_error(
                "pipeline.remove must be a list of step name strings",
            ));
        };
        for item in rem_arr {
            let Some(step_name) = item.as_str() else {
                return Err(pipeline_config_error(
                    "pipeline.remove entries must be strings",
                ));
            };
            if options.governed && protected.contains(step_name) {
                return Err(pipeline_config_error(format!(
                    "Cannot remove protected PEP step '{step_name}' in Governed Assembly Mode"
                )));
            }
            strategy
                .remove(step_name)
                .map_err(|e| pipeline_config_error(e.to_string()))?;
        }
    }

    if let Some(rep_val) = obj.get("replace") {
        let Some(rep_arr) = rep_val.as_array() else {
            return Err(pipeline_config_error(
                "pipeline.replace must be a list of step definitions",
            ));
        };
        for entry in rep_arr {
            let Some(entry_obj) = entry.as_object() else {
                return Err(pipeline_config_error(
                    "Each pipeline.replace entry must be a mapping",
                ));
            };
            let Some(target) = entry_obj.get("target").and_then(Value::as_str) else {
                return Err(pipeline_config_error(
                    "Each pipeline.replace entry requires a string 'target'",
                ));
            };
            if options.governed && protected.contains(target) {
                return Err(pipeline_config_error(format!(
                    "Cannot replace protected PEP step '{target}' in Governed Assembly Mode"
                )));
            }
            let step_box = instantiate_custom_step(entry)?;
            strategy
                .replace(target, step_box)
                .map_err(|e| pipeline_config_error(e.to_string()))?;
        }
    }

    const PIPELINE_STEP_ALLOWED_KEYS: &[&str] = &[
        "name",
        "type",
        "handler",
        "before",
        "after",
        "match_modules",
        "ignore_errors",
        "pure",
        "timeout_ms",
        "config",
    ];
    for section_key in ["insert", "steps"] {
        if let Some(ins_val) = obj.get(section_key) {
            let Some(ins_arr) = ins_val.as_array() else {
                return Err(pipeline_config_error(format!(
                    "pipeline.{section_key} must be a list of step definitions"
                )));
            };
            for entry in ins_arr {
                let Some(entry_obj) = entry.as_object() else {
                    return Err(pipeline_config_error(format!(
                        "Each pipeline.{section_key} entry must be a mapping"
                    )));
                };
                if section_key == "steps" {
                    let mut unknown: Vec<&str> = entry_obj
                        .keys()
                        .map(String::as_str)
                        .filter(|k| !PIPELINE_STEP_ALLOWED_KEYS.contains(k))
                        .collect();
                    if !unknown.is_empty() {
                        unknown.sort_unstable();
                        return Err(pipeline_config_error(format!(
                            "Unknown key(s) in pipeline.steps entry: {}",
                            unknown.join(", ")
                        )));
                    }
                    let has_before = entry_obj.contains_key("before");
                    let has_after = entry_obj.contains_key("after");
                    if has_before == has_after {
                        return Err(pipeline_config_error(
                            "pipeline.steps entry must specify exactly one of 'before' or 'after'",
                        ));
                    }
                } else if entry_obj.contains_key("before") && entry_obj.contains_key("after") {
                    return Err(pipeline_config_error(
                        "pipeline.insert entry cannot specify both 'before' and 'after'",
                    ));
                }
                let step_box = instantiate_custom_step(entry)?;
                if let Some(before) = entry_obj.get("before").and_then(Value::as_str) {
                    strategy
                        .insert_before(before, step_box)
                        .map_err(|e| pipeline_config_error(e.to_string()))?;
                } else if let Some(after) = entry_obj.get("after").and_then(Value::as_str) {
                    strategy
                        .insert_after(after, step_box)
                        .map_err(|e| pipeline_config_error(e.to_string()))?;
                } else if let Some(last) = strategy.step_names().last().cloned() {
                    strategy
                        .insert_after(&last, step_box)
                        .map_err(|e| pipeline_config_error(e.to_string()))?;
                }
            }
        }
    }

    const CONFIGURABLE_STEP_FIELDS: &[&str] =
        &["match_modules", "ignore_errors", "pure", "timeout_ms"];
    if let Some(cfg_val) = obj.get("configure") {
        let Some(cfg_map) = cfg_val.as_object() else {
            return Err(pipeline_config_error(
                "pipeline.configure must be an object map keyed by step name",
            ));
        };
        let existing: HashSet<String> = strategy.step_names().into_iter().collect();
        for (step_name, fields_val) in cfg_map {
            if !existing.contains(step_name) {
                return Err(pipeline_config_error(format!(
                    "pipeline.configure references unknown step '{step_name}' not present in strategy '{strategy_name}'"
                )));
            }
            let Some(fields_obj) = fields_val.as_object() else {
                return Err(pipeline_config_error(format!(
                    "pipeline.configure['{step_name}'] must be a mapping"
                )));
            };
            let mut unknown: Vec<&str> = fields_obj
                .keys()
                .map(String::as_str)
                .filter(|k| !CONFIGURABLE_STEP_FIELDS.contains(k))
                .collect();
            if !unknown.is_empty() {
                unknown.sort_unstable();
                return Err(pipeline_config_error(format!(
                    "Unknown configurable field(s) for step '{step_name}': {}",
                    unknown.join(", ")
                )));
            }
            if options.governed && protected.contains(step_name.as_str()) {
                let ignores = fields_obj
                    .get("ignore_errors")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if ignores || fields_obj.contains_key("match_modules") {
                    return Err(pipeline_config_error(format!(
                        "Cannot weaken protected PEP step '{step_name}' in Governed Assembly Mode"
                    )));
                }
            }
        }
    }

    let mut warnings = Vec::new();
    if options.prebuilt_executor_present && !obj.is_empty() {
        warnings.push(
            "Prebuilt Executor takes precedence over declarative mcp.pipeline configuration; \
             pipeline configuration was validated fail-fast but will not replace the injected Executor."
                .to_string(),
        );
    }

    Ok(PipelineCompileResult {
        strategy,
        warnings,
        prebuilt_precedence: options.prebuilt_executor_present,
    })
}

/// Convenience helper returning the compiled Core `ExecutionStrategy` directly.
pub fn build_strategy_from_config(
    pipeline_config: Option<&Value>,
    governed: bool,
) -> Result<ExecutionStrategy, ModuleError> {
    compile_pipeline_config(
        pipeline_config,
        PipelineCompileOptions {
            governed,
            prebuilt_executor_present: false,
        },
    )
    .map(|res| res.strategy)
}
