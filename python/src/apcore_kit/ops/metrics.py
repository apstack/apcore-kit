"""Pure in-memory MetricsCollector, MetricsMiddleware, and Prometheus text renderer.

Zero `toolkit` imports (hosts or `app` wire `render_prometheus_metrics` into
`toolkit`'s callback-based HTTP server) and zero external storage dependencies.
"""

from __future__ import annotations

import math
import threading
import time
from collections import defaultdict
from collections.abc import Callable
from typing import Any

from apcore.context_keys import METRICS_STARTS
from apcore.errors import ModuleError
from apcore.middleware.base import Middleware
from apcore.observer import ObservationEvent
from apcore.registry import Registry

__all__ = [
    "MetricsCollector",
    "MetricsMiddleware",
    "render_prometheus_metrics",
]

_DEFAULT_BUCKETS: tuple[float, ...] = (0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0)


def _escape_label(value: str) -> str:
    return value.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")


class MetricsCollector:
    """Thread-safe pure-memory metrics collector with Prometheus text export."""

    def __init__(self, buckets: tuple[float, ...] = _DEFAULT_BUCKETS) -> None:
        self._buckets = tuple(sorted(buckets))
        self._lock = threading.Lock()
        self._calls: dict[tuple[str, str], int] = defaultdict(int)
        self._errors: dict[tuple[str, str], int] = defaultdict(int)
        self._registry_callback_errors: dict[tuple[str, str, str], int] = defaultdict(int)
        self._duration_count: dict[str, int] = defaultdict(int)
        self._duration_sum: dict[str, float] = defaultdict(float)
        self._duration_buckets: dict[str, list[int]] = {}
        self._latencies_ms: dict[str, list[float]] = defaultdict(list)

    def record_call(
        self,
        module_id: str,
        *,
        status: str = "success",
        duration_seconds: float | None = None,
        error_code: str | None = None,
    ) -> None:
        with self._lock:
            self._calls[(module_id, status)] += 1
            if error_code is not None:
                self._errors[(module_id, error_code)] += 1
            if duration_seconds is not None and duration_seconds >= 0:
                self._duration_count[module_id] += 1
                self._duration_sum[module_id] += duration_seconds
                bcounts = self._duration_buckets.get(module_id)
                if bcounts is None:
                    bcounts = [0] * len(self._buckets)
                    self._duration_buckets[module_id] = bcounts
                for idx, bound in enumerate(self._buckets):
                    if duration_seconds <= bound:
                        bcounts[idx] += 1
                lat_list = self._latencies_ms[module_id]
                lat_list.append(duration_seconds * 1000.0)
                if len(lat_list) > 1024:
                    del lat_list[: len(lat_list) - 1024]

    def record_error(self, module_id: str, error_code: str) -> None:
        with self._lock:
            self._errors[(module_id, error_code)] += 1

    def attach_registry(self, registry: Registry) -> Callable[[], None]:
        """Collect registry callback failures until the returned detach function is called."""

        def observe(event: ObservationEvent) -> None:
            if event.event_type == "registry.callback_failed" and event.module_id is not None:
                key = (event.payload["event"], event.module_id, event.payload["error_type"])
                with self._lock:
                    self._registry_callback_errors[key] += 1

        registry.add_observer(observe)

        def detach() -> None:
            registry.remove_observer(observe)

        return detach

    def observe_duration(self, module_id: str, duration_seconds: float) -> None:
        if duration_seconds < 0:
            return
        with self._lock:
            self._duration_count[module_id] += 1
            self._duration_sum[module_id] += duration_seconds
            bcounts = self._duration_buckets.get(module_id)
            if bcounts is None:
                bcounts = [0] * len(self._buckets)
                self._duration_buckets[module_id] = bcounts
            for idx, bound in enumerate(self._buckets):
                if duration_seconds <= bound:
                    bcounts[idx] += 1
            lat_list = self._latencies_ms[module_id]
            lat_list.append(duration_seconds * 1000.0)
            if len(lat_list) > 1024:
                del lat_list[: len(lat_list) - 1024]

    def get_call_counts(self, module_id: str) -> tuple[int, int]:
        """Return `(total_calls, error_calls)` for *module_id*."""
        with self._lock:
            total = sum(v for (mid, _), v in self._calls.items() if mid == module_id)
            errors = sum(v for (mid, _), v in self._errors.items() if mid == module_id)
            return total, errors

    def get_avg_latency_ms(self, module_id: str) -> float:
        with self._lock:
            count = self._duration_count.get(module_id, 0)
            if count == 0:
                return 0.0
            return (self._duration_sum[module_id] / count) * 1000.0

    def estimate_p99_latency_ms(self, module_id: str) -> float:
        """Estimate p99 from the cumulative duration buckets."""
        with self._lock:
            count = self._duration_count.get(module_id, 0)
            if not count:
                return 0.0
            target = count * 0.99
            last_bound = 0.0
            for bound, cumulative_count in zip(self._buckets, self._duration_buckets[module_id]):
                if not math.isfinite(bound):
                    continue
                last_bound = bound
                if cumulative_count >= target:
                    break
            return last_bound * 1000.0

    def export_prometheus(self) -> str:
        """Render collected metrics in Prometheus text exposition format."""
        lines: list[str] = []
        with self._lock:
            calls_snapshot = sorted(self._calls.items())
            errors_snapshot = sorted(self._errors.items())
            callback_errors = sorted(self._registry_callback_errors.items())
            dur_modules = sorted(self._duration_count.keys())
            dur_counts = dict(self._duration_count)
            dur_sums = dict(self._duration_sum)
            dur_buckets = {k: list(v) for k, v in self._duration_buckets.items()}

        lines.append("# HELP apcore_module_calls_total Total number of module calls.")
        lines.append("# TYPE apcore_module_calls_total counter")
        for (module_id, status), count in calls_snapshot:
            lines.append(
                f'apcore_module_calls_total{{module_id="{_escape_label(module_id)}",status="{_escape_label(status)}"}} {count}'
            )

        lines.append("# HELP apcore_module_errors_total Total number of module errors.")
        lines.append("# TYPE apcore_module_errors_total counter")
        for (module_id, error_code), count in errors_snapshot:
            lines.append(
                f'apcore_module_errors_total{{module_id="{_escape_label(module_id)}",error_code="{_escape_label(error_code)}"}} {count}'
            )

        if callback_errors:
            lines.append("# HELP apcore_registry_callback_errors_total Total registry callback failures.")
            lines.append("# TYPE apcore_registry_callback_errors_total counter")
            for (event, module_id, error_type), count in callback_errors:
                labels = (
                    f'event="{_escape_label(event)}",module_id="{_escape_label(module_id)}",'
                    f'error_type="{_escape_label(error_type)}"'
                )
                lines.append(f"apcore_registry_callback_errors_total{{{labels}}} {count}")

        lines.append("# HELP apcore_module_duration_seconds Module execution duration in seconds.")
        lines.append("# TYPE apcore_module_duration_seconds histogram")
        for module_id in dur_modules:
            esc = _escape_label(module_id)
            bcounts = dur_buckets.get(module_id, [0] * len(self._buckets))
            for bound, bval in zip(self._buckets, bcounts):
                lines.append(f'apcore_module_duration_seconds_bucket{{module_id="{esc}",le="{bound}"}} {bval}')
            lines.append(f'apcore_module_duration_seconds_bucket{{module_id="{esc}",le="+Inf"}} {dur_counts[module_id]}')
            lines.append(f'apcore_module_duration_seconds_sum{{module_id="{esc}"}} {dur_sums[module_id]:.6f}')
            lines.append(f'apcore_module_duration_seconds_count{{module_id="{esc}"}} {dur_counts[module_id]}')

        return "\n".join(lines) + "\n"


class MetricsMiddleware(Middleware):
    """Middleware recording module call counts, errors, and latencies into a `MetricsCollector`."""

    def __init__(self, collector: MetricsCollector, *, priority: int = 800) -> None:
        super().__init__(priority=priority)
        self._collector = collector

    def before(self, module_id: str, inputs: dict[str, Any], context: Any) -> None:
        starts = METRICS_STARTS.get(context, default=None)
        if not isinstance(starts, list):
            starts = []
            METRICS_STARTS.set(context, starts)
        starts.append(time.monotonic())
        return None

    @staticmethod
    def _pop_duration_seconds(context: Any) -> float:
        duration_ms = getattr(context, "execution_duration_ms", None)
        if duration_ms is not None:
            return duration_ms / 1000
        starts = METRICS_STARTS.get(context, default=None)
        return time.monotonic() - starts.pop() if isinstance(starts, list) and starts else 0.0

    def after(
        self,
        module_id: str,
        inputs: dict[str, Any],
        output: dict[str, Any],
        context: Any,
    ) -> None:
        duration = self._pop_duration_seconds(context)
        self._collector.record_call(module_id, status="success", duration_seconds=duration)
        return None

    def on_error(
        self,
        module_id: str,
        inputs: dict[str, Any],
        error: Exception,
        context: Any,
    ) -> None:
        duration = self._pop_duration_seconds(context)
        code = error.code if isinstance(error, ModuleError) else type(error).__name__
        self._collector.record_call(module_id, status="error", duration_seconds=duration, error_code=code)
        return None


def render_prometheus_metrics(
    collector: MetricsCollector,
    usage_collector: Any | None = None,
) -> str:
    """Render live metrics and optional Core `perception.UsageCollector` snapshot as Prometheus text."""
    output = collector.export_prometheus()
    if usage_collector is not None and hasattr(usage_collector, "export_prometheus"):
        output += usage_collector.export_prometheus()
    return output
