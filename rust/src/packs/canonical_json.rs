//! Canonical JSON encoding for pack manifests.

use serde_json::Value;
use std::collections::HashSet;

const MAX_DEPTH: usize = 64;
const SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone)]
pub struct PackError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for PackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PackError {}

impl PackError {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: "PACK_INVALID_MANIFEST".to_string(),
            message: message.into(),
        }
    }
}

fn scan(raw: &str) -> Result<(), PackError> {
    let chars: Vec<char> = raw.chars().collect();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut key_start = 0usize;
    let mut stack: Vec<(HashSet<String>, bool, bool)> = Vec::new(); // keys, is_object, expect_key
    for (i, ch) in chars.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if *ch == '\\' {
                escaped = true;
            } else if *ch == '"' {
                in_string = false;
                if let Some((keys, true, true)) = stack.last_mut() {
                    let text: String = chars[key_start..=i].iter().collect();
                    let key: String = serde_json::from_str(&text)
                        .map_err(|error| PackError::invalid(error.to_string()))?;
                    if !keys.insert(key.clone()) {
                        return Err(PackError::invalid(format!("duplicate key {key}")));
                    }
                    if let Some(frame) = stack.last_mut() {
                        frame.2 = false;
                    }
                }
            }
            continue;
        }
        match ch {
            '"' => {
                in_string = true;
                key_start = i;
            }
            '{' | '[' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(PackError::invalid("maximum depth exceeded"));
                }
                stack.push((HashSet::new(), *ch == '{', *ch == '{'));
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                stack.pop();
            }
            ',' => {
                if let Some(frame) = stack.last_mut() {
                    if frame.1 {
                        frame.2 = true;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn normalize_numbers(value: &mut Value) {
    match value {
        Value::Number(number) => {
            if let Some(unsigned) = number.as_u64() {
                if unsigned > SAFE_INTEGER {
                    if let Some(float) = number.as_f64() {
                        *value = Value::from(float);
                    }
                }
            } else if let Some(signed) = number.as_i64() {
                if signed.unsigned_abs() > SAFE_INTEGER {
                    if let Some(float) = number.as_f64() {
                        *value = Value::from(float);
                    }
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize_numbers),
        Value::Object(object) => object.values_mut().for_each(normalize_numbers),
        _ => {}
    }
}

fn number_text(value: &Value) -> Result<String, PackError> {
    if let Some(unsigned) = value.as_u64() {
        return Ok(unsigned.to_string());
    }
    if let Some(signed) = value.as_i64() {
        return Ok(signed.to_string());
    }
    let Some(float) = value.as_f64() else {
        return Err(PackError::invalid("unsupported number"));
    };
    if !float.is_finite() {
        return Err(PackError::invalid("non-finite number"));
    }
    if float == 0.0 {
        return Ok("0".to_string());
    }
    let abs = float.abs();
    if float.fract() == 0.0 && abs < 1e21 {
        return Ok(format!("{float:.0}"));
    }
    if (1e-6..1e21).contains(&abs) {
        let mut text = format!("{float}");
        if text.contains('e') {
            text = format!("{float:.15}");
            text = text.trim_end_matches('0').trim_end_matches('.').to_string();
        }
        return Ok(text);
    }
    let text = format!("{float:e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent = exponent.parse::<i32>().unwrap_or(0);
    let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
    Ok(if exponent >= 0 {
        format!("{mantissa}e+{exponent}")
    } else {
        format!("{mantissa}e{exponent}")
    })
}

fn dump(value: &Value) -> Result<String, PackError> {
    match value {
        Value::Null => Ok("null".to_string()),
        Value::Bool(boolean) => Ok(boolean.to_string()),
        Value::String(text) => {
            serde_json::to_string(text).map_err(|e| PackError::invalid(e.to_string()))
        }
        Value::Number(_) => number_text(value),
        Value::Array(items) => {
            let mut out = String::from("[");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&dump(item)?);
            }
            out.push(']');
            Ok(out)
        }
        Value::Object(object) => {
            let mut entries: Vec<(&String, &Value)> = object.iter().collect();
            entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
            let mut out = String::from("{");
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(
                    &serde_json::to_string(key).map_err(|e| PackError::invalid(e.to_string()))?,
                );
                out.push(':');
                out.push_str(&dump(item)?);
            }
            out.push('}');
            Ok(out)
        }
    }
}

pub fn canonicalize_json(raw_json: &str) -> Result<String, PackError> {
    scan(raw_json)?;
    let mut value: Value =
        serde_json::from_str(raw_json).map_err(|e| PackError::invalid(e.to_string()))?;
    normalize_numbers(&mut value);
    dump(&value)
}
