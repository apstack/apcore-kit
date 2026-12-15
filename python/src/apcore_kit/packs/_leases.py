"""Shared-root snapshot lease records for the Python pack lifecycle model."""

from __future__ import annotations

import json
import os
import tempfile
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

from apcore_kit.packs.canonical_json import PackError


def _valid_digest(digest: object) -> bool:
    return isinstance(digest, str) and len(digest) == 64 and all(
        char in "0123456789abcdef" for char in digest
    )


class PackLeaseIndex:
    """Read and atomically update lease records under the pack root lock."""

    def __init__(self, root: Path, lock_timeout_ms: int = 10_000) -> None:
        if lock_timeout_ms < 0:
            raise ValueError("lock_timeout_ms must be non-negative")
        self._root = Path(root)
        self._index = self._root / "index.json"
        self._lock_timeout_ms = lock_timeout_ms

    def _read(self) -> tuple[dict[str, Any], dict[str, tuple[str, ...]]]:
        try:
            raw = self._index.read_bytes()
        except FileNotFoundError:
            return {"schema_version": "1.0"}, {}
        except OSError as exc:
            raise PackError("PACK_INDEX_CORRUPTED", "cannot read the pack index") from exc
        try:
            document = json.loads(raw)
            if not isinstance(document, dict) or document.get("schema_version") != "1.0":
                raise ValueError("unsupported pack index")
            leases = document.get("leases", {})
            if not isinstance(leases, dict):
                raise ValueError("invalid pack leases")
            for name, digests in leases.items():
                if not name or not isinstance(digests, list) or not digests or any(
                    not _valid_digest(digest) for digest in digests
                ):
                    raise ValueError("invalid pack lease record")
            return document, {name: tuple(digests) for name, digests in leases.items()}
        except (UnicodeError, ValueError) as exc:
            raise PackError("PACK_INDEX_CORRUPTED", "invalid pack index") from exc

    def _write(self, document: dict[str, Any]) -> None:
        payload = (json.dumps(document, ensure_ascii=False, sort_keys=True) + "\n").encode("utf-8")
        temp_path: str | None = None
        try:
            with tempfile.NamedTemporaryFile(dir=self._root, mode="wb", delete=False) as stream:
                temp_path = stream.name
                stream.write(payload)
                stream.flush()
                os.fsync(stream.fileno())
            os.replace(temp_path, self._index)
            temp_path = None
            if os.name != "nt":
                dir_fd = os.open(self._root, os.O_RDONLY)
                try:
                    os.fsync(dir_fd)
                finally:
                    os.close(dir_fd)
        finally:
            if temp_path is not None:
                Path(temp_path).unlink(missing_ok=True)

    @contextmanager
    def transaction(self) -> Iterator[dict[str, tuple[str, ...]]]:
        self._root.mkdir(parents=True, exist_ok=True)
        lock = self._root / ".lock"
        lock_fd = self._acquire(lock)
        try:
            document, leases = self._read()
            before = leases.copy()
            yield leases
            if leases != before:
                if any(not _valid_digest(digest) for digests in leases.values() for digest in digests):
                    raise PackError("PACK_INVALID_MANIFEST", "invalid leased digest")
                document["leases"] = leases
                self._write(document)
        finally:
            os.close(lock_fd)
            lock.unlink()

    def _acquire(self, lock: Path) -> int:
        deadline = time.monotonic() + self._lock_timeout_ms / 1000
        while True:
            try:
                return os.open(lock, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
            except FileExistsError as exc:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise PackError("PACK_LOCK_TIMEOUT", "pack root is locked") from exc
                time.sleep(min(0.01, remaining))
