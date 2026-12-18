"""Drive `pipeline_section_wiring.json` verifying Kit 0.3 rejects declarative `pipeline` sections."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AllowAllAuthorizer
from apcore.errors import InvalidInputError
from apcore_kit.app import create_app
from tests._kit_fixtures import load_fixture

FIXTURE = load_fixture("pipeline_section_wiring.json")
CASES: dict[str, dict[str, Any]] = {tc["id"]: tc for tc in FIXTURE["test_cases"]}


@pytest.mark.parametrize("case_id", list(CASES))
def test_loaded_pipeline_section_fails_closed_at_app_startup(case_id: str, tmp_path: Path) -> None:
    case = CASES[case_id]
    config_data = case["input"]["config"]
    config_path = tmp_path / "apcore.yaml"
    config_path.write_text(json.dumps(config_data), encoding="utf-8")
    options = dict(
        config_path=config_path,
        authorizer=AllowAllAuthorizer(),
        audit_sink=InMemoryAuditSink(),
        enable_runtime=False,
        enable_ops=False,
        enable_toolkit=False,
    )
    if "pipeline" not in config_data:
        app = create_app(**options)
        try:
            assert app.executor.is_governed
        finally:
            app.close()
        return

    with pytest.raises(InvalidInputError) as caught:
        create_app(**options)
    assert caught.value.code == "CONFIG_INVALID"
    assert "pipeline" in str(caught.value)
