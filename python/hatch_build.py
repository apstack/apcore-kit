"""Include the shared A2A Explorer in wheels and source distributions."""

from pathlib import Path
from typing import Any

from hatchling.builders.hooks.plugin.interface import BuildHookInterface


class ExplorerBuildHook(BuildHookInterface):
    def initialize(self, version: str, build_data: dict[str, Any]) -> None:
        project = Path(self.root)
        asset = Path("assets/a2a/explorer/index.html")
        # An unpacked sdist carries the asset inside the Python project.
        source = project / asset
        if not source.is_file():
            source = project.parent / asset
        target = asset if self.target_name == "sdist" else Path("apcore_kit/a2a/explorer/index.html")
        build_data["force_include"][str(source)] = target.as_posix()
