//! Structured `ContextLogger`, `RedactionConfig`, and `ObsLoggingMiddleware` for `apcore_kit::ops`.
//!
//! Unconditionally preserves correlation fields (`trace_id`, `span_id`, `caller_id`,
//! `module_id`, `target_id`).

use regex::Regex;
use serde_json::{Map, Value};

use apcore::context::Context;
use apcore::executor::REDACTED_VALUE;

pub const PROTECTED_LOG_FIELDS: &[&str] =
    &["trace_id", "span_id", "caller_id", "module_id", "target_id"];

pub const DEFAULT_SENSITIVE_KEYS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "access_key",
    "private_key",
    "authorization",
    "credential",
    "ssn",
    "credit_card",
    "_secret_*",
];

fn match_glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut matched = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            matched = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            matched += 1;
            ti = matched;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn key_matches(key: &str, patterns: &[String]) -> bool {
    let lower = key.to_lowercase();
    for pat in patterns {
        let p = pat.to_lowercase();
        if p.contains('*') || p.contains('?') {
            if match_glob(&p, &lower) {
                return true;
            }
        } else if lower.contains(&p) {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone)]
pub struct RedactionConfig {
    pub enabled: bool,
    pub sensitive_keys: Vec<String>,
    pub regex_patterns: Vec<Regex>,
    pub replacement: String,
    pub max_regex_scan_length: usize,
}

impl Default for RedactionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            sensitive_keys: DEFAULT_SENSITIVE_KEYS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            regex_patterns: Vec::new(),
            replacement: REDACTED_VALUE.to_string(),
            max_regex_scan_length: 65_536,
        }
    }
}

impl RedactionConfig {
    pub fn with_regex_patterns(mut self, patterns: &[&str]) -> Result<Self, regex::Error> {
        let mut compiled = Vec::with_capacity(patterns.len());
        for p in patterns {
            compiled.push(Regex::new(&format!("(?i){p}"))?);
        }
        self.regex_patterns = compiled;
        Ok(self)
    }

    #[must_use]
    pub fn redact_value(&self, value: &Value) -> Value {
        if !self.enabled || self.regex_patterns.is_empty() {
            return value.clone();
        }
        let Some(s) = value.as_str() else {
            return value.clone();
        };
        if s.len() > self.max_regex_scan_length {
            return Value::String(self.replacement.clone());
        }
        for pat in &self.regex_patterns {
            if pat.is_match(s) {
                return Value::String(self.replacement.clone());
            }
        }
        value.clone()
    }

    #[must_use]
    pub fn redact_map(&self, data: &Map<String, Value>) -> Map<String, Value> {
        if !self.enabled {
            return data.clone();
        }
        let mut out = Map::new();
        for (k, v) in data {
            if PROTECTED_LOG_FIELDS.contains(&k.as_str()) {
                out.insert(k.clone(), v.clone());
                continue;
            }
            if key_matches(k, &self.sensitive_keys) {
                out.insert(k.clone(), Value::String(self.replacement.clone()));
            } else {
                match v {
                    Value::Object(sub) => {
                        out.insert(k.clone(), Value::Object(self.redact_map(sub)));
                    }
                    Value::Array(arr) => {
                        let mapped = arr
                            .iter()
                            .map(|item| match item {
                                Value::Object(sub) => Value::Object(self.redact_map(sub)),
                                other => self.redact_value(other),
                            })
                            .collect();
                        out.insert(k.clone(), Value::Array(mapped));
                    }
                    other => {
                        out.insert(k.clone(), self.redact_value(other));
                    }
                }
            }
        }
        out
    }
}

#[derive(Debug, Default, Clone)]
pub struct ContextLogger {
    redaction: RedactionConfig,
}

impl ContextLogger {
    #[must_use]
    pub fn new(redaction: RedactionConfig) -> Self {
        Self { redaction }
    }

    #[must_use]
    pub fn format_fields(
        &self,
        context: Option<&Context<Value>>,
        fields: &Map<String, Value>,
    ) -> Map<String, Value> {
        let mut merged = fields.clone();
        if let Some(ctx) = context {
            merged
                .entry("trace_id".to_string())
                .or_insert_with(|| Value::String(ctx.trace_id.clone()));
            if let Some(caller) = &ctx.caller_id {
                merged
                    .entry("caller_id".to_string())
                    .or_insert_with(|| Value::String(caller.clone()));
            }
        }
        self.redaction.redact_map(&merged)
    }

    #[must_use]
    pub fn info(
        &self,
        message: &str,
        context: Option<&Context<Value>>,
        fields: &Map<String, Value>,
    ) -> Map<String, Value> {
        let out = self.format_fields(context, fields);
        tracing::info!(message = %message, fields = ?out);
        out
    }
}
