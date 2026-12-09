"""Push-style `UsageExporter` consuming Core `apcore.perception.UsageCollector`."""

from __future__ import annotations

import asyncio
import logging
from dataclasses import asdict, is_dataclass
from typing import Any, Protocol, runtime_checkable

from apcore.perception import UsageCollector

__all__ = [
    "NoopUsageExporter",
    "PeriodicUsageExporter",
    "UsageExporter",
]

logger = logging.getLogger(__name__)


@runtime_checkable
class UsageExporter(Protocol):
    """Push-style exporter for `UsageCollector` summaries."""

    def export(self, summary: dict[str, Any]) -> None: ...

    def shutdown(self) -> None: ...


class NoopUsageExporter:
    """Default exporter that drops every summary."""

    def export(self, summary: dict[str, Any]) -> None:
        return None

    def shutdown(self) -> None:
        return None


def _summary_to_dict(summary: Any) -> dict[str, Any]:
    if isinstance(summary, dict):
        return summary
    if isinstance(summary, list):
        modules = [asdict(m) if is_dataclass(m) and not isinstance(m, type) else m for m in summary]
        return {"modules": modules}
    if is_dataclass(summary) and not isinstance(summary, type):
        return asdict(summary)
    return {"value": summary}


class PeriodicUsageExporter:
    """Periodically poll a Core `UsageCollector` and push summaries to a `UsageExporter`."""

    def __init__(
        self,
        collector: UsageCollector,
        exporter: UsageExporter,
        interval_seconds: float = 3600.0,
        period: str = "1h",
    ) -> None:
        if interval_seconds <= 0:
            raise ValueError("interval_seconds must be > 0")
        self._collector = collector
        self._exporter = exporter
        self._interval_seconds = float(interval_seconds)
        self._period = period
        self._task: asyncio.Task[None] | None = None
        self._stop_event: asyncio.Event | None = None

    async def start(self) -> None:
        if self._task is not None and not self._task.done():
            return
        self._stop_event = asyncio.Event()
        self._task = asyncio.create_task(self._run(), name="apcore-kit-periodic-usage-exporter")

    async def stop(self) -> None:
        task = self._task
        stop_event = self._stop_event
        if task is None:
            return
        self._task = None
        self._stop_event = None
        if stop_event is not None:
            stop_event.set()
        task.cancel()
        try:
            await task
        except (asyncio.CancelledError, Exception):  # pragma: no cover
            pass
        try:
            self._exporter.shutdown()
        except Exception:  # pragma: no cover
            logger.exception("UsageExporter.shutdown() raised; ignoring")

    async def _run(self) -> None:
        assert self._stop_event is not None
        try:
            while not self._stop_event.is_set():
                try:
                    await asyncio.wait_for(
                        self._stop_event.wait(),
                        timeout=self._interval_seconds,
                    )
                    break
                except asyncio.TimeoutError:
                    pass
                self._tick()
        except asyncio.CancelledError:
            raise

    def _tick(self) -> None:
        try:
            if hasattr(self._collector, "summary"):
                summary = self._collector.summary()
            else:
                summary = self._collector.get_summary(self._period)
            payload = _summary_to_dict(summary)
        except Exception:
            logger.exception("UsageCollector summary poll failed; skipping tick")
            return
        try:
            self._exporter.export(payload)
        except Exception:
            logger.exception("UsageExporter.export raised; continuing loop")
