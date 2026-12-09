"""Audit trail store for `apcore_kit.ops` system control modules."""

from __future__ import annotations

import threading
from dataclasses import dataclass, field
from datetime import datetime
from typing import Any, Protocol, runtime_checkable

__all__ = ["AuditEntry", "AuditStore", "InMemoryAuditStore"]


@dataclass
class AuditEntry:
    """Structured audit record for a single system control operation."""

    timestamp: str
    action: str  # "update_config" | "reload_module" | "toggle_feature"
    target_module_id: str
    actor_id: str
    actor_type: str
    trace_id: str
    change: dict[str, Any] = field(default_factory=dict)
    correlation_id: str = ""


@runtime_checkable
class AuditStore(Protocol):
    """Protocol for control-plane audit entry storage backends."""

    def append(self, entry: AuditEntry) -> None: ...

    def query(
        self,
        module_id: str | None = None,
        actor_id: str | None = None,
        since: str | None = None,
    ) -> list[AuditEntry]: ...


class InMemoryAuditStore:
    """Thread-safe in-memory implementation of `AuditStore`."""

    def __init__(self) -> None:
        self._entries: list[AuditEntry] = []
        self._lock = threading.Lock()

    def append(self, entry: AuditEntry) -> None:
        with self._lock:
            self._entries.append(entry)

    def query(
        self,
        module_id: str | None = None,
        actor_id: str | None = None,
        since: str | None = None,
    ) -> list[AuditEntry]:
        with self._lock:
            entries = list(self._entries)

        if module_id is not None:
            entries = [e for e in entries if e.target_module_id == module_id]
        if actor_id is not None:
            entries = [e for e in entries if e.actor_id == actor_id]
        if since is not None:
            since_dt = datetime.fromisoformat(since)
            entries = [e for e in entries if datetime.fromisoformat(e.timestamp) >= since_dt]

        return entries
