#!/usr/bin/env python3
"""Live smoke check for Agent Skills discovery assets.

Verifies the deployed site exposes the Agent Skills well-known index, archive
digest, archive root layout, raw skill entry points, and non-404 links on the
human /skills/ page.

Intended for the post-deploy job, with retries for Pages propagation:
    python3 scripts/smoke_agent_skills.py --base-url "$SITE_URL" --attempts 12 --delay 5
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import re
import sys
import tarfile
import time
from html.parser import HTMLParser
from pathlib import Path
from typing import Callable, Iterable
from urllib.error import HTTPError, URLError
from urllib.parse import urljoin, urlsplit
from urllib.request import Request, urlopen

DISCOVERY_SCHEMA = "https://schemas.agentskills.io/discovery/0.2.0/schema.json"
DIGEST_RE = re.compile(r"^sha256:[0-9a-f]{64}$")


class SmokeError(RuntimeError):
    """A smoke-check assertion failed."""


class _LinkParser(HTMLParser):
    """Collect links inside the Material content article, ignoring nav chrome."""

    def __init__(self) -> None:
        super().__init__()
        self.links: list[str] = []
        self._capture = False
        self._article_depth = 0

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attributes = dict(attrs)
        if not self._capture:
            classes = (attributes.get("class") or "").split()
            if tag == "article" and "md-content__inner" in classes:
                self._capture = True
                self._article_depth = 1
        elif tag == "article":
            self._article_depth += 1
        if self._capture:
            for name, value in attrs:
                if name in ("href", "src") and value:
                    self.links.append(value)

    def handle_endtag(self, tag: str) -> None:
        if self._capture and tag == "article":
            self._article_depth -= 1
            if self._article_depth <= 0:
                self._capture = False


def fetch(url: str, method: str = "GET", timeout: float = 30.0) -> tuple[int, dict[str, str], bytes]:
    request = Request(
        url,
        method=method,
        headers={"User-Agent": "apcore-kit-agent-skills-smoke/1", "Cache-Control": "no-cache"},
    )
    try:
        with urlopen(request, timeout=timeout) as response:
            headers = {key.lower(): value for key, value in response.headers.items()}
            return response.status, headers, response.read()
    except HTTPError as exc:
        raise SmokeError(f"{method} {url} returned HTTP {exc.code}") from exc
    except (URLError, TimeoutError, OSError) as exc:
        reason = getattr(exc, "reason", exc)
        raise SmokeError(f"{method} {url} failed: {reason}") from exc


def _require_status(url: str, fetch_fn: Callable[[str, str], tuple[int, dict[str, str], bytes]], method: str = "GET") -> tuple[int, dict[str, str], bytes]:
    status, headers, body = fetch_fn(url, method)
    if status != 200:
        raise SmokeError(f"{method} {url} returned HTTP {status}, expected 200")
    return status, headers, body


def validate_index(data: object, skill_name: str) -> dict:
    if not isinstance(data, dict):
        raise SmokeError("discovery index is not a JSON object")
    if data.get("$schema") != DISCOVERY_SCHEMA:
        raise SmokeError(f"index $schema is {data.get('$schema')!r}, expected {DISCOVERY_SCHEMA!r}")
    skills = data.get("skills")
    if not isinstance(skills, list) or not skills:
        raise SmokeError("index skills must be a non-empty list")
    entry = next(
        (item for item in skills if isinstance(item, dict) and item.get("name") == skill_name),
        None,
    )
    if entry is None:
        raise SmokeError(f"index does not contain skill {skill_name!r}")
    if entry.get("type") != "archive":
        raise SmokeError(f"skill {skill_name!r} type is {entry.get('type')!r}, expected 'archive'")
    for field in ("name", "description", "url", "digest"):
        value = entry.get(field)
        if not isinstance(value, str) or not value.strip():
            raise SmokeError(f"skill {skill_name!r} is missing {field}")
    if not DIGEST_RE.fullmatch(entry["digest"]):
        raise SmokeError(f"skill {skill_name!r} has invalid digest {entry['digest']!r}")
    return entry


def validate_archive(
    archive_bytes: bytes,
    expected_digest: str,
    skill_name: str,
) -> bytes:
    actual_digest = "sha256:" + hashlib.sha256(archive_bytes).hexdigest()
    if actual_digest != expected_digest:
        raise SmokeError(
            f"archive digest mismatch: index {expected_digest} != actual {actual_digest}"
        )
    try:
        archive = tarfile.open(fileobj=io.BytesIO(archive_bytes), mode="r:gz")
    except (tarfile.TarError, OSError, EOFError) as exc:
        raise SmokeError(f"archive is not a readable .tar.gz: {exc}") from exc
    with archive:
        names = archive.getnames()
        for name in names:
            if name.startswith("/") or ".." in Path(name).parts:
                raise SmokeError(f"archive contains unsafe member path {name!r}")
        if "SKILL.md" not in names:
            raise SmokeError("archive root does not contain SKILL.md")
        if "references/index.md" not in names:
            raise SmokeError("archive does not contain references/index.md")
        member = archive.getmember("SKILL.md")
        if not member.isfile():
            raise SmokeError("archive SKILL.md is not a regular file")
        data = archive.extractfile(member)
        if data is None:
            raise SmokeError("could not read archive SKILL.md")
        skill_md = data.read()
    text = skill_md.decode("utf-8", errors="replace")
    if not re.match(rf"^---\s*\n(?:.*\n)*?name:\s*{re.escape(skill_name)}\s*\n", text):
        raise SmokeError(f"archive SKILL.md frontmatter does not declare name: {skill_name}")
    return skill_md


def parse_page_links(html: str) -> list[str]:
    parser = _LinkParser()
    parser.feed(html)
    return parser.links


def check_same_origin_links(
    page_url: str,
    links: Iterable[str],
    fetch_fn: Callable[[str, str], tuple[int, dict[str, str], bytes]],
) -> None:
    page = urlsplit(page_url)
    seen: set[str] = set()
    for raw in links:
        if raw.startswith(("#", "mailto:", "javascript:", "data:")):
            continue
        target = urljoin(page_url, raw)
        parsed = urlsplit(target)
        if parsed.scheme not in ("http", "https"):
            continue
        if parsed.netloc != page.netloc or parsed.scheme != page.scheme:
            continue
        clean = target.split("#", 1)[0]
        if clean in seen:
            continue
        seen.add(clean)
        status, headers, _ = fetch_fn(clean, "GET")
        if status != 200:
            raise SmokeError(f"page link {clean} returned HTTP {status}")


def run_checks(base_url: str, skill_name: str = "apcore-kit", timeout: float = 30.0) -> None:
    base_url = base_url.rstrip("/") + "/"
    parsed_base = urlsplit(base_url)
    if (
        parsed_base.scheme == "http"
        and parsed_base.hostname not in ("localhost", "127.0.0.1", "::1")
    ):
        parsed_base = parsed_base._replace(scheme="https")
        base_url = parsed_base.geturl()
    base = urlsplit(base_url)
    if base.scheme not in ("http", "https") or not base.netloc:
        raise SmokeError(f"invalid base URL {base_url!r}")

    def fetch_fn(url: str, method: str = "GET") -> tuple[int, dict[str, str], bytes]:
        return fetch(url, method=method, timeout=timeout)

    page_url = urljoin(base_url, "skills/")
    _, page_headers, page_body = _require_status(page_url, fetch_fn, "GET")
    _require_status(page_url, fetch_fn, "HEAD")
    if "text/html" not in page_headers.get("content-type", "").lower():
        raise SmokeError(f"/skills/ content-type is {page_headers.get('content-type')!r}, expected text/html")
    check_same_origin_links(page_url, parse_page_links(page_body.decode("utf-8")), fetch_fn)

    index_url = urljoin(base_url, ".well-known/agent-skills/index.json")
    _, index_headers, index_body = _require_status(index_url, fetch_fn, "GET")
    _require_status(index_url, fetch_fn, "HEAD")
    if "application/json" not in index_headers.get("content-type", "").lower():
        raise SmokeError(
            f"index.json content-type is {index_headers.get('content-type')!r}, expected application/json"
        )
    try:
        index = json.loads(index_body)
    except json.JSONDecodeError as exc:
        raise SmokeError(f"index.json is not valid JSON: {exc}") from exc
    entry = validate_index(index, skill_name)

    archive_url = urljoin(index_url, entry["url"])
    _, archive_headers, archive_body = _require_status(archive_url, fetch_fn, "GET")
    _require_status(archive_url, fetch_fn, "HEAD")
    if "gzip" not in archive_headers.get("content-type", "").lower():
        raise SmokeError(
            f"archive content-type is {archive_headers.get('content-type')!r}, expected gzip"
        )
    validate_archive(archive_body, entry["digest"], skill_name)

    raw_paths = (
        f".well-known/agent-skills/{skill_name}/SKILL.md",
        f".well-known/agent-skills/{skill_name}/references/index.md",
        f"skills/{skill_name}/SKILL.md",
    )
    for path in raw_paths:
        url = urljoin(base_url, path)
        _, headers, _ = _require_status(url, fetch_fn, "GET")
        _require_status(url, fetch_fn, "HEAD")
        if path.endswith("SKILL.md"):
            content_type = headers.get("content-type", "").lower()
            if not ("text/markdown" in content_type or "text/plain" in content_type):
                raise SmokeError(
                    f"{url} content-type is {headers.get('content-type')!r}, expected text/markdown or text/plain"
                )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--base-url",
        default=os.environ.get("SITE_URL", "https://apcore-kit.apstack.org/"),
        help="deployed site base URL (default: SITE_URL or https://apcore-kit.apstack.org/)",
    )
    parser.add_argument("--skill-name", default="apcore-kit")
    parser.add_argument("--attempts", type=int, default=1)
    parser.add_argument("--delay", type=float, default=5.0)
    parser.add_argument("--timeout", type=float, default=30.0)
    args = parser.parse_args(argv)
    if args.attempts < 1:
        parser.error("--attempts must be >= 1")
    last_error: SmokeError | None = None
    for attempt in range(1, args.attempts + 1):
        try:
            run_checks(args.base_url, skill_name=args.skill_name, timeout=args.timeout)
            print(f"Agent Skills smoke check passed: {args.base_url}")
            return 0
        except SmokeError as exc:
            last_error = exc
            if attempt < args.attempts:
                print(
                    f"smoke check attempt {attempt}/{args.attempts} failed: {exc}; "
                    f"retrying in {args.delay:g}s",
                    file=sys.stderr,
                )
                time.sleep(args.delay)
    print(f"Agent Skills smoke check failed: {last_error}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
