#!/usr/bin/env python3
"""Plan, record, and verify versioned Surfaces SDK releases."""

import argparse
import hashlib
import json
import re
import subprocess
import tarfile
import time
import tomllib
import zipfile
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import urlopen


ROOT = Path(__file__).resolve().parents[1]
NAME = "apcore-kit"
VERSION_NUMBER = r"(?:0|[1-9][0-9]*)"
STABLE_VERSION_PATTERN = rf"{VERSION_NUMBER}\.{VERSION_NUMBER}\.{VERSION_NUMBER}"
VERSION_PATTERN = rf"{STABLE_VERSION_PATTERN}(?:-rc\.{VERSION_NUMBER})?"
COMMIT_PATTERN = r"[0-9a-f]{40}"
SDK_REGISTRIES = {"python": "pypi", "rust": "crates.io", "typescript": "npm"}
SDK_MANIFESTS = {
    "python": "python/pyproject.toml",
    "rust": "rust/Cargo.toml",
    "typescript": "typescript/package.json",
}
EXPLORER = "assets/a2a/explorer/index.html"
BRIDGE_KIT_VERSION = "0.3.0-rc.0"
BRIDGE_CORE_VERSION = "0.35.0-rc.0"
CARGO_PUBLIC_REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"


def artifact_names(version: str) -> dict[str, tuple[str, ...]]:
    if not re.fullmatch(VERSION_PATTERN, version):
        raise ValueError(f"Unsupported Surfaces version: {version}")
    python_version = version.replace("-rc.", "rc")
    return {
        "pypi": (f"apcore_kit-{python_version}-py3-none-any.whl", f"apcore_kit-{python_version}.tar.gz"),
        "npm": (f"{NAME}-{version}.tgz",),
        "crates.io": (f"{NAME}-{version}.crate",),
    }


def parse_tags(tags: object) -> dict[str, str]:
    if not isinstance(tags, dict) or not tags or set(tags) - SDK_REGISTRIES.keys():
        raise ValueError("Expected a non-empty JSON object keyed by python, rust, or typescript")
    versions = {}
    for sdk in SDK_REGISTRIES:
        if sdk not in tags:
            continue
        prefix = f"kit/{sdk}/v"
        tag = tags[sdk]
        if not isinstance(tag, str) or not re.fullmatch(rf"{prefix}{VERSION_PATTERN}", tag):
            raise ValueError(f"Expected a {sdk} tag of the form {prefix}X.Y.Z or {prefix}X.Y.Z-rc.N")
        versions[sdk] = tag.removeprefix(prefix)
    return versions


def git(*args: str) -> str:
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def source_version(sdk: str, commit: str | None = None) -> str:
    path = SDK_MANIFESTS[sdk]
    source = git("show", f"{commit}:{path}") if commit else (ROOT / path).read_text()
    if sdk == "python":
        package = tomllib.loads(source)["project"]
    elif sdk == "rust":
        package = tomllib.loads(source)["package"]
    else:
        package = json.loads(source)
    version = package["version"]
    if sdk == "python" and re.fullmatch(rf"{STABLE_VERSION_PATTERN}rc{VERSION_NUMBER}", version):
        version = version.replace("rc", "-rc.")
    if package["name"] != NAME or not re.fullmatch(VERSION_PATTERN, version):
        raise ValueError(f"{path} must identify {NAME} and a supported release version")
    if sdk == "python" and package["version"] != version.replace("-rc.", "rc"):
        raise ValueError(f"{path} must use the canonical Python version {version.replace('-rc.', 'rc')}")
    return version


def release_selection(sdk: str) -> dict:
    selected = SDK_MANIFESTS if sdk == "all" else (sdk,)
    commit = git("rev-parse", "HEAD")
    tags = {language: f"kit/{language}/v{source_version(language, commit)}" for language in selected}
    return {"commit": commit, "tags": tags}


def release_plan(tags: dict[str, str]) -> dict:
    versions = parse_tags(tags)
    commit = git("rev-parse", "HEAD")
    for sdk, version in versions.items():
        tag = tags[sdk]
        if git("rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}") != commit:
            raise ValueError(f"Tag {tag} does not resolve to checked-out commit {commit}")
        if source_version(sdk, commit) != version or source_version(sdk) != version:
            raise ValueError(f"Tag {tag} does not match the version in {SDK_MANIFESTS[sdk]}")
    return {"package": NAME, "commit": commit, "versions": versions, "tags": {sdk: tags[sdk] for sdk in versions}}


def selected_artifacts(versions: dict[str, str]) -> dict[str, tuple[str, ...]]:
    return {SDK_REGISTRIES[sdk]: artifact_names(version)[SDK_REGISTRIES[sdk]] for sdk, version in versions.items()}


def release_manifest(directory: Path, plan: dict) -> dict:
    expected = selected_artifacts(plan["versions"])
    names = {name for artifacts in expected.values() for name in artifacts}
    archives = {path.name for path in directory.iterdir() if path.name.endswith((".whl", ".tar.gz", ".crate", ".tgz"))}
    if archives != names:
        raise ValueError(f"Unexpected distributions (missing: {sorted(names - archives)}, extra: {sorted(archives - names)})")

    files = {}
    for registry, registry_names in expected.items():
        files[registry] = {}
        for name in registry_names:
            with (directory / name).open("rb") as artifact:
                files[registry][name] = hashlib.file_digest(artifact, "sha256").hexdigest()
    return {**plan, "files": files}


def validate_manifest(manifest: dict) -> None:
    if not isinstance(manifest, dict) or manifest.get("package") != NAME:
        raise ValueError("Unexpected release package")
    commit = manifest.get("commit")
    if not isinstance(commit, str) or not re.fullmatch(COMMIT_PATTERN, commit):
        raise ValueError("Manifest must identify a full commit SHA")
    versions = parse_tags(manifest.get("tags"))
    if manifest.get("versions") != versions:
        raise ValueError("Manifest versions must match the scoped release tags")
    expected = selected_artifacts(versions)
    files = manifest.get("files")
    if not isinstance(files, dict) or set(files) != set(expected):
        raise ValueError("Manifest must cover exactly the selected SDK registries")
    for registry, names in expected.items():
        entries = files[registry]
        if not isinstance(entries, dict) or set(entries) != set(names) or not all(
            isinstance(digest, str) and re.fullmatch(r"[0-9a-f]{64}", digest) for digest in entries.values()
        ):
            raise ValueError(f"Invalid artifact entries for {registry}")


def allow_prerelease(manifest: Path, version: str) -> None:
    if not re.fullmatch(VERSION_PATTERN, version) or "-rc." not in version:
        raise ValueError("Expected the exact Surfaces RC version")
    data = manifest.read_text()
    if manifest.name == "pyproject.toml":
        # Keep extras and environment markers on each dependency occurrence.
        pattern = r'''(["']apcore-kit(?:\[[^"'\]]+\])?)[ \t]*[<>=!~][^"';\n]*'''
        value = version.replace("-rc.", "rc")
        data, count = re.subn(pattern, lambda match: match[1] + "==" + value, data)
    elif manifest.name == "Cargo.toml":
        pattern = r'(?m)^(apcore-kit\s*=\s*\{[^\n}]*?\bversion\s*=\s*")[^"]+("[^\n]*\})'
        data, count = re.subn(pattern, lambda match: match[1] + "=" + version + match[2], data)
    else:
        raise ValueError(f"Unsupported consumer manifest: {manifest.name}")
    if count == 0:
        raise ValueError(f"No Surfaces dependency in {manifest}")
    manifest.write_text(data)


def check_bridge_python_lock(source: str) -> None:
    version = BRIDGE_CORE_VERSION.replace("-rc.", "rc")
    packages = tomllib.loads(source).get("package", [])
    core = [package for package in packages if package["name"] == "apcore"]
    error = f"uv.lock must lock apcore {version} from PyPI with hashed distributions"
    if len(core) != 1 or core[0].get("version") != version:
        raise ValueError(error)
    package = core[0]
    if package.get("source") != {"registry": "https://pypi.org/simple"}:
        raise ValueError(error)
    wheels = package.get("wheels", [])
    if not package.get("sdist") or not wheels:
        raise ValueError(error)
    for artifact in (package["sdist"], *wheels):
        url = urlsplit(artifact.get("url", ""))
        if (
            url.scheme != "https"
            or url.netloc != "files.pythonhosted.org"
            or not re.fullmatch(r"sha256:[0-9a-f]{64}", artifact.get("hash", ""))
        ):
            raise ValueError(error)


def check_bridge_crate_lock(archive: tarfile.TarFile, member: str) -> None:
    try:
        lockfile = archive.extractfile(member)
    except KeyError:
        lockfile = None
    if lockfile is None:
        raise ValueError(f"Missing {member} for the Kit bridge candidate")
    with lockfile:
        packages = tomllib.loads(lockfile.read().decode())["package"]
    core = [package for package in packages if package["name"] == "apcore"]
    if len(core) != 1 or (
        core[0]["version"] != BRIDGE_CORE_VERSION
        or core[0].get("source") != CARGO_PUBLIC_REGISTRY
        or not re.fullmatch(r"[0-9a-f]{64}", core[0].get("checksum", ""))
    ):
        raise ValueError(f"{member} must lock apcore {BRIDGE_CORE_VERSION} from crates.io with a checksum")


def check_release_assets(directory: Path, versions: dict[str, str]) -> None:
    artifacts = selected_artifacts(versions)
    explorer = ROOT / EXPLORER
    members: dict[str, dict[str, Path]] = {}
    if "pypi" in artifacts:
        wheel, sdist = artifacts["pypi"]
        with zipfile.ZipFile(directory / wheel) as archive:
            if archive.read("apcore_kit/a2a/explorer/index.html") != explorer.read_bytes():
                raise ValueError(f"Explorer asset in {wheel} differs from source")
        members[sdist] = {f"{sdist.removesuffix('.tar.gz')}/{EXPLORER}": explorer}
    if "crates.io" in artifacts:
        (crate,) = artifacts["crates.io"]
        prefix = crate.removesuffix(".crate")
        members[crate] = {f"{prefix}/{EXPLORER}": explorer}
        for fixture in sorted((ROOT / "conformance").rglob("*")):
            relative = fixture.relative_to(ROOT)
            if (
                not fixture.is_file()
                or "__pycache__" in relative.parts
                or fixture.name == ".DS_Store"
                or fixture.suffix == ".pyc"
            ):
                continue
            members[crate][f"{prefix}/{relative.as_posix()}"] = fixture
    if "npm" in artifacts:
        (npm,) = artifacts["npm"]
        members[npm] = {"package/dist/a2a/explorer/index.html": explorer}
    for filename, expected in members.items():
        with tarfile.open(directory / filename) as archive:
            if filename == f"{NAME}-{BRIDGE_KIT_VERSION}.crate":
                check_bridge_crate_lock(archive, f"{filename.removesuffix('.crate')}/Cargo.lock")
            for member, source in expected.items():
                try:
                    entry = archive.extractfile(member)
                except KeyError:
                    raise ValueError(f"Missing {member} in {filename}") from None
                if entry is None or entry.read() != source.read_bytes():
                    raise ValueError(f"{member} in {filename} differs from source")


def fetch(url: str) -> bytes:
    with urlopen(url, timeout=30) as response:
        return response.read()


def registry_files(registry: str, version: str) -> dict[str, str]:
    names = artifact_names(version)[registry]
    if registry == "pypi":
        python_version = version.replace("-rc.", "rc")
        release = json.loads(fetch(f"https://pypi.org/pypi/{NAME}/{python_version}/json"))
        files = {entry["filename"]: entry["url"] for entry in release["urls"]}
        urls = {name: files[name] for name in names if name in files}
        if any(urlsplit(url).hostname != "files.pythonhosted.org" or urlsplit(url).scheme != "https"
               for url in urls.values()):
            raise ValueError("Unexpected PyPI artifact host")
        return urls
    if registry == "npm":
        return {names[0]: f"https://registry.npmjs.org/{NAME}/-/{names[0]}"}
    return {names[0]: f"https://static.crates.io/crates/{NAME}/{names[0]}"}


def verify_manifest(manifest: dict) -> dict:
    validate_manifest(manifest)
    statuses = {}
    for sdk, version in manifest["versions"].items():
        registry = SDK_REGISTRIES[sdk]
        expected = manifest["files"][registry]
        try:
            urls = registry_files(registry, version)
            if set(urls) != set(expected):
                statuses[registry] = "missing"
                continue
            for name, url in urls.items():
                if hashlib.sha256(fetch(url)).hexdigest() != expected[name]:
                    statuses[registry] = "digest-mismatch"
                    break
            else:
                statuses[registry] = "verified"
        except HTTPError as error:
            # The crates.io download host returns 403 for crates that do not exist.
            if error.code == 404 or registry == "crates.io" and error.code == 403:
                statuses[registry] = "missing"
            else:
                statuses[registry] = f"http-{error.code}"
        except (TimeoutError, URLError):
            statuses[registry] = "unreachable"

    return {**manifest, "registries": {registry: {"status": status} for registry, status in statuses.items()}}


def missing_artifacts(manifest: dict, registry: str) -> list[str]:
    validate_manifest(manifest)
    expected = manifest["files"][registry]
    sdk = next(sdk for sdk, target in SDK_REGISTRIES.items() if target == registry)
    try:
        urls = registry_files(registry, manifest["versions"][sdk])
    except HTTPError as error:
        if error.code == 404 and registry == "pypi":
            return list(expected)
        raise
    missing = []
    for name, digest in expected.items():
        if name not in urls:
            missing.append(name)
            continue
        try:
            published = fetch(urls[name])
        except HTTPError as error:
            if error.code == 404 or registry == "crates.io" and error.code == 403:
                missing.append(name)
                continue
            raise
        if hashlib.sha256(published).hexdigest() != digest:
            raise ValueError(f"Public registry checksum mismatch for {name}")
    return missing


def check_latest(version: str) -> None:
    if not re.fullmatch(STABLE_VERSION_PATTERN, version):
        raise ValueError("Only a stable release can become npm latest")
    latest = json.loads(fetch(f"https://registry.npmjs.org/-/package/{NAME}/dist-tags")).get("latest")
    if latest is None:
        return
    current = re.match(rf"{STABLE_VERSION_PATTERN}(?=$|[-+])", latest)
    if current is None:
        raise ValueError(f"Unexpected npm latest version: {latest}")
    if tuple(map(int, version.split("."))) < tuple(map(int, current[0].split("."))):
        raise ValueError(f"{version} is older than npm latest ({latest})")


def read_tags_argument(argument: str) -> dict[str, str]:
    try:
        tags = json.loads(argument)
        parse_tags(tags)
    except ValueError as error:
        raise argparse.ArgumentTypeError(str(error)) from error
    return tags


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    version = commands.add_parser("version")
    version.add_argument("sdk", choices=SDK_REGISTRIES)
    select = commands.add_parser("select")
    select.add_argument("sdk", choices=("all", *SDK_REGISTRIES))
    select.add_argument("--manifest", type=Path)
    plan = commands.add_parser("plan")
    plan.add_argument("tags", type=read_tags_argument, metavar="TAGS_JSON")
    record = commands.add_parser("record")
    record.add_argument("directory", type=Path)
    record.add_argument("output", type=Path)
    record.add_argument("tags", type=read_tags_argument, metavar="TAGS_JSON")
    local = commands.add_parser("verify-local")
    local.add_argument("manifest", type=Path)
    local.add_argument("tags", nargs="?", type=read_tags_argument, metavar="TAGS_JSON")
    candidate = commands.add_parser("allow-prerelease")
    candidate.add_argument("manifest", type=Path)
    candidate.add_argument("version")
    python_lock = commands.add_parser("check-bridge-python-lock")
    python_lock.add_argument("lockfile", type=Path)
    verify = commands.add_parser("verify")
    verify.add_argument("manifest", type=Path)
    verify.add_argument("receipt", type=Path)
    verify.add_argument("--wait", action="store_true")
    missing = commands.add_parser("missing")
    missing.add_argument("manifest", type=Path)
    missing.add_argument("registry", choices=SDK_REGISTRIES.values())
    latest = commands.add_parser("check-latest")
    latest.add_argument("version")
    args = parser.parse_args()

    if args.command == "allow-prerelease":
        allow_prerelease(args.manifest, args.version)
        return 0

    if args.command == "check-bridge-python-lock":
        check_bridge_python_lock(args.lockfile.read_text())
        return 0

    if args.command == "version":
        print(source_version(args.sdk))
        return 0

    if args.command == "select":
        if args.manifest is None:
            selection = release_selection(args.sdk)
        else:
            manifest = json.loads(args.manifest.read_text())
            validate_manifest(manifest)
            selection = {"commit": manifest["commit"], "tags": manifest["tags"]}
        print(json.dumps(selection, indent=2))
        return 0

    if args.command == "plan":
        print(json.dumps(release_plan(args.tags), indent=2))
        return 0

    if args.command == "record":
        plan = release_plan(args.tags)
        manifest = release_manifest(args.directory, plan)
        check_release_assets(args.directory, plan["versions"])
        args.output.write_text(json.dumps(manifest, indent=2) + "\n")
        return 0

    if args.command == "verify-local":
        saved = json.loads(args.manifest.read_text())
        validate_manifest(saved)
        plan = release_plan(saved["tags"] if args.tags is None else args.tags)
        manifest = release_manifest(args.manifest.parent, plan)
        if manifest != saved:
            raise ValueError("Saved artifacts do not match this SDK selection, release version, commit, or manifest")
        check_release_assets(args.manifest.parent, plan["versions"])
        return 0

    if args.command == "check-latest":
        check_latest(args.version)
        return 0

    manifest = json.loads(args.manifest.read_text())
    if args.command == "missing":
        validate_manifest(manifest)
        for name, digest in manifest["files"][args.registry].items():
            with (args.manifest.parent / name).open("rb") as archive:
                if hashlib.file_digest(archive, "sha256").hexdigest() != digest:
                    raise ValueError(f"Prepared archive checksum mismatch for {name}")
        for name in missing_artifacts(manifest, args.registry):
            print(name)
        return 0

    attempts = 21 if args.wait else 1
    for attempt in range(attempts):
        receipt = verify_manifest(manifest)
        statuses = {registry["status"] for registry in receipt["registries"].values()}
        if statuses == {"verified"} or "digest-mismatch" in statuses:
            break
        if attempt + 1 < attempts:
            time.sleep(15)
    payload = json.dumps(receipt, indent=2) + "\n"
    args.receipt.write_text(payload)
    print(payload, end="")
    return int(any(registry["status"] != "verified" for registry in receipt["registries"].values()))


if __name__ == "__main__":
    raise SystemExit(main())
