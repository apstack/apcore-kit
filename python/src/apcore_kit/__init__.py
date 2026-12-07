"""Toolkit and protocol adapters for the APCore runtime."""

from importlib.metadata import PackageNotFoundError
from importlib.metadata import version as _distribution_version

try:
    __version__ = _distribution_version("apcore-kit")
except PackageNotFoundError:
    __version__ = "unknown"

__all__ = ["__version__"]
