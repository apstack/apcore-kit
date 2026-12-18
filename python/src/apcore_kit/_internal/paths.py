"""Symlink-aware physical path resolution."""

from __future__ import annotations

import os
import re

_MAX_SYMLINKS = 64
_WIN_SPLIT = re.compile(r"[\\/]+")


def _split(value: str) -> list[str]:
    separator = _WIN_SPLIT if os.name == "nt" else re.compile(r"/+")
    return [part for part in separator.split(value) if part]


def resolve_physical_path(value: str | os.PathLike[str]) -> str:
    """Resolve *value* physically, applying parent segments after symlinks.

    Matches POSIX realpath traversal semantics on Windows too, where the OS
    may otherwise collapse ``..`` lexically before following a symlink.
    """
    raw = os.fspath(value)
    if not os.path.isabs(raw):
        raw = os.path.join(os.getcwd(), raw)
    if os.name == "nt":
        drive, rest = os.path.splitdrive(raw)
        root = drive + os.sep if rest.startswith(("/", "\\")) else drive
        pending = _split(rest)
    else:
        root = os.sep
        pending = _split(raw)
    resolved: list[str] = []
    symlinks = 0
    while pending:
        part = pending.pop(0)
        if part in ("", "."):
            continue
        if part == "..":
            if resolved:
                resolved.pop()
            continue
        resolved.append(part)
        candidate = root + os.sep.join(resolved)
        if not os.path.islink(candidate):
            continue
        symlinks += 1
        if symlinks > _MAX_SYMLINKS:
            raise OSError(f"Too many symbolic links while resolving {value}")
        target = os.readlink(candidate)
        resolved.pop()
        if os.path.isabs(target):
            resolved = []
            if os.name == "nt":
                drive, rest = os.path.splitdrive(target)
                root = drive + os.sep if rest.startswith(("/", "\\")) else drive
                pending = _split(rest) + pending
            else:
                root = os.sep
                pending = _split(target) + pending
        else:
            pending = _split(target) + pending
    return root + os.sep.join(resolved)
