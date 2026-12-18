"""Prepare the canonical Core artifact for an SDK test job."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import tarfile
import tomllib
from pathlib import Path
from tempfile import TemporaryDirectory


def one_archive(directory: Path, pattern: str) -> Path:
    archives = list(directory.glob(pattern))
    if len(archives) != 1:
        raise SystemExit(f"Expected one {pattern} in {directory}, found {len(archives)}")
    return archives[0]


def unpack_crate(archive: Path, target: Path) -> None:
    with TemporaryDirectory(dir=target.parent) as scratch:
        with tarfile.open(archive) as package:
            package.extractall(scratch, filter="data")
        (root,) = Path(scratch).iterdir()
        root.rename(target)


def stage_rust(directory: Path) -> Path:
    core = directory / "core"
    unpack_crate(one_archive(directory, "apcore-[0-9]*.crate"), core)
    patches = {"apcore": core}
    macros = list(directory.glob("apcore-macros-[0-9]*.crate"))
    if macros:
        archive = one_archive(directory, "apcore-macros-[0-9]*.crate")
        lock = tomllib.loads((core / "Cargo.lock").read_text(encoding="utf-8"))
        (dependency,) = (package for package in lock["package"] if package["name"] == "apcore-macros")
        if archive.name != f"apcore-macros-{dependency['version']}.crate" or (
            hashlib.sha256(archive.read_bytes()).hexdigest() != dependency["checksum"]
        ):
            raise SystemExit("The Core macro archive does not match the packaged Core lockfile")
        patches["apcore-macros"] = directory / "macros"
        unpack_crate(archive, patches["apcore-macros"])
    config = directory / "cargo-patch.toml"
    entries = [f"{package} = {{ path = {json.dumps(path.as_posix())} }}" for package, path in patches.items()]
    config.write_text("[patch.crates-io]\n" + "\n".join(entries) + "\n", encoding="utf-8")
    return config


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sdk", choices=("python", "typescript", "rust"))
    parser.add_argument("directory", type=Path)
    options = parser.parse_args()
    directory = options.directory.resolve()
    if options.sdk == "python":
        key, location = "KIT_CORE_PYTHON_WHEEL", one_archive(directory, "apcore-[0-9]*.whl")
    elif options.sdk == "typescript":
        key, location = "KIT_CORE_NPM_TARBALL", one_archive(directory, "apcore-js-[0-9]*.tgz")
    else:
        key, location = "KIT_CORE_CARGO_CONFIG", stage_rust(directory)
    with Path(os.environ["GITHUB_ENV"]).open("a", encoding="utf-8", newline="\n") as output:
        output.write(f"{key}={location}\n")


if __name__ == "__main__":
    main()
