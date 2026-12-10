//! Official ACL rule engine & unified two-phase Core `Authorizer` adapter for `apcore_kit::config`.
//!
//! Enforces canonical argument predicates (`has_key`, `has_all_keys`, `has_none_of`, plus
//! `allowed_keys`/`denied_keys`), delegation scope ceilings (`scopes`), `roles`, `identity_types`,
//! `max_call_depth`, `$or`, `$not`, canonical `approval: "required"`, and fail-closed semantics.

use std::collections::HashSet;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};

use apcore::authorizer::{
    AccessDecision as CoreAccessDecision, AuthorizationPhase, AuthorizationRequest, Authorizer,
    DecisionVerdict, VisibilityDecision as CoreVisibilityDecision, VisibilityHint,
};
use apcore::context::{Context, Identity};
use apcore::errors::{ErrorCode, ModuleError};
use apcore::registry::ModuleDescriptor;
use apcore::utils::match_pattern;

const VALID_ARGUMENT_PREDICATES: &[&str] = &[
    "has_key",
    "has_all_keys",
    "has_none_of",
    "allowed_keys",
    "denied_keys",
];

pub const EXTERNAL_CALLER: &str = "@external";

#[derive(Debug, Clone)]
pub struct ACLRuleFinding {
    pub rule_index: usize,
    pub condition_path: String,
    pub condition_key: Option<String>,
    pub effect: String,
    pub sync_resolvable: bool,
    pub async_resolvable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalRequirement {
    #[default]
    NotRequired,
    Required,
}

impl ApprovalRequirement {
    #[must_use]
    pub fn is_required(self) -> bool {
        self == Self::Required
    }
}

/// Top-level argument-key projection for `arguments`-scoped ACL rules.
#[derive(Debug, Clone, Default)]
pub struct GovernanceProjection {
    keys: std::collections::BTreeMap<String, Value>,
}

impl GovernanceProjection {
    #[must_use]
    pub fn from_arguments(arguments: &Value) -> Self {
        let keys = arguments
            .as_object()
            .map_or_else(std::collections::BTreeMap::new, |object| {
                object
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect()
            });
        Self { keys }
    }

    #[must_use]
    pub fn contains_key(&self, key: &str) -> bool {
        self.keys.contains_key(key)
    }

    /// Projection as a JSON object for Core-compatible `check_access` callers.
    #[must_use]
    pub fn to_value(&self) -> Value {
        Value::Object(
            self.keys
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        )
    }
}

/// One ACL audit record (PROTOCOL_SPEC section 6.3.1).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp: String,
    pub caller_id: String,
    pub target_id: String,
    pub decision: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_rule: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_rule_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_type: Option<String>,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_depth: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler_error: Option<String>,
    #[serde(default)]
    pub approval_required: bool,
}

pub type AuditLogger = Arc<dyn Fn(&AuditEntry) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ACLEffect {
    Allow,
    Deny,
}

impl std::fmt::Display for ACLEffect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        })
    }
}

impl PartialEq<&str> for ACLEffect {
    fn eq(&self, other: &&str) -> bool {
        matches!(
            (self, *other),
            (Self::Allow, "allow") | (Self::Deny, "deny")
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ACLRule {
    pub callers: Vec<String>,
    pub targets: Vec<String>,
    pub effect: ACLEffect,
    #[serde(default)]
    pub conditions: Option<Value>,
    /// Canonical YAML/JSON form: `"required"` | `"not_required"` | `"none"`.
    #[serde(default)]
    pub approval: Option<ApprovalRequirement>,
    /// Convenience boolean alias (true if either `approval == Some("required")` or `approval_required`).
    #[serde(default)]
    pub approval_required: bool,
    #[serde(default)]
    pub description: Option<String>,
}

impl ACLRule {
    #[must_use]
    pub fn requires_approval(&self) -> bool {
        self.approval_required || self.approval == Some(ApprovalRequirement::Required)
    }

    /// Alias matching Core's `ACLRule::approval_required()`.
    #[must_use]
    pub fn approval_required(&self) -> bool {
        self.requires_approval()
    }

    /// Build a rule from its three required fields.
    #[must_use]
    pub fn new(callers: Vec<String>, targets: Vec<String>, effect: impl AsRef<str>) -> Self {
        Self {
            callers,
            targets,
            effect: if effect.as_ref() == "deny" {
                ACLEffect::Deny
            } else {
                ACLEffect::Allow
            },
            conditions: None,
            approval: None,
            approval_required: false,
            description: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ACLDecision {
    pub access: ACLEffect,
    pub approval_required: bool,
    pub matched_rule_index: Option<usize>,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ACLVisibilityResult {
    pub visible: bool,
    pub approval_required: bool,
    pub approval_conditional: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CondOutcome {
    Match,
    NoMatch,
    Unevaluable,
}

fn has_argument_conditions(cond: Option<&Value>) -> bool {
    let Some(Value::Object(map)) = cond else {
        return false;
    };
    if map.contains_key("arguments") {
        return true;
    }
    if let Some(sub) = map.get("$not") {
        if has_argument_conditions(Some(sub)) {
            return true;
        }
    }
    for key in ["$or", "$and"] {
        if let Some(Value::Array(items)) = map.get(key) {
            if items.iter().any(|item| has_argument_conditions(Some(item))) {
                return true;
            }
        }
    }
    false
}

fn strip_argument_conditions(cond: &Value) -> Option<Value> {
    let obj = cond.as_object()?;
    let mut rest = Map::new();
    for (k, v) in obj {
        if k == "arguments" {
            continue;
        }
        if k == "$and" && v.is_array() {
            let cleaned: Vec<Value> = v
                .as_array()
                .unwrap()
                .iter()
                .filter_map(strip_argument_conditions)
                .collect();
            if !cleaned.is_empty() {
                rest.insert(k.clone(), Value::Array(cleaned));
            }
        } else if k == "$or" && v.is_array() {
            let mut cleaned = Vec::new();
            let mut any_arg_only = false;
            for item in v.as_array().unwrap() {
                if let Some(stripped) = strip_argument_conditions(item) {
                    cleaned.push(stripped);
                } else {
                    any_arg_only = true;
                    break;
                }
            }
            if !any_arg_only && !cleaned.is_empty() {
                rest.insert(k.clone(), Value::Array(cleaned));
            }
        } else if k == "$not" && v.is_object() {
            if has_argument_conditions(Some(v)) {
                continue;
            }
            rest.insert(k.clone(), v.clone());
        } else {
            rest.insert(k.clone(), v.clone());
        }
    }
    if rest.is_empty() {
        None
    } else {
        Some(Value::Object(rest))
    }
}

fn is_scope_enabled_identity(context: Option<&Context<Value>>) -> bool {
    context
        .and_then(|c| c.identity.as_ref())
        .is_some_and(|i| i.scopes().is_some())
}

fn has_nonempty_top_level_scopes(cond: Option<&Value>) -> bool {
    let Some(obj) = cond.and_then(Value::as_object) else {
        return false;
    };
    let Some(arr) = obj.get("scopes").and_then(Value::as_array) else {
        return false;
    };
    !arr.is_empty()
        && arr
            .iter()
            .all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
}

fn match_pattern_list(patterns: &[String], candidate: &str) -> bool {
    match_pattern_list_with_context(patterns, candidate, None)
}

/// Pattern-list matcher with the identity-dependent `@system` principal.
///
/// `@system` matches a call whose identity type is `system` (PROTOCOL_SPEC
/// §6.2, `@system` synthetic principal) — the caller string is never literally
/// `@system`. It is handled here rather than in `match_pattern` so the rule
/// works unchanged inside `$not` and `!` composition.
fn match_pattern_list_with_context(
    patterns: &[String],
    candidate: &str,
    context: Option<&Context<Value>>,
) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let matches = |pattern: &str| {
        if pattern == "@system" {
            context
                .and_then(|ctx| ctx.identity.as_ref())
                .is_some_and(|identity| identity.identity_type() == "system")
        } else if pattern == EXTERNAL_CALLER {
            candidate == EXTERNAL_CALLER
        } else {
            match_pattern(pattern, candidate)
        }
    };
    if patterns[0] == "$not" {
        return !patterns[1..].iter().any(|pattern| matches(pattern));
    }
    let mut positive_matched = false;
    for pattern in patterns {
        if let Some(negated) = pattern.strip_prefix('!') {
            if matches(negated) {
                return false;
            }
        } else if matches(pattern) {
            positive_matched = true;
        }
    }
    positive_matched
}

/// Compute effective scopes across an identity and its delegation chain (intersection ceiling).
fn effective_identity_scopes(identity: &Identity) -> Option<HashSet<String>> {
    let own: Option<HashSet<String>> = identity.scopes().map(|s| s.iter().cloned().collect());
    let Some(parent) = identity.on_behalf_of() else {
        return own;
    };
    let parent_set = effective_identity_scopes(parent);
    match (own, parent_set) {
        (Some(o), Some(p)) => Some(o.intersection(&p).cloned().collect()),
        (Some(o), None) => Some(o),
        (None, Some(p)) => Some(p),
        (None, None) => None,
    }
}

fn pattern_array_shape(patterns: &[String]) -> Option<&'static str> {
    if patterns.is_empty() {
        return Some("the array is empty");
    }
    if patterns.iter().any(String::is_empty) {
        return Some("an element is the empty string");
    }
    let operators = ["$or", "$not"];
    if patterns
        .iter()
        .enumerate()
        .any(|(index, pattern)| index > 0 && operators.contains(&pattern.as_str()))
    {
        return Some("a reserved operator appears after index 0");
    }
    match patterns.first().map(String::as_str) {
        Some("$or") if patterns.len() < 2 => {
            Some("'$or' at index 0 must be followed by at least one pattern")
        }
        Some("$not") if patterns.len() != 2 => Some("'$not' at index 0 takes exactly one operand"),
        _ => None,
    }
}

fn evaluate_arguments_spec(expected: &Value, inputs: Option<&Value>) -> CondOutcome {
    let Some(spec) = expected.as_object() else {
        return CondOutcome::Unevaluable;
    };
    if spec.is_empty() {
        return CondOutcome::Unevaluable;
    }
    for (pred, val) in spec {
        if !VALID_ARGUMENT_PREDICATES.contains(&pred.as_str()) {
            return CondOutcome::Unevaluable;
        }
        let Some(arr) = val.as_array() else {
            return CondOutcome::Unevaluable;
        };
        if arr.is_empty()
            || !arr
                .iter()
                .all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
        {
            return CondOutcome::Unevaluable;
        }
    }
    let Some(Value::Object(in_obj)) = inputs else {
        return CondOutcome::Unevaluable;
    };
    let present: HashSet<&str> = in_obj.keys().map(String::as_str).collect();

    for (pred, val) in spec {
        let names: Vec<&str> = val
            .as_array()
            .expect("validated above")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let ok = match pred.as_str() {
            "has_key" => names.iter().any(|n| present.contains(n)),
            "has_all_keys" => names.iter().all(|n| present.contains(n)),
            "has_none_of" => !names.iter().any(|n| present.contains(n)),
            "allowed_keys" => present.iter().all(|k| names.contains(k)),
            "denied_keys" => !present.iter().any(|k| names.contains(k)),
            _ => return CondOutcome::Unevaluable,
        };
        if !ok {
            return CondOutcome::NoMatch;
        }
    }
    CondOutcome::Match
}

fn precheck_arguments_spec(spec: &Value) -> bool {
    let Some(obj) = spec.as_object() else {
        return false;
    };
    if obj.is_empty() {
        return false;
    }
    for (k, v) in obj {
        if !matches!(
            k.as_str(),
            "has_key" | "has_all_keys" | "has_none_of" | "allowed_keys" | "denied_keys"
        ) {
            return false;
        }
        let Some(arr) = v.as_array() else {
            return false;
        };
        if matches!(k.as_str(), "has_key" | "has_all_keys" | "has_none_of") && arr.is_empty() {
            return false;
        }
        if !arr
            .iter()
            .all(|item| item.as_str().is_some_and(|s| !s.is_empty()))
        {
            return false;
        }
    }
    true
}

/// Whole-tree structural precheck (PROTOCOL_SPEC §6.1.4) run BEFORE any short-circuiting.
fn precheck_condition_tree(cond: &Value) -> bool {
    let Some(map) = cond.as_object() else {
        return false;
    };
    for (key, val) in map {
        match key.as_str() {
            "$and" | "$or" => {
                let Some(arr) = val.as_array() else {
                    return false;
                };
                if arr.is_empty() || !arr.iter().all(precheck_condition_tree) {
                    return false;
                }
            }
            "$not" => {
                if !precheck_condition_tree(val) {
                    return false;
                }
            }
            "roles" | "identity_types" | "scopes" => {
                let Some(arr) = val.as_array() else {
                    return false;
                };
                if !arr
                    .iter()
                    .all(|item| item.as_str().is_some_and(|s| !s.is_empty()))
                {
                    return false;
                }
            }
            "max_call_depth" => {
                if val.as_u64().is_none() {
                    return false;
                }
            }
            "attrs" => {
                if !val.is_object() {
                    return false;
                }
            }
            "arguments" => {
                if !precheck_arguments_spec(val) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn evaluate_condition(
    cond: &Value,
    context: Option<&Context<Value>>,
    inputs: Option<&Value>,
) -> CondOutcome {
    if !precheck_condition_tree(cond) {
        return CondOutcome::Unevaluable;
    }
    let Some(map) = cond.as_object() else {
        return CondOutcome::Unevaluable;
    };
    for (key, expected) in map {
        match key.as_str() {
            "roles" => {
                let Some(arr) = expected.as_array() else {
                    return CondOutcome::Unevaluable;
                };
                let caller_roles: &[String] = context
                    .and_then(|c| c.identity.as_ref())
                    .map(|id| id.roles())
                    .unwrap_or(&[]);
                let matched = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|r| caller_roles.iter().any(|cr| cr == r));
                if !matched {
                    return CondOutcome::NoMatch;
                }
            }
            "identity_types" => {
                let Some(arr) = expected.as_array() else {
                    return CondOutcome::Unevaluable;
                };
                let caller_type = context
                    .and_then(|c| c.identity.as_ref())
                    .map(|id| id.identity_type());
                let Some(ct) = caller_type else {
                    return CondOutcome::NoMatch;
                };
                if !arr.iter().filter_map(Value::as_str).any(|t| t == ct) {
                    return CondOutcome::NoMatch;
                }
            }
            "scopes" => {
                let Some(arr) = expected.as_array() else {
                    return CondOutcome::Unevaluable;
                };
                if !arr
                    .iter()
                    .all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                {
                    return CondOutcome::Unevaluable;
                }
                let Some(ident) = context.and_then(|c| c.identity.as_ref()) else {
                    return CondOutcome::NoMatch;
                };
                let Some(eff_scopes) = effective_identity_scopes(ident) else {
                    return CondOutcome::NoMatch;
                };
                if !arr
                    .iter()
                    .filter_map(Value::as_str)
                    .all(|req| eff_scopes.contains(req))
                {
                    return CondOutcome::NoMatch;
                }
            }
            "max_call_depth" => {
                let Some(limit) = expected.as_u64() else {
                    return CondOutcome::Unevaluable;
                };
                let depth = context.map_or(0u64, |c| c.call_chain.len() as u64);
                if depth > limit {
                    return CondOutcome::NoMatch;
                }
            }
            "arguments" => {
                let res = evaluate_arguments_spec(expected, inputs);
                if res != CondOutcome::Match {
                    return res;
                }
            }
            "$not" => match evaluate_condition(expected, context, inputs) {
                CondOutcome::Unevaluable => return CondOutcome::Unevaluable,
                CondOutcome::Match => return CondOutcome::NoMatch,
                CondOutcome::NoMatch => {}
            },
            "$or" => {
                let Some(branches) = expected.as_array() else {
                    return CondOutcome::Unevaluable;
                };
                if branches.is_empty() {
                    return CondOutcome::Unevaluable;
                }
                let mut any_match = false;
                let mut any_uneval = false;
                for branch in branches {
                    match evaluate_condition(branch, context, inputs) {
                        CondOutcome::Match => {
                            any_match = true;
                            break;
                        }
                        CondOutcome::Unevaluable => any_uneval = true,
                        CondOutcome::NoMatch => {}
                    }
                }
                if !any_match {
                    return if any_uneval {
                        CondOutcome::Unevaluable
                    } else {
                        CondOutcome::NoMatch
                    };
                }
            }
            _ => return CondOutcome::Unevaluable,
        }
    }
    CondOutcome::Match
}

#[derive(Clone)]
pub struct ACL {
    rules: Vec<ACLRule>,
    default_effect: ACLEffect,
    audit_logger: Option<AuditLogger>,
    source_path: Option<PathBuf>,
}

impl std::fmt::Debug for ACL {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ACL")
            .field("rules", &self.rules.len())
            .field("default_effect", &self.default_effect)
            .field("has_audit_logger", &self.audit_logger.is_some())
            .finish_non_exhaustive()
    }
}

impl apcore::acl_provider::AclProvider for ACL {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn check_access(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<Value>>,
        inputs: Option<&Value>,
    ) -> apcore::acl_provider::AccessDecision {
        let decision = ACL::check_access(self, caller_id, target_id, context, inputs);
        apcore::acl_provider::AccessDecision::new(
            match decision.access {
                ACLEffect::Allow => "allow",
                ACLEffect::Deny => "deny",
            },
            decision.approval_required,
            decision.matched_rule_index,
            decision.reason,
        )
    }

    fn evaluate_visibility(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<Value>>,
    ) -> Option<apcore::capability::AccessHint> {
        let visibility = ACL::evaluate_visibility(self, caller_id, target_id, context);
        if !visibility.visible {
            return None;
        }
        if visibility.approval_conditional {
            Some(apcore::capability::AccessHint::Conditional)
        } else if visibility.approval_required {
            Some(apcore::capability::AccessHint::RequiresApproval)
        } else {
            Some(apcore::capability::AccessHint::Allowed)
        }
    }
}

impl From<&str> for ACLEffect {
    fn from(value: &str) -> Self {
        if value == "allow" {
            Self::Allow
        } else {
            Self::Deny
        }
    }
}

impl From<String> for ACLEffect {
    fn from(value: String) -> Self {
        Self::from(value.as_str())
    }
}

impl ACL {
    pub fn new(
        rules: Vec<ACLRule>,
        default_effect: impl Into<ACLEffect>,
    ) -> Result<Self, ModuleError> {
        let default_effect = default_effect.into();
        for (idx, rule) in rules.iter().enumerate() {
            if rule.callers.is_empty() {
                return Err(ModuleError::new(
                    ErrorCode::ACLRuleError,
                    format!("ACL rule[{idx}] must specify at least one caller pattern"),
                ));
            }
            if rule.targets.is_empty() {
                return Err(ModuleError::new(
                    ErrorCode::ACLRuleError,
                    format!("ACL rule[{idx}] must specify at least one target pattern"),
                ));
            }
            if let Some(reason) = pattern_array_shape(&rule.callers) {
                return Err(ModuleError::new(
                    ErrorCode::ACLRuleError,
                    format!("Rule {idx} 'callers' has an illegal pattern-array shape: {reason}"),
                ));
            }
            if let Some(reason) = pattern_array_shape(&rule.targets) {
                return Err(ModuleError::new(
                    ErrorCode::ACLRuleError,
                    format!("Rule {idx} 'targets' has an illegal pattern-array shape: {reason}"),
                ));
            }
            let _ = idx;
            if rule.effect == ACLEffect::Deny && rule.requires_approval() {
                return Err(ModuleError::new(
                    ErrorCode::ACLRuleError,
                    format!("ACL rule[{idx}] cannot require approval on a deny rule"),
                ));
            }
        }
        Ok(Self {
            rules,
            default_effect,
            audit_logger: None,
            source_path: None,
        })
    }

    /// Fallible constructor accepting a string effect and an ignored audit slot
    /// for source compatibility with the legacy Core signature.
    pub fn try_new(
        rules: Vec<ACLRule>,
        default_effect: impl Into<ACLEffect>,
        _audit: Option<AuditLogger>,
    ) -> Result<Self, ModuleError> {
        Self::new(rules, default_effect)
    }

    /// Load an ACL YAML document.
    ///
    /// # Errors
    ///
    /// Returns a [`ModuleError`] when the file is missing, unreadable, not a
    /// mapping, or contains a structurally invalid rule.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ModuleError> {
        let path = path.as_ref();
        let raw = std::fs::read_to_string(path).map_err(|error| {
            ModuleError::new(
                ErrorCode::ConfigNotFound,
                format!("ACL file not found '{}': {error}", path.display()),
            )
        })?;
        let document: Value = serde_yaml_ng::from_str(&raw).map_err(|error| {
            ModuleError::new(
                ErrorCode::ACLRuleError,
                format!("Invalid YAML in '{}': {error}", path.display()),
            )
        })?;
        let object = document.as_object().ok_or_else(|| {
            ModuleError::new(ErrorCode::ACLRuleError, "ACL config must be a mapping")
        })?;
        let default_effect = match object.get("default_effect").and_then(Value::as_str) {
            None | Some("deny") => ACLEffect::Deny,
            Some("allow") => ACLEffect::Allow,
            Some(other) => {
                return Err(ModuleError::new(
                    ErrorCode::ACLRuleError,
                    format!("Rule has invalid effect '{other}'"),
                ));
            }
        };
        let rules_value = object.get("rules").ok_or_else(|| {
            ModuleError::new(
                ErrorCode::ACLRuleError,
                "ACL config missing required 'rules' key",
            )
        })?;
        let raw_rules = rules_value
            .as_array()
            .ok_or_else(|| ModuleError::new(ErrorCode::ACLRuleError, "'rules' must be a list"))?;
        let known = [
            "callers",
            "targets",
            "effect",
            "conditions",
            "approval",
            "description",
            "name",
        ];
        let mut rules = Vec::with_capacity(raw_rules.len());
        for (index, entry) in raw_rules.iter().enumerate() {
            let rule = entry.as_object().ok_or_else(|| {
                ModuleError::new(
                    ErrorCode::ACLRuleError,
                    format!("ACL rule[{index}] must be a mapping"),
                )
            })?;
            let unknown: Vec<&str> = rule
                .keys()
                .map(String::as_str)
                .filter(|key| !known.contains(key))
                .collect();
            if !unknown.is_empty() {
                // §6.1 rule-key closure: report EVERY unknown key, not just the
                // first. Stopping at the first forces an operator into one
                // restart per typo, and a reserved-plus-invented pair is the
                // shape this fixture uses to make that visible.
                let named = unknown
                    .iter()
                    .map(|key| format!("'{key}'"))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(ModuleError::new(
                    ErrorCode::ACLRuleError,
                    format!("Rule {index} carries {named}"),
                ));
            }
            let callers = rule
                .get("callers")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let targets = rule
                .get("targets")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let effect = match rule.get("effect").and_then(Value::as_str) {
                None | Some("allow") => ACLEffect::Allow,
                Some("deny") => ACLEffect::Deny,
                Some(other) => {
                    return Err(ModuleError::new(
                        ErrorCode::ACLRuleError,
                        format!("Rule {index} has invalid effect '{other}'"),
                    ));
                }
            };
            rules.push(ACLRule {
                callers,
                targets,
                effect,
                conditions: rule.get("conditions").cloned(),
                approval: rule.get("approval").and_then(Value::as_str).map(|value| {
                    if value == "required" {
                        ApprovalRequirement::Required
                    } else {
                        ApprovalRequirement::NotRequired
                    }
                }),
                approval_required: false,
                description: rule
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
            });
        }
        let mut acl = Self::new(rules, default_effect)?;
        acl.source_path = Some(path.to_path_buf());
        Ok(acl)
    }

    /// Load `acl/global_acl.yaml` from the configured root, or `None`.
    ///
    /// # Errors
    ///
    /// Propagates parse and validation failures from [`Self::load`].
    pub fn discover(config: &crate::config::Config) -> Result<Option<Self>, ModuleError> {
        let raw_root = config
            .get("acl.root")
            .and_then(Value::as_str)
            .unwrap_or("./acl");
        let root = config
            .resolve_path("acl.root")
            .unwrap_or_else(|| PathBuf::from(raw_root));
        if !root.exists() {
            return Ok(None);
        }
        let path = if root.is_dir() {
            let candidate = root.join("global_acl.yaml");
            if !candidate.exists() {
                return Ok(None);
            }
            candidate
        } else {
            root
        };
        Self::load(path).map(Some)
    }

    /// Replace the audit callback.
    pub fn set_audit_logger<F>(&mut self, logger: F)
    where
        F: Fn(&AuditEntry) + Send + Sync + 'static,
    {
        self.audit_logger = Some(Arc::new(logger));
    }

    /// Re-read the document this ACL was loaded from.
    ///
    /// # Errors
    ///
    /// Propagates parse and validation failures from [`Self::load`].
    pub fn reload(&mut self) -> Result<(), ModuleError> {
        let Some(path) = self.source_path.clone() else {
            return Ok(());
        };
        let next = Self::load(path)?;
        self.rules = next.rules;
        self.default_effect = next.default_effect;
        Ok(())
    }

    /// Structural findings for `apcli acl validate` (diagnostics only).
    #[must_use]
    pub fn validate_rules(&self) -> Vec<ACLRuleFinding> {
        #[derive(Clone)]
        struct Frame<'a> {
            value: &'a Value,
            path: String,
        }
        let known = [
            "roles",
            "identity_types",
            "scopes",
            "max_call_depth",
            "arguments",
            "$or",
            "$and",
            "$not",
        ];
        let mut findings = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            if let Some(conditions) = rule.conditions.as_ref() {
                let mut stack = vec![Frame {
                    value: conditions,
                    path: String::new(),
                }];
                while let Some(frame) = stack.pop() {
                    let Some(object) = frame.value.as_object() else {
                        continue;
                    };
                    for (key, value) in object {
                        let path = if frame.path.is_empty() {
                            key.clone()
                        } else {
                            format!("{}.{key}", frame.path)
                        };
                        if !known.contains(&key.as_str()) {
                            findings.push(ACLRuleFinding {
                                rule_index: index,
                                condition_path: path,
                                condition_key: Some(key.clone()),
                                effect: rule.effect.to_string(),
                                sync_resolvable: false,
                                async_resolvable: false,
                            });
                            continue;
                        }
                        if key == "$or" || key == "$and" {
                            if let Some(branches) = value.as_array() {
                                for (branch_index, branch) in branches.iter().enumerate() {
                                    stack.push(Frame {
                                        value: branch,
                                        path: format!("{path}[{branch_index}]"),
                                    });
                                }
                            }
                        } else if key == "$not" {
                            stack.push(Frame { value, path });
                        }
                    }
                }
            }
            for field in ["callers", "targets"] {
                let patterns = if field == "callers" {
                    &rule.callers
                } else {
                    &rule.targets
                };
                if patterns.len() == 2
                    && patterns.first().is_some_and(|value| value == "$not")
                    && patterns.get(1).is_some_and(|value| value == "*")
                {
                    findings.push(ACLRuleFinding {
                        rule_index: index,
                        condition_path: field.to_string(),
                        condition_key: None,
                        effect: rule.effect.to_string(),
                        sync_resolvable: false,
                        async_resolvable: false,
                    });
                }
            }
        }
        findings
    }

    #[must_use]
    pub fn default_effect(&self) -> &'static str {
        match self.default_effect {
            ACLEffect::Allow => "allow",
            ACLEffect::Deny => "deny",
        }
    }

    #[must_use]
    pub fn rules(&self) -> &[ACLRule] {
        &self.rules
    }

    /// Project this ACL into Core's legacy `ACL` value for `Executor::set_acl`
    /// while both call paths exist during the 0.35 bridge.
    #[cfg(feature = "cli")]
    #[must_use]
    pub fn to_core_acl(&self) -> apcore::ACL {
        let rules = self
            .rules
            .iter()
            .map(|rule| {
                let mut core_rule = apcore::ACLRule::new(
                    rule.callers.clone(),
                    rule.targets.clone(),
                    match rule.effect {
                        ACLEffect::Allow => "allow",
                        ACLEffect::Deny => "deny",
                    },
                );
                core_rule.description = rule.description.clone();
                core_rule.conditions = rule.conditions.clone();
                core_rule
            })
            .collect();
        apcore::ACL::new(
            rules,
            match self.default_effect {
                ACLEffect::Allow => "allow",
                ACLEffect::Deny => "deny",
            },
            None,
        )
    }

    /// Boolean compatibility accessor (fails closed on approval).
    #[must_use]
    pub fn check(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<Value>>,
    ) -> bool {
        let decision = self.check_access(caller_id, target_id, context, None);
        decision.access == ACLEffect::Allow && !decision.approval_required
    }

    /// Structured access check (and one audit entry per call).
    #[must_use]
    pub fn check_access(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<Value>>,
        inputs: Option<&Value>,
    ) -> ACLDecision {
        let decision = self.check_access_inner(caller_id, target_id, context, inputs);
        self.emit_audit(caller_id, target_id, context, &decision);
        decision
    }

    fn emit_audit(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<Value>>,
        decision: &ACLDecision,
    ) {
        let Some(logger) = self.audit_logger.as_ref() else {
            return;
        };
        let identity = context.and_then(|ctx| ctx.identity.as_ref());
        let entry = AuditEntry {
            timestamp: chrono::Utc::now().to_rfc3339(),
            caller_id: caller_id.unwrap_or(EXTERNAL_CALLER).to_string(),
            target_id: target_id.to_string(),
            decision: match decision.access {
                ACLEffect::Allow => "allow",
                ACLEffect::Deny => "deny",
            }
            .to_string(),
            reason: decision.reason.clone(),
            matched_rule: decision
                .matched_rule_index
                .and_then(|index| self.rules.get(index))
                .and_then(|rule| rule.description.clone()),
            matched_rule_index: decision.matched_rule_index,
            identity_type: identity.map(|identity| identity.identity_type().to_string()),
            roles: identity.map_or_else(Vec::new, |identity| identity.roles().to_vec()),
            call_depth: context.map(|ctx| ctx.call_chain.len()),
            trace_id: context.map(|ctx| ctx.trace_id.clone()),
            handler_error: None,
            approval_required: decision.approval_required,
        };
        logger(&entry);
    }

    fn check_access_inner(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<Value>>,
        inputs: Option<&Value>,
    ) -> ACLDecision {
        let effective_caller = caller_id.filter(|s| !s.is_empty()).unwrap_or("@external");
        let scoped_identity = is_scope_enabled_identity(context);
        let mut pending_approval = false;

        for (idx, rule) in self.rules.iter().enumerate() {
            let caller_ok =
                match_pattern_list_with_context(&rule.callers, effective_caller, context);
            let target_ok = match_pattern_list(&rule.targets, target_id);
            if !caller_ok || !target_ok {
                continue;
            }
            if rule.effect == ACLEffect::Allow
                && scoped_identity
                && !has_nonempty_top_level_scopes(rule.conditions.as_ref())
            {
                let matches = match &rule.conditions {
                    None => true,
                    Some(cond) => evaluate_condition(cond, context, inputs) == CondOutcome::Match,
                };
                if matches {
                    return ACLDecision {
                        access: ACLEffect::Deny,
                        approval_required: false,
                        matched_rule_index: Some(idx),
                        reason: "scoped_identity_unscoped_allow_denied".to_string(),
                    };
                }
                continue;
            }
            match &rule.conditions {
                None => {
                    return ACLDecision {
                        access: rule.effect,
                        approval_required: rule.effect == ACLEffect::Allow
                            && (rule.requires_approval() || pending_approval),
                        matched_rule_index: Some(idx),
                        reason: "rule_match".to_string(),
                    };
                }
                Some(cond) => match evaluate_condition(cond, context, inputs) {
                    CondOutcome::Match => {
                        return ACLDecision {
                            access: rule.effect,
                            approval_required: rule.effect == ACLEffect::Allow
                                && (rule.requires_approval() || pending_approval),
                            matched_rule_index: Some(idx),
                            reason: "rule_match".to_string(),
                        };
                    }
                    CondOutcome::Unevaluable => {
                        if rule.effect == ACLEffect::Deny {
                            return ACLDecision {
                                access: ACLEffect::Deny,
                                approval_required: false,
                                matched_rule_index: Some(idx),
                                reason: "rule_unevaluable_fail_closed".to_string(),
                            };
                        }
                        if rule.requires_approval() {
                            pending_approval = true;
                        }
                    }
                    CondOutcome::NoMatch => {}
                },
            }
        }
        let final_access = if scoped_identity {
            ACLEffect::Deny
        } else {
            self.default_effect
        };
        ACLDecision {
            access: final_access,
            approval_required: final_access == ACLEffect::Allow && pending_approval,
            matched_rule_index: None,
            reason: if scoped_identity {
                "scoped_identity_default_denied".to_string()
            } else if self.rules.is_empty() {
                "no_rules".to_string()
            } else {
                "default_effect".to_string()
            },
        }
    }

    #[must_use]
    pub fn evaluate_visibility(
        &self,
        caller_id: Option<&str>,
        target_id: &str,
        context: Option<&Context<Value>>,
    ) -> ACLVisibilityResult {
        let effective_caller = caller_id.filter(|s| !s.is_empty()).unwrap_or("@external");
        let scoped_identity = is_scope_enabled_identity(context);
        let mut conditional = false;
        let mut pending_approval = false;

        for rule in &self.rules {
            let caller_ok =
                match_pattern_list_with_context(&rule.callers, effective_caller, context);
            let target_ok = match_pattern_list(&rule.targets, target_id);
            if !caller_ok || !target_ok {
                continue;
            }
            if rule.effect == ACLEffect::Allow
                && scoped_identity
                && !has_nonempty_top_level_scopes(rule.conditions.as_ref())
            {
                let matches = match &rule.conditions {
                    None => true,
                    Some(cond) => {
                        let non_arg = if has_argument_conditions(Some(cond)) {
                            strip_argument_conditions(cond)
                        } else {
                            Some(cond.clone())
                        };
                        match non_arg {
                            None => true,
                            Some(na) => {
                                evaluate_condition(&na, context, None) == CondOutcome::Match
                            }
                        }
                    }
                };
                if matches {
                    return ACLVisibilityResult {
                        visible: false,
                        approval_required: false,
                        approval_conditional: false,
                    };
                }
                continue;
            }
            let Some(cond) = &rule.conditions else {
                return ACLVisibilityResult {
                    visible: rule.effect == ACLEffect::Allow,
                    approval_required: rule.effect == ACLEffect::Allow
                        && (rule.requires_approval() || pending_approval),
                    approval_conditional: conditional,
                };
            };
            if has_argument_conditions(Some(cond)) {
                if let Some(non_arg) = strip_argument_conditions(cond) {
                    match evaluate_condition(&non_arg, context, None) {
                        CondOutcome::NoMatch => continue,
                        CondOutcome::Unevaluable if rule.effect == ACLEffect::Deny => {
                            return ACLVisibilityResult {
                                visible: false,
                                approval_required: false,
                                approval_conditional: false,
                            };
                        }
                        CondOutcome::Unevaluable => {
                            if rule.effect == ACLEffect::Allow && rule.requires_approval() {
                                pending_approval = true;
                            }
                            continue;
                        }
                        CondOutcome::Match => {}
                    }
                }
                if rule.effect == ACLEffect::Allow {
                    return ACLVisibilityResult {
                        visible: true,
                        approval_required: rule.requires_approval() || pending_approval,
                        approval_conditional: true,
                    };
                }
                conditional = true;
                continue;
            }
            match evaluate_condition(cond, context, None) {
                CondOutcome::Match => {
                    return ACLVisibilityResult {
                        visible: rule.effect == ACLEffect::Allow,
                        approval_required: rule.effect == ACLEffect::Allow
                            && (rule.requires_approval() || pending_approval),
                        approval_conditional: conditional,
                    };
                }
                CondOutcome::Unevaluable => {
                    if rule.effect == ACLEffect::Deny {
                        return ACLVisibilityResult {
                            visible: false,
                            approval_required: false,
                            approval_conditional: false,
                        };
                    }
                    if rule.requires_approval() {
                        pending_approval = true;
                    }
                }
                CondOutcome::NoMatch => {}
            }
        }
        let final_visible = if scoped_identity {
            false
        } else {
            self.default_effect == ACLEffect::Allow
        };
        ACLVisibilityResult {
            visible: final_visible,
            approval_required: final_visible && pending_approval,
            approval_conditional: if final_visible { conditional } else { false },
        }
    }
}

/// Official `ACLAuthorizer` implementing Core's unified two-phase `Authorizer` trait.
#[derive(Debug, Clone)]
pub struct ACLAuthorizer {
    acl: ACL,
}

impl ACLAuthorizer {
    #[must_use]
    pub fn new(acl: ACL) -> Self {
        Self { acl }
    }

    #[must_use]
    pub fn acl(&self) -> &ACL {
        &self.acl
    }
}

#[async_trait]
impl Authorizer for ACLAuthorizer {
    async fn authorize(
        &self,
        request: &AuthorizationRequest,
    ) -> Result<CoreAccessDecision, ModuleError> {
        let caller = request
            .caller_id
            .as_deref()
            .or(request.context.caller_id.as_deref());
        let ann_requires_approval = request.annotations.requires_approval;
        if request.phase == AuthorizationPhase::PreExecute {
            let vis =
                self.acl
                    .evaluate_visibility(caller, &request.module_id, Some(&request.context));
            if !vis.visible {
                return Ok(CoreAccessDecision::deny(format!(
                    "Access denied for '{}'",
                    request.module_id
                )));
            }
            if vis.approval_conditional {
                let mut d = CoreAccessDecision::new(DecisionVerdict::AllowConditional);
                d.reason = Some(
                    "Deferred to post_validation for conditional/argument policy evaluation"
                        .to_string(),
                );
                return Ok(d);
            }
            if vis.approval_required || ann_requires_approval {
                let mut d = CoreAccessDecision::new(DecisionVerdict::RequireApproval);
                d.approval_required = true;
                d.reason = Some(format!("Approval required for '{}'", request.module_id));
                return Ok(d);
            }
            return Ok(CoreAccessDecision::allow());
        }

        let decision = self.acl.check_access(
            caller,
            &request.module_id,
            Some(&request.context),
            request.inputs.as_ref(),
        );
        let rule_id = decision.matched_rule_index.map(|i| i.to_string());
        if decision.access != ACLEffect::Allow {
            let mut d = CoreAccessDecision::deny(decision.reason);
            d.rule_id = rule_id;
            return Ok(d);
        }
        if decision.approval_required || ann_requires_approval {
            let mut d = CoreAccessDecision::new(DecisionVerdict::RequireApproval);
            d.approval_required = true;
            d.reason = Some(decision.reason);
            d.rule_id = rule_id;
            return Ok(d);
        }
        let mut d = CoreAccessDecision::allow();
        d.reason = Some(decision.reason);
        d.rule_id = rule_id;
        Ok(d)
    }

    fn check_visibility(
        &self,
        module_id: &str,
        descriptor: &ModuleDescriptor,
        context: &Context<Value>,
    ) -> Result<CoreVisibilityDecision, ModuleError> {
        let ann_requires_approval = descriptor
            .annotations
            .as_ref()
            .is_some_and(|a| a.requires_approval);
        let vis =
            self.acl
                .evaluate_visibility(context.caller_id.as_deref(), module_id, Some(context));
        if !vis.visible {
            return Ok(CoreVisibilityDecision::new(false, VisibilityHint::Denied));
        }
        if vis.approval_conditional {
            return Ok(CoreVisibilityDecision::new(
                true,
                VisibilityHint::Conditional,
            ));
        }
        if vis.approval_required || ann_requires_approval {
            return Ok(CoreVisibilityDecision::new(
                true,
                VisibilityHint::RequiresApproval,
            ));
        }
        Ok(CoreVisibilityDecision::new(true, VisibilityHint::Allowed))
    }
}
