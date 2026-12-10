//! Pack envelope signing-input construction and Ed25519 verification.

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde_json::{Map, Value};

use crate::packs::canonical_json::{canonicalize_json, PackError};

fn signature_error(message: impl Into<String>) -> PackError {
    PackError {
        code: "PACK_SIGNATURE_INVALID".to_string(),
        message: message.into(),
    }
}

const DEFAULT_PURPOSE: &str = "apcore-packs";

fn strict_b64(value: &str) -> Result<Vec<u8>, PackError> {
    if value.chars().any(char::is_whitespace) {
        return Err(signature_error("invalid base64"));
    }
    let decoded = STANDARD
        .decode(value)
        .map_err(|_| signature_error("invalid base64"))?;
    if STANDARD.encode(&decoded) != value {
        return Err(signature_error("non-canonical base64"));
    }
    Ok(decoded)
}

fn strict_b64url(value: &str) -> Result<Vec<u8>, PackError> {
    if value.chars().any(char::is_whitespace) {
        return Err(signature_error("invalid base64url"));
    }
    let decoded = URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|_| signature_error("invalid base64url"))?;
    if URL_SAFE_NO_PAD.encode(&decoded) != value {
        return Err(signature_error("non-canonical base64url"));
    }
    Ok(decoded)
}

fn role_path(role: &str) -> Option<&'static str> {
    match role {
        "catalog" => Some("catalog"),
        "pack" => Some("pack"),
        "release" => Some("release"),
        _ => None,
    }
}

pub fn signing_input(
    envelope: &Map<String, Value>,
    role: &str,
    scope: Option<&str>,
    purpose: Option<&str>,
    key_id: Option<&str>,
) -> Result<Vec<u8>, PackError> {
    let path = role_path(role).ok_or_else(|| signature_error("unknown role"))?;
    let signature = envelope.get("signature").and_then(Value::as_object);
    let effective_scope = scope
        .or_else(|| envelope.get("scope").and_then(Value::as_str))
        .unwrap_or("default");
    let effective_key = key_id
        .or_else(|| {
            signature
                .and_then(|sig| sig.get("key_id"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    let mut payload = envelope.clone();
    payload.remove("signature");
    let canonical = canonicalize_json(&Value::Object(payload).to_string())?;
    Ok(format!(
        "{}/{path}/v1/{effective_scope}/{effective_key}\n{canonical}",
        purpose.unwrap_or(DEFAULT_PURPOSE)
    )
    .into_bytes())
}

pub fn verify_envelope(
    envelope: &Map<String, Value>,
    source_config: &Map<String, Value>,
    role: &str,
    source_overrides: &Map<String, Value>,
) -> Result<String, PackError> {
    let keys = source_overrides
        .get("public_keys")
        .or_else(|| source_config.get("public_keys"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let revoked: Vec<&str> = source_config
        .get("revoked_key_ids")
        .and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let signature = envelope
        .get("signature")
        .and_then(Value::as_object)
        .ok_or_else(|| signature_error("missing signature"))?;
    let key_id = signature
        .get("key_id")
        .and_then(Value::as_str)
        .ok_or_else(|| signature_error("missing key id"))?;
    if keys
        .iter()
        .any(|key| key.get("d").is_some_and(|value| !value.is_null()))
    {
        return Err(signature_error("private key material"));
    }
    let key = keys
        .iter()
        .find(|key| key.get("kid").and_then(Value::as_str) == Some(key_id))
        .ok_or_else(|| PackError {
            code: "PACK_KEY_UNKNOWN".to_string(),
            message: format!("unknown key {key_id}"),
        })?;
    if revoked.contains(&key_id) {
        return Err(PackError {
            code: "PACK_KEY_REVOKED".to_string(),
            message: format!("revoked key {key_id}"),
        });
    }
    if signature.get("alg").and_then(Value::as_str) != Some("Ed25519")
        || key.get("alg").and_then(Value::as_str) != Some("Ed25519")
    {
        return Err(signature_error("unsupported algorithm"));
    }
    if key.get("kty").and_then(Value::as_str) != Some("OKP")
        || key.get("crv").and_then(Value::as_str) != Some("Ed25519")
    {
        return Err(signature_error("unsupported key type"));
    }
    let public_bytes = strict_b64url(key.get("x").and_then(Value::as_str).unwrap_or(""))?;
    let key_array: [u8; 32] = public_bytes
        .as_slice()
        .try_into()
        .map_err(|_| signature_error("invalid public key length"))?;
    let verifying_key =
        VerifyingKey::from_bytes(&key_array).map_err(|_| signature_error("invalid public key"))?;
    let signature_bytes = strict_b64(signature.get("sig").and_then(Value::as_str).unwrap_or(""))?;
    let sig_array: [u8; 64] = signature_bytes
        .as_slice()
        .try_into()
        .map_err(|_| signature_error("invalid signature length"))?;
    let signature_value = Signature::from_bytes(&sig_array);

    let scope = source_overrides
        .get("scope")
        .and_then(Value::as_str)
        .or_else(|| envelope.get("scope").and_then(Value::as_str))
        .or_else(|| source_config.get("scope").and_then(Value::as_str))
        .unwrap_or("default");
    let message = signing_input(
        envelope,
        role,
        Some(scope),
        source_overrides
            .get("purpose_prefix")
            .and_then(Value::as_str)
            .or(Some(DEFAULT_PURPOSE)),
        Some(key_id),
    )
    .map_err(|_| signature_error("signature verification failed"))?;
    verifying_key
        .verify(&message, &signature_value)
        .map_err(|_| signature_error("signature verification failed"))?;
    Ok(STANDARD.encode(message))
}
