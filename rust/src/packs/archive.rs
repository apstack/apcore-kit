//! Pack archive parsing with strict path, size, and integrity checks.

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use unicode_normalization::UnicodeNormalization;

use flate2::read::{DeflateDecoder, GzDecoder};
use serde_json::Value;

use crate::packs::canonical_json::{canonicalize_json, PackError};
use crate::packs::signature::verify_envelope;

const DEFAULT_MAX: usize = 64 * 1024 * 1024;
const MAX_DEPTH: usize = 15;
const MAX_PATH: usize = 180;
const DEFAULT_EXTENSIONS: &[&str] = &["json", "yaml", "yml", "md", "txt", "html", "xml"];

#[derive(Debug, Clone)]
pub struct ArchiveLimits {
    pub max_archive_bytes: usize,
    pub max_entry_bytes: usize,
    pub max_unpacked_bytes: usize,
    pub max_entries: usize,
    pub max_plaintext_bytes: usize,
    pub allowed_extensions: Vec<String>,
    pub package_root: Option<String>,
}

impl Default for ArchiveLimits {
    fn default() -> Self {
        Self {
            max_archive_bytes: DEFAULT_MAX,
            max_entry_bytes: 16 * 1024 * 1024,
            max_unpacked_bytes: DEFAULT_MAX,
            max_entries: 10_000,
            max_plaintext_bytes: DEFAULT_MAX,
            allowed_extensions: DEFAULT_EXTENSIONS.iter().map(ToString::to_string).collect(),
            package_root: None,
        }
    }
}

impl ArchiveLimits {
    #[must_use]
    pub fn from_options(options: &serde_json::Map<String, Value>) -> Self {
        let mut limits = Self::default();
        if let Some(value) = options.get("max_archive_bytes").and_then(Value::as_u64) {
            limits.max_archive_bytes = value as usize;
        }
        if let Some(value) = options.get("max_entry_bytes").and_then(Value::as_u64) {
            limits.max_entry_bytes = value as usize;
        }
        if let Some(value) = options.get("max_unpacked_bytes").and_then(Value::as_u64) {
            limits.max_unpacked_bytes = value as usize;
        }
        if let Some(value) = options.get("max_entries").and_then(Value::as_u64) {
            limits.max_entries = value as usize;
        }
        if let Some(value) = options.get("max_plaintext_bytes").and_then(Value::as_u64) {
            limits.max_plaintext_bytes = value as usize;
        }
        if let Some(values) = options.get("allowed_extensions").and_then(Value::as_array) {
            limits.allowed_extensions = values
                .iter()
                .filter_map(Value::as_str)
                .map(|value| value.trim_start_matches('.').to_lowercase())
                .collect();
        }
        if let Some(root) = options.get("package_root").and_then(Value::as_str) {
            limits.package_root = Some(root.to_owned());
        }
        limits
    }
}

fn fail(code: &str, message: impl Into<String>) -> PackError {
    PackError {
        code: code.to_string(),
        message: message.into(),
    }
}

fn safe_path(name: &str, limits: &ArchiveLimits, is_dir: bool) -> Result<String, PackError> {
    if name.contains('\0') || name.contains('\\') {
        return Err(fail("PACK_UNSAFE_PATH", name));
    }
    if name.nfc().collect::<String>() != name {
        return Err(fail("PACK_UNSAFE_PATH", name));
    }
    if name.chars().count() > MAX_PATH {
        return Err(fail("PACK_UNSAFE_PATH", name));
    }
    if name.starts_with('/') || name.starts_with("//") {
        return Err(fail("PACK_UNSAFE_PATH", name));
    }
    if name.len() >= 2 && name.as_bytes()[1] == b':' {
        return Err(fail("PACK_UNSAFE_PATH", name));
    }
    let parts: Vec<&str> = name.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || *part == "." || *part == "..")
    {
        return Err(fail("PACK_UNSAFE_PATH", name));
    }
    if parts.len() > MAX_DEPTH + 1 {
        return Err(fail("PACK_UNSAFE_PATH", name));
    }
    for part in &parts {
        if part
            .chars()
            .any(|ch| matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        {
            return Err(fail("PACK_UNSAFE_PATH", name));
        }
        if part.ends_with(' ') || part.ends_with('.') || part.starts_with('.') {
            return Err(fail("PACK_UNSAFE_PATH", name));
        }
        let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem[3..].parse::<u8>().is_ok())
        {
            return Err(fail("PACK_UNSAFE_PATH", name));
        }
    }
    if !is_dir {
        let last = parts.last().unwrap();
        let ext = last
            .rsplit_once('.')
            .map_or(String::new(), |(_, ext)| ext.to_lowercase());
        if !limits
            .allowed_extensions
            .iter()
            .any(|allowed| allowed == &ext)
        {
            return Err(fail("PACK_UNSAFE_PATH", name));
        }
    }
    if let Some(root) = limits.package_root.as_deref() {
        let root = root.trim_end_matches(['\\', '/']);
        let full = format!("{root}\\{}", name.replace('/', "\\"));
        if full.encode_utf16().count() > 240 {
            return Err(fail("PACK_UNSAFE_PATH", name));
        }
    }
    Ok(name.to_string())
}

fn read_u16(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}
fn read_u32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn extra_has_zip64(extra: &[u8]) -> bool {
    let mut offset = 0;
    while offset + 4 <= extra.len() {
        if read_u16(extra, offset) == 1 {
            return true;
        }
        offset += 4 + read_u16(extra, offset + 2) as usize;
    }
    false
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

fn zip_files(data: &[u8], limits: &ArchiveLimits) -> Result<BTreeMap<String, String>, PackError> {
    struct Local<'a> {
        flags: u16,
        method: u16,
        crc: u32,
        csize: u32,
        usize: u32,
        name: &'a [u8],
        extra: &'a [u8],
        payload: &'a [u8],
    }
    let mut locals = Vec::new();
    let mut pos = 0usize;
    while data.get(pos..pos + 4) == Some(b"PK\x03\x04") {
        let flags = read_u16(data, pos + 6);
        let method = read_u16(data, pos + 8);
        let crc = read_u32(data, pos + 14);
        let csize = read_u32(data, pos + 18) as usize;
        let usize_ = read_u32(data, pos + 22);
        let nlen = read_u16(data, pos + 26) as usize;
        let elen = read_u16(data, pos + 28) as usize;
        let name = &data[pos + 30..pos + 30 + nlen];
        let extra = &data[pos + 30 + nlen..pos + 30 + nlen + elen];
        let payload_start = pos + 30 + nlen + elen;
        locals.push(Local {
            flags,
            method,
            crc,
            csize: csize as u32,
            usize: usize_,
            name,
            extra,
            payload: &data[payload_start..payload_start + csize],
        });
        pos = payload_start + csize;
    }
    struct Central<'a> {
        disk: u16,
        flags: u16,
        method: u16,
        crc: u32,
        csize: u32,
        usize: u32,
        name: &'a [u8],
        extra: &'a [u8],
        ext_attr: u32,
    }
    let mut central = Vec::new();
    while data.get(pos..pos + 4) == Some(b"PK\x01\x02") {
        let nlen = read_u16(data, pos + 28) as usize;
        let elen = read_u16(data, pos + 30) as usize;
        let clen = read_u16(data, pos + 32) as usize;
        central.push(Central {
            disk: read_u16(data, pos + 34),
            flags: read_u16(data, pos + 8),
            method: read_u16(data, pos + 10),
            crc: read_u32(data, pos + 16),
            csize: read_u32(data, pos + 20),
            usize: read_u32(data, pos + 24),
            name: &data[pos + 46..pos + 46 + nlen],
            extra: &data[pos + 46 + nlen..pos + 46 + nlen + elen],
            ext_attr: read_u32(data, pos + 38),
        });
        pos += 46 + nlen + elen + clen;
    }
    if locals.len() != central.len() {
        return Err(fail("PACK_INVALID_MANIFEST", "local/central mismatch"));
    }
    if central.len() > limits.max_entries {
        return Err(fail("PACK_ARCHIVE_LIMIT_EXCEEDED", "entries"));
    }
    if let Some(eocd) = data.windows(4).rposition(|w| w == b"PK\x05\x06") {
        if data.len() >= eocd + 20 {
            if read_u16(data, eocd + 4) != 0 || read_u16(data, eocd + 6) != 0 {
                return Err(fail("PACK_INVALID_MANIFEST", "multidisk"));
            }
            if read_u16(data, eocd + 8) == 0xFFFF || read_u16(data, eocd + 10) == 0xFFFF {
                return Err(fail("PACK_INVALID_MANIFEST", "zip64"));
            }
        }
    }
    let mut files = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut dirs = HashSet::new();
    let mut dir_names: BTreeMap<String, String> = BTreeMap::new();
    let mut total = 0usize;
    for (local, meta) in locals.iter().zip(central.iter()) {
        if meta.disk != 0 {
            return Err(fail("PACK_INVALID_MANIFEST", "multidisk"));
        }
        if extra_has_zip64(meta.extra) || extra_has_zip64(local.extra) {
            return Err(fail("PACK_INVALID_MANIFEST", "zip64"));
        }
        if meta.flags & 1 != 0 {
            return Err(fail("PACK_INVALID_MANIFEST", "encrypted"));
        }
        if meta.flags & 8 != 0 {
            return Err(fail("PACK_INVALID_MANIFEST", "descriptor"));
        }
        if meta.method != 0 && meta.method != 8 {
            return Err(fail("PACK_INVALID_MANIFEST", "method"));
        }
        if local.flags != meta.flags
            || local.method != meta.method
            || local.crc != meta.crc
            || local.csize != meta.csize
            || local.usize != meta.usize
        {
            return Err(fail("PACK_INVALID_MANIFEST", "header disagreement"));
        }
        if local.name != meta.name {
            return Err(fail("PACK_UNSAFE_PATH", "local name"));
        }
        let name = if meta.flags & 0x800 != 0 {
            String::from_utf8(meta.name.to_vec()).map_err(|_| fail("PACK_UNSAFE_PATH", "utf8"))?
        } else if meta.name.iter().all(u8::is_ascii) {
            String::from_utf8(meta.name.to_vec()).map_err(|_| fail("PACK_UNSAFE_PATH", "ascii"))?
        } else {
            return Err(fail("PACK_UNSAFE_PATH", "non-ascii"));
        };
        let is_dir = name.ends_with('/');
        let safe = safe_path(name.trim_end_matches('/'), limits, is_dir)?;
        let key = safe.to_lowercase();
        if seen.contains(&key) && !is_dir {
            return Err(fail("PACK_UNSAFE_PATH", &safe));
        }
        seen.insert(key.clone());
        let parts: Vec<&str> = safe.split('/').collect();
        for index in 1..parts.len() {
            let parent = parts[..index].join("/");
            let folded = parent.to_lowercase();
            if let Some(existing) = dir_names.get(&folded) {
                if existing != &parent {
                    return Err(fail("PACK_UNSAFE_PATH", &safe));
                }
            }
            dir_names.insert(folded, parent);
        }
        if is_dir {
            dirs.insert(key);
            continue;
        }
        if dirs.contains(&key) {
            return Err(fail("PACK_UNSAFE_PATH", &safe));
        }
        if (meta.ext_attr >> 16) & 0o170000 == 0o120000 {
            return Err(fail("PACK_UNSAFE_PATH", &safe));
        }
        if meta.usize as usize > limits.max_entry_bytes {
            return Err(fail("PACK_ARCHIVE_LIMIT_EXCEEDED", "entry"));
        }
        let mut decoded = Vec::new();
        if meta.method == 0 {
            decoded.extend_from_slice(local.payload);
        } else {
            DeflateDecoder::new(local.payload)
                .read_to_end(&mut decoded)
                .map_err(|_| fail("PACK_DIGEST_MISMATCH", "deflate"))?;
        }
        if decoded.len() > limits.max_entry_bytes {
            return Err(fail("PACK_ARCHIVE_LIMIT_EXCEEDED", "entry"));
        }
        if decoded.len() != meta.usize as usize {
            return Err(fail("PACK_DIGEST_MISMATCH", "size"));
        }
        if crc32(&decoded) != meta.crc {
            return Err(fail("PACK_DIGEST_MISMATCH", "crc"));
        }
        total += decoded.len();
        if total > limits.max_unpacked_bytes {
            return Err(fail("PACK_ARCHIVE_LIMIT_EXCEEDED", "unpacked"));
        }
        files.insert(
            safe,
            String::from_utf8(decoded).map_err(|_| fail("PACK_INVALID_MANIFEST", "utf8"))?,
        );
    }
    for name in files.keys() {
        let parts: Vec<&str> = name.split('/').collect();
        for index in 1..parts.len() {
            if files.contains_key(&parts[..index].join("/")) {
                return Err(fail("PACK_UNSAFE_PATH", name));
            }
        }
    }
    Ok(files)
}

fn tar_files(data: &[u8], limits: &ArchiveLimits) -> Result<BTreeMap<String, String>, PackError> {
    let mut raw = Vec::new();
    GzDecoder::new(data)
        .read_to_end(&mut raw)
        .map_err(|_| fail("PACK_INVALID_MANIFEST", "gzip"))?;
    for offset in (0..raw.len().saturating_sub(512)).step_by(512) {
        let block = &raw[offset..offset + 512];
        if block.iter().all(|byte| *byte == 0) {
            continue;
        }
        if matches!(block[156], b'x' | b'g') {
            return Err(fail("PACK_UNSAFE_PATH", "pax extended header"));
        }
    }
    let mut archive = tar::Archive::new(std::io::Cursor::new(raw));
    let mut files = BTreeMap::new();
    let mut total = 0usize;
    let mut count = 0usize;
    let entries = archive
        .entries()
        .map_err(|_| fail("PACK_INVALID_MANIFEST", "tar"))?;
    for entry in entries {
        let mut entry = entry.map_err(|_| fail("PACK_INVALID_MANIFEST", "tar entry"))?;
        count += 1;
        if count > limits.max_entries {
            return Err(fail("PACK_ARCHIVE_LIMIT_EXCEEDED", "entries"));
        }
        let header = entry.header();
        let kind = header.entry_type();
        let path = entry
            .path()
            .map_err(|_| fail("PACK_UNSAFE_PATH", "tar path"))?;
        let name = path.to_string_lossy().to_string();
        if kind.is_symlink()
            || kind.is_hard_link()
            || kind.is_fifo()
            || matches!(kind, tar::EntryType::Char | tar::EntryType::Block)
        {
            return Err(fail("PACK_UNSAFE_PATH", name));
        }
        if kind == tar::EntryType::XGlobalHeader || kind == tar::EntryType::XHeader {
            return Err(fail("PACK_UNSAFE_PATH", name));
        }
        if kind.is_dir() {
            safe_path(name.trim_end_matches('/'), limits, true)?;
            continue;
        }
        if !kind.is_file() {
            return Err(fail("PACK_UNSAFE_PATH", name));
        }
        let safe = safe_path(&name, limits, false)?;
        let size = entry.size() as usize;
        if size > limits.max_entry_bytes {
            return Err(fail("PACK_ARCHIVE_LIMIT_EXCEEDED", "entry"));
        }
        let mut payload = Vec::new();
        entry
            .read_to_end(&mut payload)
            .map_err(|_| fail("PACK_INVALID_MANIFEST", "tar read"))?;
        total += payload.len();
        if total > limits.max_unpacked_bytes {
            return Err(fail("PACK_ARCHIVE_LIMIT_EXCEEDED", "unpacked"));
        }
        files.insert(
            safe,
            String::from_utf8(payload).map_err(|_| fail("PACK_INVALID_MANIFEST", "utf8"))?,
        );
    }
    Ok(files)
}

pub fn extract_artifact(
    catalog_json: &str,
    wire: &[u8],
    source_config: &serde_json::Map<String, Value>,
    limits: &ArchiveLimits,
    decryptor: Option<&str>,
    validator: Option<&str>,
    hook_calls: &mut std::collections::HashMap<String, usize>,
) -> Result<BTreeMap<String, String>, PackError> {
    let canonical = canonicalize_json(catalog_json)?;
    let catalog: Value = serde_json::from_str(&canonical)
        .map_err(|e| fail("PACK_INVALID_MANIFEST", e.to_string()))?;
    let catalog_obj = catalog
        .as_object()
        .ok_or_else(|| fail("PACK_INVALID_MANIFEST", "catalog"))?;
    verify_envelope(
        catalog_obj,
        source_config,
        "catalog",
        &serde_json::Map::new(),
    )?;
    let packs = catalog_obj
        .get("packs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let artifact = packs
        .first()
        .and_then(|pack| pack.get("artifact"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if wire.len() > limits.max_archive_bytes {
        return Err(fail("PACK_ARCHIVE_LIMIT_EXCEEDED", "archive"));
    }
    if artifact.get("size_bytes").and_then(Value::as_u64) != Some(wire.len() as u64) {
        return Err(fail("PACK_DIGEST_MISMATCH", "size"));
    }
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(wire));
    if artifact.get("sha256").and_then(Value::as_str) != Some(digest.as_str()) {
        return Err(fail("PACK_DIGEST_MISMATCH", "sha256"));
    }
    let mut payload = wire.to_vec();
    if artifact.get("encrypted").and_then(Value::as_bool) == Some(true) {
        let Some(decryptor) = decryptor else {
            return Err(fail("PACK_DECRYPTION_REQUIRED", "decryptor"));
        };
        *hook_calls.entry("decryptor".to_string()).or_insert(0) += 1;
        if decryptor != "xor_byte" {
            return Err(fail("PACK_DECRYPTION_FAILED", "decryptor"));
        }
        payload = payload.into_iter().map(|byte| byte ^ 90).collect();
        if payload.len() > limits.max_plaintext_bytes {
            return Err(fail("PACK_ARCHIVE_LIMIT_EXCEEDED", "plaintext"));
        }
        if let Some(expected) = artifact.get("plaintext_sha256").and_then(Value::as_str) {
            let actual = format!("{:x}", Sha256::digest(&payload));
            if actual != expected {
                return Err(fail("PACK_DIGEST_MISMATCH", "plaintext"));
            }
        }
    }
    if let Some(validator) = validator {
        *hook_calls.entry("validator".to_string()).or_insert(0) += 1;
        if validator == "reject" || validator == "throw" {
            return Err(fail("PACK_CONTENT_INVALID", "validator"));
        }
    }
    match artifact.get("format").and_then(Value::as_str) {
        Some("json") => {
            if payload.len() > limits.max_entry_bytes {
                return Err(fail("PACK_ARCHIVE_LIMIT_EXCEEDED", "entry"));
            }
            let text =
                String::from_utf8(payload).map_err(|_| fail("PACK_INVALID_MANIFEST", "utf8"))?;
            canonicalize_json(&text)?;
            let document: Value = serde_json::from_str(&text)
                .map_err(|e| fail("PACK_INVALID_MANIFEST", e.to_string()))?;
            if let Some(object) = document.as_object() {
                if object.contains_key("signature") {
                    verify_envelope(object, source_config, "pack", &serde_json::Map::new())?;
                }
            }
            Ok(BTreeMap::from([("payload.json".to_string(), text)]))
        }
        Some("zip") => zip_files(&payload, limits),
        Some("tar.gz") | Some("tgz") => tar_files(&payload, limits),
        _ => Err(fail("PACK_INVALID_MANIFEST", "unsupported format")),
    }
}
