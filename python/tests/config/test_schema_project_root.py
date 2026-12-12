"""Kit schema paths use the root captured by host configuration."""

from pathlib import Path

import pytest
import yaml

from apcore_kit.config import Config
from apcore_kit.toolkit import SchemaLoader


@pytest.fixture(autouse=True)
def _no_ambient_config(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("APCORE_CONFIG_FILE", raising=False)


def _write_config(directory: Path, name: str, document: dict[str, object] | None = None) -> Path:
    directory.mkdir(parents=True, exist_ok=True)
    payload: dict[str, object] = document if document is not None else {}
    payload = {"version": "1.0", "project": {"name": "project-root"}, **payload}
    target = directory / name
    target.write_text(yaml.safe_dump(payload, sort_keys=False), encoding="utf-8")
    return target


class TestProjectRootConsumers:
    """Configuration and consumers use the same root before and after loading."""

    def test_schema_validation_and_loading_share_project_root_after_chdir(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        config_dir = tmp_path / "config-dir"
        run_dir = tmp_path / "run-dir"
        run_dir.mkdir()
        (config_dir / "schemas").mkdir(parents=True)
        config_file = _write_config(
            config_dir, "apcore.yaml", {"schema": {"root": "./schemas", "strategy": "yaml_only"}}
        )
        monkeypatch.chdir(run_dir)
        config = Config.load(str(config_file))
        (run_dir / "schemas").mkdir()
        monkeypatch.chdir(tmp_path)
        config.reload()

        loader = SchemaLoader(config)

        assert loader.schemas_dir == (config_dir / "schemas").resolve()
        assert config.project_root == str(config_dir.resolve())

    def test_reload_follows_the_config_link_with_its_original_project_root(
        self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
    ) -> None:
        run_dir = tmp_path / "project"
        run_dir.mkdir()
        first = _write_config(tmp_path / "elsewhere", "first.yaml", {"schema": {"root": "./schemas"}})
        second = _write_config(tmp_path / "elsewhere", "second.yaml", {"schema": {"root": "./new-schemas"}})
        link = run_dir / "apcore.yaml"
        link.symlink_to(first)
        monkeypatch.chdir(run_dir)
        config = Config.load("apcore.yaml")

        link.unlink()
        link.symlink_to(second)
        monkeypatch.chdir(tmp_path)
        config.reload()

        assert config.source_path == "apcore.yaml"
        assert config.project_root == str(run_dir.resolve())
        assert SchemaLoader(config).schemas_dir == run_dir.resolve() / "new-schemas"

    def test_programmatic_empty_paths_fall_through(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        monkeypatch.chdir(tmp_path)
        config = Config(data={"acl": {"root": ""}, "schema": {"root": ""}})

        assert SchemaLoader(config).schemas_dir == tmp_path.resolve() / "schemas"
        with pytest.raises(ValueError, match="empty configuration value"):
            config.resolve_path("")

        config.set("schema.root", "./declared")
        config.set("schema.root", "")
        assert SchemaLoader(config).schemas_dir == tmp_path.resolve() / "declared"
