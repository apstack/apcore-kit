#!/usr/bin/env python3
"""Guard the APCore Kit documentation architecture.

Checks:
- every path in scripts/legacy_pages.txt exists
- legacy pages are not listed in the MkDocs navigation primary pages
- current documentation pages do not link to legacy pages (relative or absolute site URLs)
- Agent Skill reference sources do not point at legacy pages
"""

from __future__ import annotations

import argparse
import posixpath
import re
import sys
from pathlib import Path
from urllib.parse import urlsplit

import yaml

SITE_PREFIX = "https://apcore-kit.apstack.org/"
LINK_RE = re.compile(r"(!?\[[^\]]*\]\()([^)\s]+)((?:\s+[^)]*)?\))")
FENCE_RE = re.compile(r"```.*?```", re.S)
INLINE_CODE_RE = re.compile(r"`+[^`]*`+")


class _MkDocsLoader(yaml.SafeLoader):
    """Tolerate MkDocs' !!python/name tags when reading mkdocs.yml."""


def _ignore_python_tag(loader, tag_suffix, node):
    return None


_MkDocsLoader.add_multi_constructor("tag:yaml.org,2002:python/", _ignore_python_tag)


def load_legacy(root: Path) -> set[str]:
    manifest = root / "scripts" / "legacy_pages.txt"
    if not manifest.is_file():
        raise ValueError("scripts/legacy_pages.txt does not exist")
    legacy: set[str] = set()
    for raw in manifest.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        path = Path(line)
        if not line.startswith("docs/") or not line.endswith(".md"):
            raise ValueError(f"legacy_pages.txt: invalid path {line!r}")
        rel = path.relative_to("docs").as_posix()
        if not (root / path).is_file():
            raise ValueError(f"legacy_pages.txt: missing file {line}")
        if rel in legacy:
            raise ValueError(f"legacy_pages.txt: duplicate path {line}")
        legacy.add(rel)
    return legacy


def collect_nav_pages(nav) -> list[str]:
    pages: list[str] = []
    if isinstance(nav, list):
        for item in nav:
            pages.extend(collect_nav_pages(item))
    elif isinstance(nav, dict):
        for value in nav.values():
            pages.extend(collect_nav_pages(value))
    elif isinstance(nav, str):
        value = nav.strip()
        if not value.startswith(("http://", "https://")) and value.endswith(".md"):
            pages.append(value)
    return pages


def doc_rel_from_url(target: str) -> list[str] | None:
    if not target.startswith(("http://", "https://")):
        return None
    parsed = urlsplit(target)
    if f"{parsed.scheme}://{parsed.netloc}/" != SITE_PREFIX:
        return None
    path = parsed.path.strip("/")
    if not path:
        return ["index.md"]
    return [f"{path}.md", f"{path}/index.md"]


def strip_code(text: str) -> str:
    text = FENCE_RE.sub("", text)
    return INLINE_CODE_RE.sub("", text)


def check_repo(root: Path) -> list[str]:
    root = root.resolve()
    errors: list[str] = []
    try:
        legacy = load_legacy(root)
    except ValueError as exc:
        return [str(exc)]
    docs = root / "docs"
    mkdocs_path = root / "mkdocs.yml"
    try:
        config = yaml.load(
            mkdocs_path.read_text(encoding="utf-8"), Loader=_MkDocsLoader
        ) or {}
    except (OSError, yaml.YAMLError) as exc:
        return [f"could not read mkdocs.yml: {exc}"]
    nav_pages = collect_nav_pages(config.get("nav", []))
    for page in nav_pages:
        if not (docs / page).is_file():
            errors.append(f"mkdocs.yml nav references missing page: {page}")
        if page in legacy:
            errors.append(f"legacy page must not be in main navigation: {page}")
    if "legacy/index.md" not in nav_pages:
        errors.append("legacy/index.md must be linked from main navigation")

    for path in sorted(docs.rglob("*.md")):
        rel = path.relative_to(docs).as_posix()
        if rel in legacy or rel == "legacy/index.md":
            continue
        text = strip_code(path.read_text(encoding="utf-8"))
        for match in LINK_RE.finditer(text):
            if match.group(1).startswith("!"):
                continue
            target = match.group(2)
            if target.startswith(("#", "mailto:")):
                continue
            if target.startswith(("http://", "https://")):
                candidates = doc_rel_from_url(target)
                if candidates is None:
                    continue
                if any(candidate in legacy for candidate in candidates):
                    errors.append(f"current doc {rel} links to legacy URL {target}")
                continue
            if target.startswith("/"):
                continue
            link_path = target.split("#", 1)[0]
            if not link_path:
                continue
            resolved = posixpath.normpath(
                posixpath.join(posixpath.dirname(rel), link_path)
            )
            if resolved in legacy:
                errors.append(f"current doc {rel} links to legacy page {resolved}")

    # Static LLM indexes and landing page links must not point at legacy pages either.
    extra_files = [docs / "llms.txt", *sorted(docs.glob("*/llms.txt")), docs / "index.html"]
    for path in extra_files:
        if not path.is_file():
            continue
        rel = path.relative_to(root).as_posix()
        raw = path.read_text(encoding="utf-8")
        if path.suffix == ".html":
            targets = re.findall(r'(?:href|src)="([^"]+)"', raw)
        else:
            targets = [match.group(2) for match in LINK_RE.finditer(strip_code(raw))]
        base = path.parent.relative_to(docs).as_posix()
        for target in targets:
            if target.startswith(("#", "mailto:")):
                continue
            if target.startswith(("http://", "https://")):
                candidates = doc_rel_from_url(target)
                if candidates and any(candidate in legacy for candidate in candidates):
                    errors.append(f"{rel} links to legacy URL {target}")
                continue
            if target.startswith("/"):
                continue
            link_path = target.split("#", 1)[0].split("?", 1)[0]
            if not link_path:
                continue
            resolved = posixpath.normpath(posixpath.join(base, link_path))
            candidates = [resolved]
            if link_path.endswith("/") or path.suffix == ".html":
                candidates.extend([f"{resolved}.md", f"{resolved}/index.md"])
            if any(candidate in legacy for candidate in candidates):
                errors.append(f"{rel} links to legacy page {resolved}")

    skill_manifest = root / "skills" / "apcore-kit" / "skill.yaml"
    if skill_manifest.is_file():
        try:
            manifest_data = yaml.safe_load(skill_manifest.read_text(encoding="utf-8")) or {}
        except yaml.YAMLError as exc:
            errors.append(f"could not parse {skill_manifest.relative_to(root)}: {exc}")
        else:
            for index, reference in enumerate(manifest_data.get("references", []), 1):
                source = reference.get("source") if isinstance(reference, dict) else None
                if isinstance(source, str) and source.startswith("docs/"):
                    rel = source[len("docs/") :]
                    if rel in legacy:
                        errors.append(
                            f"skill.yaml reference #{index} points at legacy page {source}"
                        )
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parent.parent,
        help="repository root (default: parent of scripts/)",
    )
    args = parser.parse_args(argv)
    errors = check_repo(args.root)
    if errors:
        for error in errors:
            print(f"error: {error}", file=sys.stderr)
        return 1
    print("documentation architecture is current")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
