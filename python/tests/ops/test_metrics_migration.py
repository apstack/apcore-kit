"""Regression coverage for registry metrics and histogram estimation in Kit Ops."""

import re

from apcore import Registry
from apcore_kit.ops import MetricsCollector


def test_histogram_p99_uses_largest_bucket_when_samples_overflow() -> None:
    collector = MetricsCollector(buckets=(0.02, 5.0, 10.0))
    for _ in range(5):
        collector.observe_duration("demo.slow", 20.0)
        collector.observe_duration("demo.fast", 0.015)
    assert collector.estimate_p99_latency_ms("demo.slow") == 10_000.0
    assert collector.estimate_p99_latency_ms("demo.fast") == 20.0
    assert collector.estimate_p99_latency_ms("demo.unused") == 0.0


def test_registry_callback_failures_emit_a_prometheus_counter_until_detached() -> None:
    class Probe:
        description = "Metrics probe"
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}

        def execute(self, inputs, context):
            return inputs

    def fail(module_id, module):
        raise ValueError("callback failed")

    registry = Registry()
    collector = MetricsCollector()
    detach = collector.attach_registry(registry)
    registry.on("register", fail)
    registry.register("demo.probe", Probe())
    detach()
    registry.register("demo.detached", Probe())
    collector.record_call("demo.probe")

    output = collector.export_prometheus()
    assert 'apcore_registry_callback_errors_total{event="register",module_id="demo.probe",error_type="ValueError"} 1' in output
    assert "demo.detached" not in output
    assert "apcore_module_calls_total" in output
    for line in output.splitlines():
        if line and not line.startswith("#"):
            assert re.fullmatch(r"[a-zA-Z_:][a-zA-Z0-9_:]*", re.split(r"[{ ]", line, maxsplit=1)[0])
