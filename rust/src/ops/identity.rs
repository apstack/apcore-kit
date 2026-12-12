//! Contextual identity extraction & credential-safe redaction for ops audit events.
//!
//! Enforces D-93 (bare-substring redaction) and D-118 (omitting empty `roles`).

use serde_json::{Map, Value};

use apcore::context::{Context, Identity};

const IDENTITY_SENSITIVE_SUBSTRINGS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "key",
    "auth",
    "credential",
    "cookie",
    "session",
    "bearer",
];

const IDENTITY_REDACTED_TOKEN: &str = "<redacted>";

const IDENTITY_RESERVED_KEYS: &[&str] = &[
    "id",
    "type",
    "roles",
    "actor_id",
    "subject_id",
    "delegation_depth",
    "issuer",
    "scopes",
    "on_behalf_of",
];

#[must_use]
pub fn extract_caller_id(context: Option<&Context<Value>>) -> String {
    if let Some(caller) = context.and_then(|c| c.caller_id.as_deref()) {
        if !caller.is_empty() {
            return caller.to_string();
        }
    }
    if let Some(identity) = context.and_then(|c| c.identity.as_ref()) {
        if !identity.id().is_empty() {
            return identity.id().to_string();
        }
    }
    "@external".to_string()
}

pub(crate) fn extract_actor_id(context: Option<&Context<Value>>) -> String {
    context
        .and_then(|context| context.identity.as_ref())
        .map(Identity::id)
        .filter(|id| !id.is_empty())
        .map_or_else(|| extract_caller_id(context), str::to_string)
}

fn is_sensitive_attr(name: &str) -> bool {
    let lower = name.to_lowercase();
    IDENTITY_SENSITIVE_SUBSTRINGS
        .iter()
        .any(|sub| lower.contains(sub))
}

fn redact_nested(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if is_sensitive_attr(k) {
                    out.insert(k.clone(), Value::String(IDENTITY_REDACTED_TOKEN.into()));
                } else {
                    out.insert(k.clone(), redact_nested(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(redact_nested).collect()),
        other => other.clone(),
    }
}

fn identity_snapshot(identity: &Identity) -> Map<String, Value> {
    let mut snap = Map::new();
    snap.insert("id".to_string(), Value::String(identity.id().to_string()));
    snap.insert(
        "type".to_string(),
        Value::String(identity.identity_type().to_string()),
    );
    if !identity.roles().is_empty() {
        snap.insert(
            "roles".to_string(),
            Value::Array(
                identity
                    .roles()
                    .iter()
                    .map(|r| Value::String(r.clone()))
                    .collect(),
            ),
        );
    }
    if let Some(parent) = identity.on_behalf_of() {
        snap.insert(
            "on_behalf_of".to_string(),
            Value::Object(identity_snapshot(parent)),
        );
    }
    for (k, v) in identity.attrs() {
        if IDENTITY_RESERVED_KEYS.contains(&k.as_str()) {
            continue;
        }
        if is_sensitive_attr(k) {
            snap.insert(k.clone(), Value::String(IDENTITY_REDACTED_TOKEN.into()));
        } else {
            snap.insert(k.clone(), redact_nested(v));
        }
    }
    snap
}

#[must_use]
pub fn extract_identity_dict(context: Option<&Context<Value>>) -> Option<Value> {
    let identity = context?.identity.as_ref()?;
    Some(Value::Object(identity_snapshot(identity)))
}

#[must_use]
pub fn audit_payload_extras(context: Option<&Context<Value>>) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert(
        "caller_id".to_string(),
        Value::String(extract_caller_id(context)),
    );
    if let Some(ident) = extract_identity_dict(context) {
        map.insert("identity".to_string(), ident);
    }
    map
}
