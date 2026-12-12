"""Project root discovery and path consumers (PROTOCOL_SPEC §9.2.2)."""

from __future__ import annotations

import sys
import textwrap
from pathlib import Path

import pytest
import yaml

from apcore_kit.config import ACL
from apcore_kit.config import Config

_ACL_POLICY = textwrap.dedent(
    """\
    default_effect: deny
    rules:
      - callers: ["*"]
        targets: ["greet"]
        effect: allow
        description: "Allow everything to reach greet"
    """
)


@pytest.fixture(autouse=True)
def _no_ambient_config(monkeypatch: pytest.MonkeyPatch) -> None:
    """§9.14 discovery must be decided by each case, not by the environment."""
    monkeypatch.delenv("APCORE_CONFIG_FILE", raising=False)


def _write_config(directory: Path, name: str, document: dict[str, object] | None = None) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    payload: dict[str, object] = document if document is not None else {}
    payload = {"version": "1.0", "project": {"name": "project-root"}, **payload}
    target = directory / name
    target.write_text(yaml.safe_dump(payload, sort_keys=False), encoding="utf-8")
    return target


def _fake_home(root: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Point ``Path.home()`` at ``root`` so tiers 6-7 are reachable in a test."""
    monkeypatch.setattr("pathlib.Path.home", lambda: root)
    return root


def _user_config_dir(home: Path) -> Path:
    """The §9.14 tier 6 directory for this platform."""
    if sys.platform == "darwin":
        return home / "Library" / "Application Support" / "apcore"
    return home / ".config" / "apcore"


class TestACLProjectRoot:
    def test_acl_discover_uses_project_root_for_explicit_file(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        config_dir = tmp_path / "config-dir"
        run_dir = tmp_path / "run-dir"
        run_dir.mkdir()
        (config_dir / "acl").mkdir(parents=True)
        (config_dir / "acl" / "global_acl.yaml").write_text(_ACL_POLICY, encoding="utf-8")
        config_file = _write_config(config_dir, "apcore.yaml", {"acl": {"root": "./acl"}})
        monkeypatch.chdir(run_dir)
        config = Config.load(str(config_file), validate=False)

        acl = ACL.discover(config)

        # Found next to the config file even though CWD has no ./acl at all.
        assert acl is not None
        assert acl.check(caller_id="anything", target_id="greet") is True

    def test_acl_discover_uses_project_root_for_user_file(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        home = _fake_home(tmp_path / "home", monkeypatch)
        user_config_dir = _user_config_dir(home)
        _write_config(user_config_dir, "config.yaml", {"acl": {"root": "./acl"}})
        run_dir = tmp_path / "project"
        (run_dir / "acl").mkdir(parents=True)
        (run_dir / "acl" / "global_acl.yaml").write_text(_ACL_POLICY, encoding="utf-8")
        (user_config_dir / "acl").mkdir()
        (user_config_dir / "acl" / "global_acl.yaml").write_text("default_effect: deny\nrules: []\n", encoding="utf-8")
        monkeypatch.chdir(run_dir)
        config = Config.load()
        monkeypatch.chdir(tmp_path)

        acl = ACL.discover(config)

        assert acl is not None
        assert acl.check(caller_id="anything", target_id="greet") is True
