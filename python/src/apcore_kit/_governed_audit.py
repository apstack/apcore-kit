"""Durable JSONL audit shared by Kit host entry points."""

from __future__ import annotations

import asyncio
import json
import os
import stat
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import asdict
from pathlib import Path

from apcore.audit import AuditAck, AuditRecord


class GovernedAuditLog:
    def __init__(self, path: Path) -> None:
        self._path = path

    @classmethod
    def open(cls, path: Path) -> GovernedAuditLog:
        sink = cls(path)
        with sink._open_file():
            pass
        return sink

    @contextmanager
    def _open_file(self) -> Iterator[int]:
        flags = os.O_WRONLY | os.O_APPEND | os.O_CREAT | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_NOFOLLOW", 0)
        fd = os.open(self._path, flags, 0o600)
        try:
            if not stat.S_ISREG(os.fstat(fd).st_mode):
                raise OSError("Audit destination must be a regular file")
            if hasattr(os, "fchmod"):
                os.fchmod(fd, 0o600)
            yield fd
        finally:
            os.close(fd)

    def _write(self, entry: AuditRecord) -> bool:
        try:
            payload = asdict(entry)
            # The governed trail records intent and outcome, not caller
            # payloads. Redacted inputs/outputs can still carry host objects
            # that are not JSON scalars (FlowVane returns datetimes), and the
            # CLI never persisted argument values in the first place.
            payload.pop("redacted_inputs", None)
            payload.pop("redacted_output", None)
            record = (json.dumps(payload, allow_nan=False) + "\n").encode()
            with self._open_file() as fd:
                if os.write(fd, record) != len(record):
                    return False
                os.fsync(fd)
        except (OSError, TypeError, ValueError) as error:
            import logging

            logging.getLogger("apcore_kit.audit").warning(
                "Governed audit write failed: %s", error
            )
            return False
        return True

    async def record(self, entry: AuditRecord) -> AuditAck:
        acknowledged = await asyncio.to_thread(self._write, entry)
        return AuditAck(acknowledged, record_id=entry.audit_id if acknowledged else None)
