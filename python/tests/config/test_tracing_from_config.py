"""Validate legacy tracing keys while the compatibility Config is shipped.

The config-driven tracing bootstrap is retired by the 0.35 migration ledger.
Core trace propagation and governed observer behavior are tested separately.
"""

from __future__ import annotations

import warnings
from pathlib import Path
from typing import Any

import pytest

from apcore_kit.config.config import Config
from apcore_kit.config.errors import ConfigError


# ---------------------------------------------------------------------------
# The five keys are readable, writable and validating alike
# ---------------------------------------------------------------------------

_KEYS = (
    ("enabled", False, True),
    ("sampling_rate", 1.0, 0.25),
    ("strategy", "full", "error_first"),
    ("exporter", "stdout", "otlp"),
    ("otlp_endpoint", None, "http://collector:4318/v1/traces"),
)


@pytest.mark.parametrize(("leaf", "default", "written"), _KEYS)
def test_the_key_has_its_canonical_default(leaf: str, default: Any, written: Any) -> None:
    assert Config.from_defaults().get(f"observability.tracing.{leaf}") == default


@pytest.mark.parametrize(("leaf", "default", "written"), _KEYS)
def test_the_key_round_trips_from_a_document(leaf: str, default: Any, written: Any) -> None:
    config = Config({"version": "1.0", "project": {"name": "p"}, "observability": {"tracing": {leaf: written}}})
    assert config.get(f"observability.tracing.{leaf}") == written


@pytest.mark.parametrize(("leaf", "default", "written"), _KEYS)
def test_the_key_round_trips_through_set(leaf: str, default: Any, written: Any) -> None:
    config = Config.from_defaults()
    config.set(f"observability.tracing.{leaf}", written)
    assert config.get(f"observability.tracing.{leaf}") == written


@pytest.mark.parametrize(("leaf", "default", "written"), _KEYS)
def test_the_key_is_accepted_under_strict(leaf: str, default: Any, written: Any) -> None:
    """`strategy` and `otlp_endpoint` were REJECTED here — the defect, exactly.

    `otlp_endpoint` needs its partner: §10.1.1 requirement 3 makes an endpoint
    against a non-OTLP exporter an error, and `stdout` is the default. That rule
    has its own case below.
    """
    tracing: dict[str, Any] = {leaf: written}
    if leaf == "otlp_endpoint" and written is not None:
        tracing["exporter"] = "otlp"
    config = Config(
        {"version": "1.0", "project": {"name": "p"}, "_config": {"strict": True}, "observability": {"tracing": tracing}}
    )
    config.validate()


@pytest.mark.parametrize(
    ("leaf", "bad"),
    [
        ("strategy", "sometimes"),
        ("exporter", "in_memory"),
        ("sampling_rate", 2.0),
        ("otlp_endpoint", ""),
    ],
)
def test_an_out_of_range_value_is_rejected(leaf: str, bad: Any) -> None:
    """`in_memory` is in the list on purpose: §9.15.2 used to name it, and
    §10.1.1 requirement 2 forbids it as a configuration value because the
    in-memory exporter is a test buffer nothing can read back by name."""
    config = Config({"version": "1.0", "project": {"name": "p"}, "observability": {"tracing": {leaf: bad}}})
    with pytest.raises(ConfigError):
        config.validate()


def _load_capturing(observability: dict[str, Any]) -> list[str]:
    """Load a real file and return the deprecation warnings it produced.

    Through `Config.load`, not `Config(document)`: §9.2.4's notice is emitted
    once per configuration LOAD, and `Config(...)` never emits it. A first draft
    of these cases used the constructor, so the negative ones passed while
    naming keys that were still in the table — green for the wrong reason,
    which is worse than red.
    """
    import tempfile

    import yaml

    root = Path(tempfile.mkdtemp())
    path = root / "apcore.yaml"
    path.write_text(
        yaml.safe_dump({"version": "1.0", "project": {"name": "p"}, "observability": observability}),
        encoding="utf-8",
    )
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        Config.load(str(path))
    return [str(w.message) for w in caught if issubclass(w.category, DeprecationWarning)]


@pytest.mark.parametrize(
    ("leaf", "value"),
    [
        ("enabled", True),
        ("sampling_rate", 0.5),
        ("exporter", "stdout"),
        ("strategy", "off"),
        ("otlp_endpoint", None),
    ],
)
def test_legacy_tracing_keys_do_not_warn_as_deprecated(leaf: str, value: Any) -> None:
    """§9.2.4 requirement 1: the table is the whole list, and a key that has
    left it MUST NOT warn. Declaring one of the first three was a deprecation
    notice up to spec v1.43.0."""
    hits = [m for m in _load_capturing({"tracing": {leaf: value}}) if "9.2.4" in m]
    assert hits == [], hits


def test_the_metrics_keys_still_warn() -> None:
    """The other half, and the case that proves the one above can fail.
    `metrics.enabled` and `.exporter` stay in §9.2.4: there is no
    metrics-exporter abstraction in any SDK and `MetricsCollector` arrives only
    as a constructor argument."""
    hits = [m for m in _load_capturing({"metrics": {"enabled": True}}) if "9.2.4" in m]
    assert len(hits) == 1, hits
    assert "observability.metrics.enabled" in hits[0]
