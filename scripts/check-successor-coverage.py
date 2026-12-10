#!/usr/bin/env python3
"""Report which Kit conformance fixtures each SDK test suite drives.

The migration ledger requires every fixture copied into ``apcore-kit`` to be
proven from its new home. This script keeps the matrix visible: for each JSON
fixture and the canonical YAML binding document it lists the Python,
TypeScript, and Rust test files that reference the fixture file name.

A reference is a claim that the suite loads the fixture. Drivers that iterate
``test_cases`` exercise every case by construction; a suite that never names the
fixture cannot be asserting it. The script is diagnostic by default and exits
non-zero with ``--check`` when a fixture has no driver in a required language.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
CONFORMANCE = ROOT / "conformance"
SUITES = {
    "python": (ROOT / "python" / "tests", (".py",)),
    "typescript": (ROOT / "typescript" / "tests", (".ts",)),
    "rust": (ROOT / "rust" / "tests", (".rs",)),
}


def fixture_files() -> list[pathlib.Path]:
    files = [p for p in CONFORMANCE.rglob("*.json")]
    files.extend(CONFORMANCE.rglob("binding_yaml_canonical.yaml"))
    # Ignore per-case auxiliary documents nested under a visibility corpus.
    return sorted(
        p
        for p in files
        if not any(part == "apcli-visibility" for part in p.parts)
        and not any(part == "snake-case-kwargs" for part in p.parts)
    )


def read_suite(path: pathlib.Path, suffixes: tuple[str, ...]) -> dict[str, str]:
    texts: dict[str, str] = {}
    for file in path.rglob("*"):
        if file.is_file() and file.suffix in suffixes:
            try:
                texts[str(file.relative_to(ROOT))] = file.read_text(errors="ignore")
            except OSError:
                continue
    return texts


def case_count(path: pathlib.Path) -> str:
    if path.suffix != ".json":
        return "yaml"
    try:
        document = json.loads(path.read_text())
    except (OSError, json.JSONDecodeError):
        return "?"
    for key in ("test_cases", "cases"):
        cases = document.get(key) if isinstance(document, dict) else None
        if isinstance(cases, list):
            return str(len(cases))
    return "0"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--check",
        action="store_true",
        help="exit non-zero when a fixture has no driver in a required language",
    )
    parser.add_argument(
        "--language",
        action="append",
        choices=sorted(SUITES),
        help="restrict the check to one language (repeatable)",
    )
    args = parser.parse_args()
    languages = args.language or sorted(SUITES)
    suite_texts = {name: read_suite(*SUITES[name]) for name in languages}

    missing: list[str] = []
    print("| Fixture | Cases | " + " | ".join(languages) + " |")
    print("|---|---:|" + "|".join("---" for _ in languages) + "|")
    for fixture in fixture_files():
        name = fixture.name
        cells = []
        for language in languages:
            hits = [path for path, text in suite_texts[language].items() if name in text]
            if hits:
                cells.append(", ".join(sorted(hits)[:2]) + (" …" if len(hits) > 2 else ""))
            else:
                cells.append("**missing**")
                missing.append(f"{language}: {fixture.relative_to(ROOT)}")
        print(f"| `{fixture.relative_to(ROOT)}` | {case_count(fixture)} | " + " | ".join(cells) + " |")

    if missing:
        print(f"\n{len(missing)} fixture/language pair(s) without a driver:", file=sys.stderr)
        for item in missing:
            print(f"  - {item}", file=sys.stderr)
        if args.check:
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
