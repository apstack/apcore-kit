"""The Kit loader no longer warns on its operational audit section."""

import logging
from pathlib import Path
from typing import Any

import pytest
import yaml

from apcore_kit.config import ACL

_ACL_RULES: list[dict[str, Any]] = [
    {
        "callers": ["*"],
        "targets": ["executor.email.send_email"],
        "effect": "allow",
        "description": "Allow everything to reach send_email",
    }
]
_NOTICE_MARKER = "apcore#118"

def _write_acl(directory: Path, *, name: str = "policy.yaml", **extra: Any) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    document: dict[str, Any] = {"default_effect": "deny", "rules": _ACL_RULES, **extra}
    target = directory / name
    target.write_text(yaml.safe_dump(document, sort_keys=False), encoding="utf-8")
    return target


def _acl_notices(caplog: pytest.LogCaptureFixture) -> list[str]:
    return [record.getMessage() for record in caplog.records if _NOTICE_MARKER in record.getMessage()]


class TestACLAuditBlockNotice:
    def test_an_audit_block_no_longer_produces_a_deprecation_notice(
        self, tmp_path: Path, caplog: pytest.LogCaptureFixture
    ) -> None:
        """§9.2.4.1's notice is SUPERSEDED by §6.3.2 (spec v1.45.0).

        The block had never been read, so the notice was the only signal an
        operator got. It is now read — it has a delivery contract — and a key
        that has gained a consumer must stop being announced as going away,
        for the same reason §9.2.4 requirement 1 says the table is the whole
        list. This case is the one that fails against a loader that kept the
        notice.
        """
        acl_file = _write_acl(tmp_path, audit={"enabled": True, "include_denied": True, "log_level": "info"})

        with caplog.at_level(logging.WARNING):
            acl = ACL.load(str(acl_file))

        assert _acl_notices(caplog) == []
        assert len(acl.rules) == 1
        assert acl.default_effect == "deny"

    def test_an_acl_file_without_an_audit_block_is_silent(
        self, tmp_path: Path, caplog: pytest.LogCaptureFixture
    ) -> None:
        acl_file = _write_acl(tmp_path)

        with caplog.at_level(logging.WARNING):
            acl = ACL.load(str(acl_file))

        assert _acl_notices(caplog) == []
        assert len(acl.rules) == 1

    def test_another_unknown_root_key_stays_silent(self, tmp_path: Path, caplog: pytest.LogCaptureFixture) -> None:
        """Scoped to ``audit`` deliberately: this is not unknown-key closure.

        An ACL file is parsed into an open mapping and every unrecognised root
        key is dropped in silence. That stays true — turning the deprecation
        notice into a general unknown-key warning would fire on forward-compatible
        and vendor-annotated policies that are perfectly valid today.
        """
        acl_file = _write_acl(tmp_path, telemetry={"enabled": True}, x_vendor_note="kept for the deploy tooling")

        with caplog.at_level(logging.WARNING):
            acl = ACL.load(str(acl_file))

        assert _acl_notices(caplog) == []
        assert [record.getMessage() for record in caplog.records if "telemetry" in record.getMessage()] == []
        assert len(acl.rules) == 1

    def test_an_audit_block_beside_another_unknown_key_still_validates_only_audit(
        self, tmp_path: Path, caplog: pytest.LogCaptureFixture
    ) -> None:
        """§6.3.2 requirement 8 — wiring one block is not unknown-key closure.

        The `audit` subtree is validated; every other unrecognised root key in
        an ACL file keeps being ignored, exactly as §9.2.4.1 scoped its own
        notice. A `telemetry:` block that loaded yesterday loads today.
        """
        acl_file = _write_acl(tmp_path, audit={"enabled": False}, telemetry={"enabled": True})

        with caplog.at_level(logging.WARNING):
            acl = ACL.load(str(acl_file))

        assert len(acl.rules) == 1
        assert [r.getMessage() for r in caplog.records if "telemetry" in r.getMessage()] == []
