"""Platform helpers for the shared conformance fixtures."""

import os
from collections.abc import Callable
from pathlib import Path, PureWindowsPath

import pytest


@pytest.fixture
def native_location() -> Callable[[str], str]:
    def translate(location: str) -> str:
        # Shared fixtures spell absolute paths as POSIX paths. A leading slash
        # by itself does not identify an absolute filesystem location on Windows.
        if os.name == "nt" and location.startswith("/"):
            return str(PureWindowsPath(f"C:{location}"))
        return location

    return translate


@pytest.fixture
def make_symlink() -> Callable[[Path, Path], None]:
    def create(link: Path, target: Path) -> None:
        try:
            link.symlink_to(target, target_is_directory=target.is_dir())
        except OSError as error:
            if getattr(error, "winerror", None) == 1314:  # ERROR_PRIVILEGE_NOT_HELD
                pytest.skip("Creating symlinks requires Windows Developer Mode or elevated privileges")
            raise

    return create
