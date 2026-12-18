use std::sync::OnceLock;

use apcore::{ErrorCode, ModuleError};
use regex::Regex;
use serde_json::Value;

use crate::config::Config;
use crate::toolkit::types::ScannedModule;

#[derive(Debug, Default)]
pub(super) struct ValidationLimits {
    description_max: Option<usize>,
    documentation_max: Option<usize>,
    tags_pattern: Option<Regex>,
    require_semver: bool,
}

impl ValidationLimits {
    pub(super) fn from_config(config: &Config) -> Result<Self, ModuleError> {
        let limit = |key| {
            config
                .get(key)
                .and_then(Value::as_u64)
                .and_then(|value| usize::try_from(value).ok())
        };
        let tags_pattern = config
            .get("validation.binding.tags_pattern")
            .and_then(Value::as_str)
            .filter(|pattern| !pattern.is_empty())
            .map(Regex::new)
            .transpose()
            .map_err(|error| {
                ModuleError::new(
                    ErrorCode::official("BINDING_FILE_INVALID"),
                    format!("Invalid validation.binding.tags_pattern: {error}"),
                )
            })?;
        Ok(Self {
            description_max: limit("validation.binding.description_max_length"),
            documentation_max: limit("validation.binding.documentation_max_length"),
            tags_pattern,
            require_semver: config
                .get("validation.binding.version_require_semver")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    pub(super) fn check(&self, module: &ScannedModule) -> Result<(), String> {
        let id = &module.module_id;
        for (field, value, max) in [
            (
                "description",
                Some(module.description.as_str()),
                self.description_max,
            ),
            (
                "documentation",
                module.documentation.as_deref(),
                self.documentation_max,
            ),
        ] {
            if let (Some(value), Some(max)) = (value, max) {
                let len = value.chars().count();
                if len > max {
                    return Err(format!(
                        "binding '{id}' field '{field}' is {len} characters, over the {max} configured by validation.binding.{field}_max_length"
                    ));
                }
            }
        }

        if let Some(pattern) = &self.tags_pattern {
            if let Some(tag) = module.tags.iter().find(|tag| !pattern.is_match(tag)) {
                return Err(format!(
                    "binding '{id}' tag '{tag}' does not match validation.binding.tags_pattern '{}'",
                    pattern.as_str()
                ));
            }
        }

        if self.require_semver && !semver_pattern().is_match(&module.version) {
            return Err(format!(
                "binding '{id}' version '{}' is not SemVer, required by validation.binding.version_require_semver",
                module.version
            ));
        }
        Ok(())
    }
}

fn semver_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(concat!(
            r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)",
            r"(?:-((?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)",
            r"(?:\.(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*))?",
            r"(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$",
        ))
        .expect("valid SemVer grammar")
    })
}
