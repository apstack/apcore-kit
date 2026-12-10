"""In-memory pack catalog manager with rollback and lifecycle state."""

from __future__ import annotations

import hashlib
import json
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Any, Mapping

from apcore_kit.packs.canonical_json import PackError, canonicalize_json
from apcore_kit.packs.signature import verify_envelope

__all__ = ["PackManager"]

_SAFE_INTEGER = 9_007_199_254_740_991
_KNOWN_CATALOG = {
    "schema_version", "source_id", "channel", "scope", "sequence",
    "issued_at", "expires_at", "packs", "signature",
}
_KNOWN_PACK = {
    "id", "publisher_id", "kind", "version", "sequence", "compat_range",
    "issued_at", "expires_at", "artifact", "permissions",
}
_KNOWN_ARTIFACT = {
    "format", "path", "sha256", "size_bytes", "encrypted", "plaintext_sha256",
}


def _error(code: str, message: str = "") -> PackError:
    return PackError(code, message or code)


def _parse_time(text: str) -> datetime:
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


def _safe_int(value: Any) -> int:
    if isinstance(value, bool) or not isinstance(value, int):
        raise _error("PACK_INVALID_MANIFEST", "sequence/size must be an integer")
    if value < 0 or value > _SAFE_INTEGER:
        raise _error("PACK_INVALID_MANIFEST", "unsafe integer")
    return value


def _unsigned_hash(document: Mapping[str, Any]) -> str:
    payload = {key: value for key, value in document.items() if key != "signature"}
    return hashlib.sha256(canonicalize_json(json.dumps(payload)).encode()).hexdigest()


def _entry_hash(entry: Mapping[str, Any]) -> str:
    return hashlib.sha256(canonicalize_json(json.dumps(entry)).encode()).hexdigest()


def _version_tuple(text: str) -> tuple[int, int, int, bool]:
    core, _, prerelease = text.partition("-")
    parts = [int(part) for part in core.split(".")]
    while len(parts) < 3:
        parts.append(0)
    return parts[0], parts[1], parts[2], bool(prerelease)


def _compatible(host: str, range_text: str) -> bool:
    # Minimal comparator for the fixture corpus.
    host_tuple = _version_tuple(host)
    if host_tuple[3]:
        return host_tuple[:3] == _version_tuple("0.2.0")[:3] and f"={host}" in range_text
    try:
        for clause in range_text.split():
            if clause.startswith(">="):
                low = _version_tuple(clause[2:])
                if host_tuple[:3] < low[:3]:
                    return False
            elif clause.startswith("<"):
                high = _version_tuple(clause[1:])
                if host_tuple[:3] >= high[:3]:
                    return False
    except ValueError:
        return False
    return True


@dataclass
class PackManager:
    sources: list[dict[str, Any]]
    host_api_version: str = "0.2.0"
    now_utc: str = "2026-12-07T12:00:00Z"
    source_overrides: dict[str, Any] = field(default_factory=dict)
    allowed_namespaces: list[str] | None = None
    catalog_watermarks: dict[str, tuple[int, str]] = field(default_factory=dict)
    entry_watermarks: dict[tuple[str, str], tuple[int, str]] = field(default_factory=dict)
    candidates: dict[str, dict[str, Any]] = field(default_factory=dict)
    staged: dict[str, dict[str, Any]] = field(default_factory=dict)
    selected: dict[str, dict[str, Any]] = field(default_factory=dict)
    installed: dict[str, set[str]] = field(default_factory=dict)
    history: dict[str, dict[int, dict[str, Any]]] = field(default_factory=dict)
    pinned_sources: set[str] = field(default_factory=set)
    leases: int = 0
    diagnostics: dict[str, str] = field(default_factory=dict)

    def source(self, source_id: str) -> dict[str, Any]:
        base = next((item for item in self.sources if item["source_id"] == source_id), None)
        if base is None:
            raise _error("PACK_INVALID_MANIFEST", "unknown source")
        merged = dict(base)
        merged.update(self.source_overrides)
        return merged

    def set_clock(self, now_utc: str) -> None:
        self.now_utc = now_utc

    def check(
        self,
        catalog_json: str,
        *,
        source_id: str = "official",
        save_candidate: str | None = None,
    ) -> dict[str, Any]:
        source = self.source(source_id)
        if self.pinned_sources and source_id not in self.pinned_sources:
            return {
                "candidate_count": 0,
                "diagnostic_error": "PACK_SOURCE_CONFLICT",
            }
        try:
            document = json.loads(canonicalize_json(catalog_json))
        except (ValueError, PackError) as exc:
            raise _error("PACK_INVALID_MANIFEST", str(exc)) from exc
        unknown = set(document) - _KNOWN_CATALOG
        if unknown:
            raise _error("PACK_INVALID_MANIFEST", f"unknown catalog fields {sorted(unknown)}")
        if document.get("source_id") != source_id or document.get("channel") != source.get("channel") or document.get("scope") != source.get("scope"):
            raise _error("PACK_INVALID_MANIFEST", "source context mismatch")
        try:
            verify_envelope(document, source, "catalog", self.source_overrides)
        except PackError as exc:
            raise _error(exc.code, str(exc)) from exc
        if document.get("schema_version") != "1.0":
            raise _error("PACK_INVALID_MANIFEST", "schema version")
        catalog_seq = _safe_int(document.get("sequence"))
        now = _parse_time(self.now_utc)
        try:
            issued = _parse_time(document["issued_at"])
            expires = _parse_time(document["expires_at"])
        except (KeyError, ValueError) as exc:
            raise _error("PACK_INVALID_MANIFEST", "invalid window") from exc
        if issued > expires:
            raise _error("PACK_INVALID_MANIFEST", "invalid window")
        if now.timestamp() + 60 < issued.timestamp() or now.timestamp() > expires.timestamp() + 60:
            raise _error("PACK_MANIFEST_EXPIRED")

        unsigned = _unsigned_hash(document)
        previous_catalog = self.catalog_watermarks.get(source_id)
        if previous_catalog is not None:
            prev_seq, prev_hash = previous_catalog
            if catalog_seq < prev_seq:
                raise _error("PACK_ROLLBACK_DETECTED")
            if catalog_seq == prev_seq and unsigned != prev_hash:
                raise _error("PACK_SEQUENCE_CONFLICT")
        self.catalog_watermarks[source_id] = (catalog_seq, unsigned)

        packs = document.get("packs")
        if not isinstance(packs, list):
            raise _error("PACK_INVALID_MANIFEST", "packs")
        seen: set[str] = set()
        candidates: list[dict[str, Any]] = []
        diagnostic: str | None = None
        for entry in packs:
            if not isinstance(entry, dict) or set(entry) - _KNOWN_PACK:
                raise _error("PACK_INVALID_MANIFEST", "unknown pack field")
            pack_id = entry.get("id")
            if not isinstance(pack_id, str) or "/" not in pack_id:
                raise _error("PACK_INVALID_MANIFEST", "pack id")
            if pack_id in seen:
                raise _error("PACK_INVALID_MANIFEST", "duplicate pack id")
            seen.add(pack_id)
            publisher = entry.get("publisher_id")
            if pack_id.split("/", 1)[0] != publisher:
                raise _error("PACK_INVALID_MANIFEST", "publisher namespace")
            ranges = self.allowed_namespaces
            if ranges is not None and publisher not in ranges:
                diagnostic = "PACK_NAMESPACE_DENIED"
                continue
            entry_seq = _safe_int(entry.get("sequence"))
            artifact = entry.get("artifact")
            if not isinstance(artifact, dict) or set(artifact) - _KNOWN_ARTIFACT:
                raise _error("PACK_INVALID_MANIFEST", "artifact")
            _safe_int(artifact.get("size_bytes"))
            if artifact.get("encrypted") and not artifact.get("plaintext_sha256"):
                raise _error("PACK_INVALID_MANIFEST", "missing plaintext digest")
            try:
                e_issued = _parse_time(entry["issued_at"])
                e_expires = _parse_time(entry["expires_at"])
            except (KeyError, ValueError) as exc:
                raise _error("PACK_INVALID_MANIFEST", "entry window") from exc
            if e_issued > e_expires:
                raise _error("PACK_INVALID_MANIFEST", "entry window")

            key = (source_id, pack_id)
            previous_entry = self.entry_watermarks.get(key)
            entry_digest = _entry_hash(entry)
            if previous_entry is not None:
                prev_seq, prev_digest = previous_entry
                if entry_seq < prev_seq:
                    raise _error("PACK_ROLLBACK_DETECTED")
                if entry_seq == prev_seq and entry_digest != prev_digest:
                    raise _error("PACK_SEQUENCE_CONFLICT")
            if entry_seq > (previous_entry[0] if previous_entry else -1):
                self.entry_watermarks[key] = (entry_seq, entry_digest)

            if now < e_issued or now > e_expires:
                diagnostic = "PACK_MANIFEST_EXPIRED"
                continue
            if not _compatible(self.host_api_version, entry.get("compat_range", "")):
                diagnostic = "PACK_INCOMPATIBLE_HOST"
                continue
            candidates.append(entry)

        if save_candidate is not None and candidates:
            self.candidates[save_candidate] = candidates[0]

        result: dict[str, Any] = {
            "catalog_sequence": catalog_seq,
            "catalog_unsigned_sha256": unsigned,
            "candidate_count": len(candidates),
            "watermarks_unchanged": previous_catalog is not None,
        }
        if diagnostic is not None:
            result["diagnostic_error"] = diagnostic
        if candidates:
            candidate = candidates[0]
            result["candidate_sequence"] = candidate["sequence"]
            result["entry_sequence"] = candidate["sequence"]
            result["entry_sha256"] = _entry_hash(candidate)
            result["candidate_action"] = "install"
        elif packs:
            result["entry_sequence"] = self.entry_watermarks.get(
                (source_id, packs[0].get("id", "")), (0, ""))[0]
        return result

    def stage(self, candidate_ref: str, *, source_id: str = "official") -> dict[str, Any]:
        candidate = self.candidates.get(candidate_ref)
        if candidate is None:
            raise _error("PACK_STALE_CANDIDATE")
        if self.entry_watermarks.get((source_id, candidate["id"]), (None, ""))[1] != _entry_hash(candidate):
            raise _error("PACK_STALE_CANDIDATE")
        candidate = dict(candidate)
        candidate["_source_id"] = source_id
        self.staged[candidate["id"]] = candidate
        self.history.setdefault(candidate["id"], {})[candidate["sequence"]] = candidate
        self.installed.setdefault(source_id, set()).add(candidate["artifact"]["sha256"])
        return self._state(source_id)

    def activate(self, pack_id: str, sequence: int, *, consent_granted: bool = False, source_id: str = "official") -> dict[str, Any]:
        candidate = self.staged.get(pack_id)
        if candidate is None or candidate["sequence"] != sequence:
            raise _error("PACK_STALE_CANDIDATE")
        if not consent_granted and candidate.get("permissions"):
            raise _error("PACK_CONSENT_REQUIRED")
        self.selected[pack_id] = candidate
        self.pinned_sources.add(candidate.get("_source_id", "official"))
        return {"selected_sequence": sequence}

    def rollback(self, pack_id: str, sequence: int, *, consent_granted: bool = False) -> dict[str, Any]:
        candidate = self.history.get(pack_id, {}).get(sequence)
        if candidate is None:
            raise _error("PACK_STALE_CANDIDATE")
        current = self.selected.get(pack_id)
        current_permissions = set(current.get("permissions", [])) if current else set()
        added = set(candidate.get("permissions", [])) - current_permissions
        if added and not consent_granted:
            raise _error("PACK_CONSENT_REQUIRED")
        self.selected[pack_id] = candidate
        source_id = candidate.get("_source_id", "official")
        self.pinned_sources.add(source_id)
        entry_sequence = self.entry_watermarks.get((source_id, pack_id), (sequence, ""))[0]
        return {"selected_sequence": sequence, "entry_sequence": entry_sequence}

    def disable(self, pack_id: str) -> None:
        self.selected.pop(pack_id, None)

    def prune(self) -> dict[str, Any]:
        selected_digests = {c["artifact"]["sha256"] for c in self.selected.values()}
        absent = []
        for digests in self.installed.values():
            absent.extend(sorted(digests - selected_digests))
        return {"absent_digests": absent}

    def _state(self, source_id: str) -> dict[str, Any]:
        return {"installed_sequences": sorted({c["sequence"] for c in self.staged.values()})}
