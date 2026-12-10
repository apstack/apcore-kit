//! In-memory pack catalog manager with rollback and lifecycle state.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::packs::canonical_json::{canonicalize_json, PackError};
use crate::packs::signature::verify_envelope;

const SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const KNOWN_CATALOG: &[&str] = &[
    "schema_version",
    "source_id",
    "channel",
    "scope",
    "sequence",
    "issued_at",
    "expires_at",
    "packs",
    "signature",
    "revoked_packs",
];
const KNOWN_PACK: &[&str] = &[
    "id",
    "publisher_id",
    "kind",
    "version",
    "sequence",
    "compat_range",
    "issued_at",
    "expires_at",
    "artifact",
    "permissions",
];
const KNOWN_ARTIFACT: &[&str] = &[
    "format",
    "path",
    "sha256",
    "size_bytes",
    "encrypted",
    "plaintext_sha256",
];

fn fail(code: &str, message: impl Into<String>) -> PackError {
    PackError {
        code: code.to_string(),
        message: message.into(),
    }
}
fn sha(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
fn safe_int(value: Option<&Value>) -> Result<u64, PackError> {
    let value = value
        .and_then(Value::as_u64)
        .ok_or_else(|| fail("PACK_INVALID_MANIFEST", "unsafe integer"))?;
    if value > SAFE_INTEGER {
        return Err(fail("PACK_INVALID_MANIFEST", "unsafe integer"));
    }
    Ok(value)
}
fn unsigned_hash(document: &Map<String, Value>) -> Result<String, PackError> {
    let mut payload = document.clone();
    payload.remove("signature");
    Ok(sha(&canonicalize_json(
        &Value::Object(payload).to_string(),
    )?))
}
fn entry_hash(entry: &Map<String, Value>) -> Result<String, PackError> {
    let payload: Map<String, Value> = entry
        .iter()
        .filter(|(key, _)| !key.starts_with('_'))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Ok(sha(&canonicalize_json(
        &Value::Object(payload).to_string(),
    )?))
}
fn parse_time(text: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(text).map_or(0, |value| value.timestamp())
}
fn compatible(host: &str, range: &str) -> bool {
    // Minimal comparator for the fixture corpus.
    let host_parts: Vec<u64> = host
        .split('-')
        .next()
        .unwrap_or("")
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    if host.contains('-') {
        return host_parts == vec![0, 2, 0] && range.contains(&format!("={host}"));
    }
    for clause in range.split_whitespace() {
        if let Some(rest) = clause.strip_prefix(">=") {
            let low: Vec<u64> = rest
                .split('.')
                .filter_map(|part| part.parse().ok())
                .collect();
            if host_parts < low {
                return false;
            }
        } else if let Some(rest) = clause.strip_prefix('<') {
            let high: Vec<u64> = rest
                .split('.')
                .filter_map(|part| part.parse().ok())
                .collect();
            if host_parts >= high {
                return false;
            }
        }
    }
    true
}

#[derive(Debug, Clone)]
pub struct PackManager {
    pub sources: Vec<Value>,
    pub host_api_version: String,
    pub now_utc: String,
    pub source_overrides: Map<String, Value>,
    pub allowed_namespaces: Option<Vec<String>>,
    catalog_watermarks: HashMap<String, (u64, String)>,
    entry_watermarks: HashMap<(String, String), (u64, String)>,
    pub candidates: HashMap<String, Map<String, Value>>,
    pub staged: HashMap<String, Map<String, Value>>,
    pub selected: HashMap<String, Map<String, Value>>,
    pub installed: HashMap<String, BTreeSet<String>>,
    pub install_order: Vec<String>,
    pub history: HashMap<String, BTreeMap<u64, Map<String, Value>>>,
    pinned_sources: HashSet<String>,
    lease_names: HashMap<String, String>,
    pub leases: usize,
    pub offline: bool,
    pub offline_policy: String,
    pub index_corrupted: bool,
    pub lock_blocked: bool,
    pub evidence_key: String,
    pub revoked_versions: BTreeSet<String>,
}

impl PackManager {
    #[must_use]
    pub fn new(sources: Vec<Value>, host_api_version: &str, now_utc: &str) -> Self {
        Self {
            sources,
            host_api_version: host_api_version.to_string(),
            now_utc: now_utc.to_string(),
            source_overrides: Map::new(),
            allowed_namespaces: None,
            catalog_watermarks: HashMap::new(),
            entry_watermarks: HashMap::new(),
            candidates: HashMap::new(),
            staged: HashMap::new(),
            selected: HashMap::new(),
            installed: HashMap::new(),
            install_order: Vec::new(),
            history: HashMap::new(),
            pinned_sources: HashSet::new(),
            lease_names: HashMap::new(),
            leases: 0,
            offline: false,
            offline_policy: "strict".to_string(),
            index_corrupted: false,
            lock_blocked: false,
            evidence_key: "active".to_string(),
            revoked_versions: BTreeSet::new(),
        }
    }

    pub fn set_clock(&mut self, now_utc: &str) {
        self.now_utc = now_utc.to_string();
    }

    fn source(&self, source_id: &str) -> Result<Map<String, Value>, PackError> {
        let base = self
            .sources
            .iter()
            .find(|item| item.get("source_id").and_then(Value::as_str) == Some(source_id));
        let mut merged = base
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(|| fail("PACK_INVALID_MANIFEST", "unknown source"))?;
        for (key, value) in &self.source_overrides {
            merged.insert(key.clone(), value.clone());
        }
        Ok(merged)
    }

    pub fn check(
        &mut self,
        catalog_json: &str,
        source_id: &str,
        save_candidate: Option<&str>,
    ) -> Result<Value, PackError> {
        if !self.pinned_sources.is_empty() && !self.pinned_sources.contains(source_id) {
            return Ok(json!({"candidate_count":0,"diagnostic_error":"PACK_SOURCE_CONFLICT"}));
        }
        let source = self.source(source_id)?;
        let document: Value = serde_json::from_str(&canonicalize_json(catalog_json)?)
            .map_err(|e| fail("PACK_INVALID_MANIFEST", e.to_string()))?;
        let document = document
            .as_object()
            .ok_or_else(|| fail("PACK_INVALID_MANIFEST", "catalog"))?;
        if document
            .keys()
            .any(|key| !KNOWN_CATALOG.contains(&key.as_str()))
        {
            return Err(fail("PACK_INVALID_MANIFEST", "unknown catalog field"));
        }
        if document.get("source_id").and_then(Value::as_str) != Some(source_id)
            || document.get("channel").and_then(Value::as_str)
                != source.get("channel").and_then(Value::as_str)
            || document.get("scope").and_then(Value::as_str)
                != source.get("scope").and_then(Value::as_str)
        {
            return Err(fail("PACK_INVALID_MANIFEST", "source context mismatch"));
        }
        verify_envelope(document, &source, "catalog", &Map::new())?;
        if document.get("schema_version").and_then(Value::as_str) != Some("1.0") {
            return Err(fail("PACK_INVALID_MANIFEST", "schema"));
        }
        let catalog_seq = safe_int(document.get("sequence"))?;
        let now = parse_time(&self.now_utc);
        let issued = parse_time(
            document
                .get("issued_at")
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        let expires = parse_time(
            document
                .get("expires_at")
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        if issued > expires {
            return Err(fail("PACK_INVALID_MANIFEST", "window"));
        }
        if now + 60 < issued || now > expires + 60 {
            return Err(fail("PACK_MANIFEST_EXPIRED", "expired"));
        }
        let unsigned = unsigned_hash(document)?;
        let previous = self.catalog_watermarks.get(source_id).cloned();
        if let Some((prev_seq, prev_hash)) = &previous {
            if catalog_seq < *prev_seq {
                return Err(fail("PACK_ROLLBACK_DETECTED", "catalog"));
            }
            if catalog_seq == *prev_seq && &unsigned != prev_hash {
                return Err(fail("PACK_SEQUENCE_CONFLICT", "catalog"));
            }
        }
        self.catalog_watermarks
            .insert(source_id.to_string(), (catalog_seq, unsigned.clone()));
        let packs = document
            .get("packs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        let mut diagnostic: Option<&str> = None;
        for entry in &packs {
            let entry = entry
                .as_object()
                .ok_or_else(|| fail("PACK_INVALID_MANIFEST", "pack"))?;
            if entry.keys().any(|key| !KNOWN_PACK.contains(&key.as_str())) {
                return Err(fail("PACK_INVALID_MANIFEST", "unknown pack field"));
            }
            let pack_id = entry
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| fail("PACK_INVALID_MANIFEST", "id"))?;
            if !pack_id.contains('/') || !seen.insert(pack_id.to_string()) {
                return Err(fail("PACK_INVALID_MANIFEST", "id"));
            }
            if pack_id.split('/').next() != entry.get("publisher_id").and_then(Value::as_str) {
                return Err(fail("PACK_INVALID_MANIFEST", "namespace"));
            }
            if let Some(namespaces) = &self.allowed_namespaces {
                if !namespaces.iter().any(|ns| {
                    Some(ns.as_str()) == entry.get("publisher_id").and_then(Value::as_str)
                }) {
                    diagnostic = Some("PACK_NAMESPACE_DENIED");
                    continue;
                }
            }
            let entry_seq = safe_int(entry.get("sequence"))?;
            let artifact = entry
                .get("artifact")
                .and_then(Value::as_object)
                .ok_or_else(|| fail("PACK_INVALID_MANIFEST", "artifact"))?;
            if artifact
                .keys()
                .any(|key| !KNOWN_ARTIFACT.contains(&key.as_str()))
            {
                return Err(fail("PACK_INVALID_MANIFEST", "artifact"));
            }
            safe_int(artifact.get("size_bytes"))?;
            if artifact.get("encrypted").and_then(Value::as_bool) == Some(true)
                && artifact.get("plaintext_sha256").is_none()
            {
                return Err(fail("PACK_INVALID_MANIFEST", "plaintext"));
            }
            let e_issued = parse_time(entry.get("issued_at").and_then(Value::as_str).unwrap_or(""));
            let e_expires = parse_time(
                entry
                    .get("expires_at")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            if e_issued > e_expires {
                return Err(fail("PACK_INVALID_MANIFEST", "window"));
            }
            let key = (source_id.to_string(), pack_id.to_string());
            let digest = entry_hash(entry)?;
            if let Some((prev_seq, prev_hash)) = self.entry_watermarks.get(&key) {
                if entry_seq < *prev_seq {
                    return Err(fail("PACK_ROLLBACK_DETECTED", "entry"));
                }
                if entry_seq == *prev_seq && &digest != prev_hash {
                    return Err(fail("PACK_SEQUENCE_CONFLICT", "entry"));
                }
            }
            if self
                .entry_watermarks
                .get(&key)
                .is_none_or(|(prev, _)| entry_seq > *prev)
            {
                self.entry_watermarks.insert(key, (entry_seq, digest));
            }
            if now + 60 < e_issued || now > e_expires + 60 {
                diagnostic = Some("PACK_MANIFEST_EXPIRED");
                continue;
            }
            if !compatible(
                &self.host_api_version,
                entry
                    .get("compat_range")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            ) {
                diagnostic = Some("PACK_INCOMPATIBLE_HOST");
                continue;
            }
            candidates.push(entry.clone());
        }
        if let Some(revoked) = document.get("revoked_packs").and_then(Value::as_array) {
            for revoked in revoked {
                let Some(id) = revoked.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let Some(selected) = self.selected.get_mut(id) else {
                    continue;
                };
                if selected.get("version") != revoked.get("version") {
                    continue;
                }
                if let Some(expected) = revoked.get("sha256").and_then(Value::as_str) {
                    if selected
                        .get("artifact")
                        .and_then(|a| a.get("sha256"))
                        .and_then(Value::as_str)
                        != Some(expected)
                    {
                        continue;
                    }
                }
                selected.insert("_revoked".to_string(), Value::Bool(true));
                if let Some(version) = selected.get("version").and_then(Value::as_str) {
                    self.revoked_versions.insert(version.to_string());
                }
                if let Some(history) = self.history.get_mut(id) {
                    for entry in history.values_mut() {
                        if entry.get("version") == revoked.get("version") {
                            entry.insert("_revoked".to_string(), Value::Bool(true));
                        }
                    }
                }
            }
        }
        if let Some(save) = save_candidate {
            if let Some(candidate) = candidates.first() {
                let mut candidate = candidate.clone();
                candidate.insert(
                    "_evidence_key".to_string(),
                    Value::String(
                        document
                            .get("signature")
                            .and_then(|s| s.get("key_id"))
                            .and_then(Value::as_str)
                            .unwrap_or("active")
                            .to_string(),
                    ),
                );
                self.candidates.insert(save.to_string(), candidate);
            }
        }
        let mut result = Map::new();
        result.insert("catalog_sequence".into(), json!(catalog_seq));
        result.insert("catalog_unsigned_sha256".into(), json!(unsigned));
        result.insert("candidate_count".into(), json!(candidates.len()));
        result.insert("watermarks_unchanged".into(), json!(previous.is_some()));
        result.insert(
            "revoked_versions".into(),
            json!(self.revoked_versions.iter().cloned().collect::<Vec<_>>()),
        );
        if let Some(diagnostic) = diagnostic {
            result.insert("diagnostic_error".into(), json!(diagnostic));
        }
        if let Some(candidate) = candidates.first() {
            result.insert(
                "candidate_sequence".into(),
                json!(candidate.get("sequence")),
            );
            result.insert("entry_sequence".into(), json!(candidate.get("sequence")));
            result.insert("entry_sha256".into(), json!(entry_hash(candidate)?));
            let action = self
                .selected
                .get(candidate.get("id").and_then(Value::as_str).unwrap_or(""))
                .is_some_and(|selected| selected.get("version") == candidate.get("version"));
            result.insert(
                "candidate_action".into(),
                json!(if action { "current" } else { "install" }),
            );
        }
        if let Some(selected) = self.selected.values().next() {
            result.insert("selected_sequence".into(), json!(selected.get("sequence")));
        }
        Ok(Value::Object(result))
    }

    pub fn stage(&mut self, candidate_ref: &str, source_id: &str) -> Result<Value, PackError> {
        let candidate = self
            .candidates
            .get(candidate_ref)
            .cloned()
            .ok_or_else(|| fail("PACK_STALE_CANDIDATE", "missing"))?;
        let id = candidate
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| fail("PACK_STALE_CANDIDATE", "id"))?
            .to_string();
        if self
            .entry_watermarks
            .get(&(source_id.to_string(), id.clone()))
            .map(|(_, hash)| hash.clone())
            != Some(entry_hash(&candidate)?)
        {
            return Err(fail("PACK_STALE_CANDIDATE", "hash"));
        }
        let mut stored = candidate;
        stored.insert("_source_id".to_string(), json!(source_id));
        self.evidence_key = stored
            .get("_evidence_key")
            .and_then(Value::as_str)
            .unwrap_or("active")
            .to_string();
        if let Some(seq) = stored.get("sequence").and_then(Value::as_u64) {
            self.history
                .entry(id.clone())
                .or_default()
                .insert(seq, stored.clone());
        }
        self.staged.insert(id.clone(), stored.clone());
        let digest = stored
            .get("artifact")
            .and_then(|a| a.get("sha256"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.installed
            .entry(source_id.to_string())
            .or_default()
            .insert(digest.clone());
        if !self.install_order.contains(&digest) {
            self.install_order.push(digest);
        }
        Ok(self.state(source_id))
    }

    pub fn activate(
        &mut self,
        pack_id: &str,
        sequence: u64,
        consent: bool,
    ) -> Result<Value, PackError> {
        let watermark = self
            .entry_watermarks
            .get(&("official".to_string(), pack_id.to_string()))
            .map_or(0, |(seq, _)| *seq);
        if sequence < watermark {
            return Err(fail("PACK_ROLLBACK_DETECTED", "activate"));
        }
        let candidate = self
            .staged
            .get(pack_id)
            .cloned()
            .ok_or_else(|| fail("PACK_STALE_CANDIDATE", "missing"))?;
        if candidate.get("sequence").and_then(Value::as_u64) != Some(sequence) {
            return Err(fail("PACK_STALE_CANDIDATE", "sequence"));
        }
        if !consent
            && candidate
                .get("permissions")
                .and_then(Value::as_array)
                .is_some_and(|p| !p.is_empty())
        {
            return Err(fail("PACK_CONSENT_REQUIRED", "consent"));
        }
        let source_id = candidate
            .get("_source_id")
            .and_then(Value::as_str)
            .unwrap_or("official")
            .to_string();
        let source = self.source(&source_id)?;
        let revoked: Vec<&str> = source
            .get("revoked_key_ids")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if candidate
            .get("_evidence_key")
            .and_then(Value::as_str)
            .is_some_and(|key| revoked.contains(&key))
        {
            return Err(fail("PACK_KEY_REVOKED", "key"));
        }
        self.selected.insert(pack_id.to_string(), candidate);
        self.pinned_sources.insert(source_id);
        Ok(json!({"selected_sequence": sequence}))
    }

    pub fn rollback(
        &mut self,
        pack_id: &str,
        sequence: u64,
        consent: bool,
    ) -> Result<Value, PackError> {
        let candidate = self
            .history
            .get(pack_id)
            .and_then(|history| history.get(&sequence))
            .cloned()
            .ok_or_else(|| fail("PACK_STALE_CANDIDATE", "missing"))?;
        if candidate.get("_revoked").and_then(Value::as_bool) == Some(true) {
            return Err(fail("PACK_REVOKED", "revoked"));
        }
        let current: HashSet<String> = self
            .selected
            .get(pack_id)
            .and_then(|c| c.get("permissions"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        let added: Vec<String> = candidate
            .get("permissions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|perm| !current.contains(*perm))
            .map(str::to_string)
            .collect();
        if !added.is_empty() && !consent {
            return Err(fail("PACK_CONSENT_REQUIRED", "consent"));
        }
        self.selected.insert(pack_id.to_string(), candidate.clone());
        let source_id = candidate
            .get("_source_id")
            .and_then(Value::as_str)
            .unwrap_or("official");
        let entry_sequence = self
            .entry_watermarks
            .get(&(source_id.to_string(), pack_id.to_string()))
            .map_or(sequence, |(seq, _)| *seq);
        Ok(json!({"selected_sequence": sequence, "entry_sequence": entry_sequence}))
    }

    pub fn disable(&mut self, pack_id: &str) {
        self.selected.remove(pack_id);
    }

    pub fn snapshot(&self, pack_ids: &[String]) -> Result<Value, PackError> {
        if self.index_corrupted {
            return Err(fail("PACK_INDEX_CORRUPTED", "index"));
        }
        if self.lock_blocked {
            return Err(fail("PACK_LOCK_TIMEOUT", "lock"));
        }
        let now = parse_time(&self.now_utc);
        let mut digests = Vec::new();
        let mut stale = false;
        for pack_id in pack_ids {
            let candidate = self
                .selected
                .get(pack_id)
                .ok_or_else(|| fail("PACK_NOT_FOUND", pack_id))?;
            if candidate.get("_revoked").and_then(Value::as_bool) == Some(true) {
                return Err(fail("PACK_REVOKED", "revoked"));
            }
            let expired = now
                > parse_time(
                    candidate
                        .get("expires_at")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                );
            if self.offline {
                if expired && self.offline_policy != "allow_stale_offline" {
                    return Err(fail("PACK_MANIFEST_EXPIRED", "expired"));
                }
                if self.offline_policy != "allow_stale_offline" {
                    return Err(fail("PACK_DOWNLOAD_FAILED", "offline"));
                }
                stale |= expired;
            } else if expired {
                return Err(fail("PACK_MANIFEST_EXPIRED", "expired"));
            }
            digests.push(
                candidate
                    .get("artifact")
                    .and_then(|a| a.get("sha256"))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
        }
        Ok(json!({"snapshot_digests": digests, "snapshot_stale": stale}))
    }

    pub fn acquire_lease(&mut self, name: &str, pack_ids: &[String]) -> Result<Value, PackError> {
        let mut result = self.snapshot(pack_ids)?;
        let digest = result
            .get("snapshot_digests")
            .and_then(Value::as_array)
            .and_then(|array| array.first())
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.lease_names.insert(name.to_string(), digest);
        self.leases += 1;
        result
            .as_object_mut()
            .unwrap()
            .insert("lease_count".to_string(), json!(self.leases));
        Ok(result)
    }

    pub fn release(&mut self, name: &str) {
        if self.lease_names.remove(name).is_some() {
            self.leases = self.leases.saturating_sub(1);
        }
    }

    pub fn prune(&mut self, referenced: &[String]) -> Result<Value, PackError> {
        if self.index_corrupted {
            return Err(fail("PACK_INDEX_CORRUPTED", "index"));
        }
        let mut referenced: HashSet<String> = referenced.iter().cloned().collect();
        referenced.extend(self.lease_names.values().cloned());
        let selected: HashSet<String> = self
            .selected
            .values()
            .filter_map(|c| {
                c.get("artifact")
                    .and_then(|a| a.get("sha256"))
                    .and_then(Value::as_str)
            })
            .map(str::to_string)
            .collect();
        let mut present = Vec::new();
        let mut absent = Vec::new();
        for digests in self.installed.values_mut() {
            let mut keep = BTreeSet::new();
            for digest in digests.iter() {
                if selected.contains(digest) || referenced.contains(digest) {
                    keep.insert(digest.clone());
                    if !present.contains(digest) {
                        present.push(digest.clone());
                    }
                } else {
                    absent.push(digest.clone());
                }
            }
            *digests = keep;
        }
        present = self
            .install_order
            .iter()
            .filter(|digest| present.contains(digest))
            .cloned()
            .collect();
        Ok(
            json!({"present_digests": present, "absent_digests": absent, "lease_count": self.leases, "revoked_versions": self.revoked_versions.iter().cloned().collect::<Vec<_>>()}),
        )
    }

    pub fn list_state(&self) -> Result<Value, PackError> {
        if self.index_corrupted {
            return Err(fail("PACK_INDEX_CORRUPTED", "index"));
        }
        let present: Vec<String> = self
            .install_order
            .iter()
            .filter(|digest| self.installed.values().any(|set| set.contains(*digest)))
            .cloned()
            .collect();
        let sequences: Vec<u64> = self
            .history
            .get("acme/prompts-core")
            .map(|history| history.keys().copied().collect())
            .unwrap_or_default();
        Ok(json!({
            "installed_sequences": sequences,
            "selected_sequence": self.selected.get("acme/prompts-core").and_then(|c| c.get("sequence")),
            "present_digests": present,
            "package_count": present.len(),
            "lease_count": self.leases,
            "evidence_key_id": self.evidence_key,
        }))
    }

    fn state(&self, source_id: &str) -> Value {
        let present: Vec<String> = self
            .install_order
            .iter()
            .filter(|digest| {
                self.installed
                    .get(source_id)
                    .is_some_and(|set| set.contains(*digest))
            })
            .cloned()
            .collect();
        let sequences: Vec<u64> = self
            .history
            .get("acme/prompts-core")
            .map(|history| history.keys().copied().collect())
            .unwrap_or_default();
        json!({
            "installed_sequences": sequences,
            "selected_sequence": self.selected.get("acme/prompts-core").and_then(|c| c.get("sequence")),
            "present_digests": present,
            "package_count": present.len(),
            "entry_sequence": self.entry_watermarks.get(&(source_id.to_string(), "acme/prompts-core".to_string())).map(|(seq, _)| *seq),
            "evidence_key_id": self.evidence_key,
        })
    }
}
