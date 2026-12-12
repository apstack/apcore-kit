//! Value types owned by the Kit ACL rule engine.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The JSON type of one top-level argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JsonType {
    Null,
    Boolean,
    Number,
    String,
    Array,
    Object,
}

impl JsonType {
    /// The canonical lowercase type name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Boolean => "boolean",
            Self::Number => "number",
            Self::String => "string",
            Self::Array => "array",
            Self::Object => "object",
        }
    }

    fn of(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(_) => Self::Boolean,
            Value::Number(_) => Self::Number,
            Value::String(_) => Self::String,
            Value::Array(_) => Self::Array,
            Value::Object(_) => Self::Object,
        }
    }
}

/// Argument names and JSON types available to ACL conditions.
///
/// The host computes this projection from the arguments. It carries no
/// argument values and implements no wire deserialization.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GovernanceProjection {
    keys: BTreeMap<String, JsonType>,
}

impl GovernanceProjection {
    /// Project only top-level object keys, excluding the approval credential.
    #[must_use]
    pub fn from_arguments(arguments: &Value) -> Self {
        let keys = arguments.as_object().map_or_else(BTreeMap::new, |object| {
            object
                .iter()
                .filter(|(key, _)| key.as_str() != apcore::policy::APPROVAL_TOKEN_KEY)
                .map(|(key, value)| (key.clone(), JsonType::of(value)))
                .collect()
        });
        Self { keys }
    }

    /// Whether the call carried an argument named `key`.
    #[must_use]
    pub fn contains_key(&self, key: &str) -> bool {
        self.keys.contains_key(key)
    }

    /// A JSON object with the projected keys and null placeholder values.
    #[must_use]
    pub fn to_value(&self) -> Value {
        Value::Object(
            self.keys
                .keys()
                .map(|key| (key.clone(), Value::Null))
                .collect(),
        )
    }

    /// Projected keys in lexicographic order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.keys.keys().map(String::as_str)
    }

    /// The JSON type of the argument, if present.
    #[must_use]
    pub fn type_of(&self, key: &str) -> Option<JsonType> {
        self.keys.get(key).copied()
    }

    /// Number of projected arguments.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Whether there are any projected arguments.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// One Kit ACL decision, including the independent approval requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AccessDecision {
    /// `"allow"` or `"deny"`.
    pub access: String,
    /// Whether a call that otherwise passes must receive approval.
    pub approval_required: bool,
    /// Index of the rule deciding access, if a rule matched.
    pub matched_rule_index: Option<usize>,
    /// `"rule_match"`, `"default_effect"` or `"no_rules"`.
    pub reason: String,
}

impl AccessDecision {
    /// Build a rule engine decision.
    #[must_use]
    pub fn new(
        access: impl Into<String>,
        approval_required: bool,
        matched_rule_index: Option<usize>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            access: access.into(),
            approval_required,
            matched_rule_index,
            reason: reason.into(),
        }
    }

    /// Whether the rule engine allows the call, before checking approval.
    #[must_use]
    pub fn is_allowed(&self) -> bool {
        self.access == "allow"
    }
}
