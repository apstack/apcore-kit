"""Compile host redaction for Python's context log output."""

from typing import Any

import pytest

from apcore_kit.config.errors import ConfigError
from apcore_kit.config import Config
from apcore_kit.ops import compile_context_log_redaction


class TestRedactionConfigFromConfig:
    """``compile_context_log_redaction`` reads the obs.redaction.* keys."""

    def test_reads_sensitive_keys_from_config(self) -> None:
        cfg = Config.from_defaults()
        cfg.set("obs.redaction.sensitive_keys", ["foo", "bar"])
        rc = compile_context_log_redaction(cfg)
        assert rc.sensitive_keys == ["foo", "bar"]

    def test_reads_regex_patterns_from_config(self) -> None:
        cfg = Config.from_defaults()
        cfg.set("obs.redaction.regex_patterns", [r"^Bearer\s+\S+$", r"^sk-[A-Za-z0-9]+$"])
        rc = compile_context_log_redaction(cfg)
        assert rc.regex_patterns == [r"^Bearer\s+\S+$", r"^sk-[A-Za-z0-9]+$"]

    def test_reads_replacement_from_config(self) -> None:
        cfg = Config.from_defaults()
        cfg.set("obs.redaction.replacement", "<<HIDDEN>>")
        rc = compile_context_log_redaction(cfg)
        assert rc.replacement == "<<HIDDEN>>"



class TestConfigDefaults:
    """The ``obs`` namespace ships with sane defaults via ``compile_context_log_redaction``.

    ``Config.from_defaults()`` runs in legacy (flat) mode and does not
    materialise namespace defaults into the data dict — that is the job of
    namespace-mode loading.  Verify the user-facing helper
    :meth:`compile_context_log_redaction` falls back to the same default list
    and that the namespace registration is correctly wired.
    """

    def test_from_config_returns_defaults_when_keys_missing(self) -> None:
        cfg = Config.from_defaults()
        rc = compile_context_log_redaction(cfg)
        assert "password" in rc.sensitive_keys
        assert "token" in rc.sensitive_keys
        assert "_secret_*" in rc.sensitive_keys
        assert rc.regex_patterns == []
        assert rc.replacement == "***REDACTED***"

    def test_obs_namespace_registered(self) -> None:
        from apcore_kit.config.config import _GLOBAL_NS_REGISTRY

        assert "obs" in _GLOBAL_NS_REGISTRY
        reg = _GLOBAL_NS_REGISTRY["obs"]
        assert reg.defaults is not None
        assert "redaction" in reg.defaults
        defaults = reg.defaults["redaction"]
        assert "password" in defaults["sensitive_keys"]
        assert "_secret_*" in defaults["sensitive_keys"]
        assert defaults["regex_patterns"] == []
        assert defaults["replacement"] == "***REDACTED***"


@pytest.mark.parametrize("invalid", [-1, True, 1.5, "2", 1 << 53])
def test_invalid_regex_scan_cap_is_rejected_by_config(invalid: Any) -> None:
    config = Config(
        {"version": "2.0.0", "project": {"name": "test"}, "obs": {"redaction": {"max_regex_scan_length": invalid}}}
    )
    with pytest.raises(ConfigError, match="max_regex_scan_length"):
        config.validate()
