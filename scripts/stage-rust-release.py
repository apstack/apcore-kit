"""Prepare an isolated Cargo project with the canonical release resources."""

from __future__ import annotations

import argparse
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RUST = ROOT / "rust"
IGNORED = shutil.ignore_patterns("__pycache__", ".DS_Store", "*.pyc")


def stage(destination: Path) -> None:
    destination = destination.resolve()
    if destination.is_relative_to(ROOT) or any((path / ".git").exists() for path in destination.parents):
        raise SystemExit("Use a temporary destination outside Git checkouts to avoid VCS data in the crate.")
    if destination.exists() and (not destination.is_dir() or any(destination.iterdir())):
        raise SystemExit("The staging destination must be absent or empty.")
    destination.mkdir(parents=True, exist_ok=True)

    for filename in ("Cargo.toml", "Cargo.lock", "build.rs", "LICENSE", "README.md", "CHANGELOG.md"):
        shutil.copyfile(RUST / filename, destination / filename)
    for name in ("src", "tests", "examples"):
        shutil.copytree(RUST / name, destination / name, ignore=IGNORED)
    for name in ("conformance", "schemas"):
        shutil.copytree(ROOT / name, destination / name, ignore=IGNORED)

    explorer = Path("assets/a2a/explorer/index.html")
    (destination / explorer).parent.mkdir(parents=True)
    shutil.copyfile(ROOT / explorer, destination / explorer)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path, help="Empty staging directory outside the repository")
    stage(parser.parse_args().destination)


if __name__ == "__main__":
    main()
