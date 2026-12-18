"""Exercise in-memory redaction matching, defaults, and log capture."""
from __future__ import annotations

import io
import json


from apcore_kit.ops.logging import (
    ContextLogger,
    RedactionConfig,
)
from apcore.utils.redaction import matches_sensitive_key, redact_sensitive


class TestDefaultRedactionConfig:
    def test_default_sensitive_keys_cover_common_terms(self) -> None:
        """The default list MUST cover password / token / api_key / authorization."""
        rc = RedactionConfig.default()
        for term in ("password", "token", "api_key", "authorization", "secret", "ssn", "credit_card"):
            assert term in rc.sensitive_keys, f"default sensitive_keys missing {term!r}"

    def test_default_includes_legacy_secret_prefix(self) -> None:
        """Backward-compat: the legacy ``_secret_*`` glob remains in the defaults."""
        rc = RedactionConfig.default()
        assert "_secret_*" in rc.sensitive_keys


class TestKeyMatching:
    """``matches_sensitive_key`` — case-insensitive substring + glob."""

    def test_case_insensitive_substring_match(self) -> None:
        assert matches_sensitive_key("X-API-Key", ["api_key"])
        assert matches_sensitive_key("Password", ["password"])
        assert matches_sensitive_key("AUTHORIZATION", ["authorization"])

    def test_glob_pattern_matches_legacy_prefix(self) -> None:
        assert matches_sensitive_key("_secret_token", ["_secret_*"])
        assert matches_sensitive_key("_SECRET_API_KEY", ["_secret_*"])

    def test_non_matching_keys_pass_through(self) -> None:
        assert not matches_sensitive_key("username", ["password", "token"])
        assert not matches_sensitive_key("email", ["password"])


class TestValueRegexMatching:
    """Log rules match string values case-insensitively."""

    def test_regex_matches_bearer_token(self) -> None:
        config = RedactionConfig(regex_patterns=[r"^Bearer\s+.+$"])
        assert config.redact_value("Bearer abc.def.ghi") == "***REDACTED***"
        assert config.redact_value("bearer abc.def.ghi") == "***REDACTED***"

    def test_regex_does_not_match_non_string_unless_stringified(self) -> None:
        config = RedactionConfig(regex_patterns=[r"^Bearer"])
        assert config.redact_value(42) == 42
        assert config.redact_value(None) is None

    def test_invalid_regex_does_not_crash(self) -> None:
        # Operator typo should not blow up the redactor.
        assert RedactionConfig(regex_patterns=["[invalid"]).redact_value("anything") == "anything"


class TestContextLoggerWithConfig:
    """End-to-end: ContextLogger emits redacted entries based on RedactionConfig."""

    def _last_entry(self, buf: io.StringIO) -> dict:
        return json.loads(buf.getvalue().splitlines()[-1])

    def test_default_logger_redacts_common_keys(self) -> None:
        buf = io.StringIO()
        logger = ContextLogger(name="t", output=buf)
        logger.info("msg", extra={"password": "hunter2", "name": "alice"})
        entry = self._last_entry(buf)
        assert entry["extra"]["password"] == "***REDACTED***"
        assert entry["extra"]["name"] == "alice"

    def test_default_logger_redacts_token_substring(self) -> None:
        buf = io.StringIO()
        logger = ContextLogger(name="t", output=buf)
        logger.info("msg", extra={"X-API-Key": "sk-abc"})
        entry = self._last_entry(buf)
        # "api_key" substring matches "X-API-Key" case-insensitively.
        assert entry["extra"]["X-API-Key"] == "***REDACTED***"

    def test_explicit_config_overrides_defaults(self) -> None:
        buf = io.StringIO()
        # Empty sensitive_keys disables key-name matching entirely.
        rc = RedactionConfig(sensitive_keys=[])
        logger = ContextLogger(name="t", output=buf, redaction_config=rc)
        logger.info("msg", extra={"password": "hunter2"})
        entry = self._last_entry(buf)
        assert entry["extra"]["password"] == "hunter2"

    def test_regex_value_pattern_redacts_string(self) -> None:
        buf = io.StringIO()
        rc = RedactionConfig(
            sensitive_keys=[],
            regex_patterns=[r"^Bearer\s+.+$"],
        )
        logger = ContextLogger(name="t", output=buf, redaction_config=rc)
        logger.info("msg", extra={"header": "Bearer xyz.abc"})
        entry = self._last_entry(buf)
        assert entry["extra"]["header"] == "***REDACTED***"

    def test_legacy_secret_prefix_still_works(self) -> None:
        buf = io.StringIO()
        logger = ContextLogger(name="t", output=buf)
        logger.info("msg", extra={"_secret_token": "abc"})
        entry = self._last_entry(buf)
        assert entry["extra"]["_secret_token"] == "***REDACTED***"


class TestRedactSensitiveUtility:
    """``apcore.utils.redaction.redact_sensitive`` — Config-driven defaults."""

    def test_default_sensitive_keys_redact_password(self) -> None:
        result = redact_sensitive({"password": "hunter2", "name": "alice"}, {})
        assert result["password"] == "***REDACTED***"
        assert result["name"] == "alice"

    def test_default_sensitive_keys_redact_authorization(self) -> None:
        result = redact_sensitive({"Authorization": "Bearer xyz"}, {})
        assert result["Authorization"] == "***REDACTED***"

    def test_explicit_empty_sensitive_keys_disables_key_matching(self) -> None:
        result = redact_sensitive({"password": "hunter2"}, {}, sensitive_keys=[])
        assert result["password"] == "hunter2"

    def test_regex_pattern_redacts_value(self) -> None:
        result = redact_sensitive(
            {"header": "Bearer abc.def"},
            {},
            sensitive_keys=[],
            regex_patterns=[r"^Bearer\s+.+$"],
        )
        assert result["header"] == "***REDACTED***"

    def test_case_insensitive_key_match(self) -> None:
        result = redact_sensitive(
            {"X-API-KEY": "sk-abc"},
            {},
            sensitive_keys=["api_key"],
        )
        assert result["X-API-KEY"] == "***REDACTED***"

    def test_replacement_token_override(self) -> None:
        result = redact_sensitive(
            {"password": "hunter2"},
            {},
            sensitive_keys=["password"],
            replacement="<<HIDDEN>>",
        )
        assert result["password"] == "<<HIDDEN>>"

    def test_legacy_secret_prefix_default(self) -> None:
        result = redact_sensitive({"_secret_x": "v"}, {})
        assert result["_secret_x"] == "***REDACTED***"


class TestLegacyValuePatternsStringOnly:
    """#123: §10.6.1 requirement 2 — the legacy ``value_patterns`` rule never stringifies a value."""

    def test_non_string_values_are_not_tested(self) -> None:
        from apcore_kit.ops.logging import _apply_redaction_config

        config = RedactionConfig(value_patterns=[r"\d+", r"True", r"\{"])
        data = {"amount": 42, "flag": True, "nested": {"a": 1}, "items": [1, 2]}
        assert _apply_redaction_config(data, config) == data

    def test_string_values_still_match(self) -> None:
        from apcore_kit.ops.logging import _apply_redaction_config

        config = RedactionConfig(value_patterns=[r"\d+"], replacement="X")
        assert _apply_redaction_config({"amount": "42"}, config) == {"amount": "X"}
