//! Official ACL rule engine & unified two-phase Core `Authorizer` adapter for `apcore_kit::config`.
//!
//! Enforces canonical argument predicates (`has_key`, `has_all_keys`, `has_none_of`, plus
//! `allowed_keys`/`denied_keys`), delegation scope ceilings (`scopes`), `roles`, `identity_types`,
//! `max_call_depth`, `$or`, `$not`, canonical `approval: "required"`, and fail-closed semantics.

use std::collections::HashSet;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ACLEffect {
    Allow,
    Deny,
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
    pub approval: Option<String>,
    /// Convenience boolean alias (true if either `approval == Some("required")` or `approval_required`).
    #[serde(default)]
    pub approval_required: bool,
    #[serde(default)]
    pub description: Option<String>,
}

impl ACLRule {
    #[must_use]
    pub fn requires_approval(&self) -> bool {
        self.approval_required || self.approval.as_deref() == Some("required")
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
    if patterns.is_empty() {
        return false;
    }
    if patterns[0] == "$not" {
        return !patterns[1..].iter().any(|p| match_pattern(p, candidate));
    }
    let mut positive_matched = false;
    for pat in patterns {
        if let Some(neg) = pat.strip_prefix('!') {
            if match_pattern(neg, candidate) {
                return false;
            }
        } else if match_pattern(pat, candidate) {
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

#[derive(Debug, Clone)]
pub struct ACL {
    rules: Vec<ACLRule>,
    default_effect: ACLEffect,
}

impl ACL {
    pub fn new(rules: Vec<ACLRule>, default_effect: ACLEffect) -> Result<Self, ModuleError> {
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
            if let Some(ap) = &rule.approval {
                if ap != "required" && ap != "not_required" && ap != "none" {
                    return Err(ModuleError::new(
                        ErrorCode::ACLRuleError,
                        format!("ACL rule[{idx}] has invalid approval value '{ap}'"),
                    ));
                }
            }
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
        })
    }

    #[must_use]
    pub fn check_access(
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
            let caller_ok = match_pattern_list(&rule.callers, effective_caller);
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
            let caller_ok = match_pattern_list(&rule.callers, effective_caller);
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
