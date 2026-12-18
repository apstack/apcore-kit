"""Byte limits for JSON streamed from stdin or read from a file."""

from __future__ import annotations

import re
import sys
from pathlib import Path
from typing import BinaryIO

from apcore_kit.cli.module_errors import InvalidCliInputError

DEFAULT_INPUT_LIMIT = 10 * 1024 * 1024
_MAX_LIMIT = (1 << 53) - 1
_READ_SIZE = 64 * 1024


def resolve_input_limit(large_input: bool, max_input_bytes: int | None, *, host_config: bool = True) -> int | None:
    if large_input:
        return None
    value = max_input_bytes
    if value is None and host_config:
        from apcore_kit.cli.config import ConfigResolver

        value = ConfigResolver().resolve("apcore-cli.stdin_buffer_limit", env_var="APCORE_CLI_STDIN_BUFFER_LIMIT")
    if value is None:
        return DEFAULT_INPUT_LIMIT
    if isinstance(value, str) and re.fullmatch(r"[0-9]{1,16}", value):
        value = int(value)
    if type(value) is not int or not 1 <= value <= _MAX_LIMIT:
        raise InvalidCliInputError("Input size limit must be a positive integer of at most 9007199254740991 bytes.")
    return value


def _too_large(label: str, limit: int) -> InvalidCliInputError:
    size = "10 MiB" if limit == DEFAULT_INPUT_LIMIT else f"{limit} byte"
    return InvalidCliInputError(f"{label} input exceeds the {size} limit. Use --large-input to override.")


def _read_bytes(stream: BinaryIO, label: str, limit: int | None) -> bytes:
    if limit is None:
        return stream.read()
    data = bytearray()
    while len(data) <= limit:
        chunk = stream.read(min(_READ_SIZE, limit + 1 - len(data)))
        if not chunk:
            return bytes(data)
        data.extend(chunk)
    raise _too_large(label, limit)


def read_input_text(path: str, label: str, limit: int | None) -> str:
    try:
        if path != "-":
            with Path(path).open("rb") as stream:
                return _read_bytes(stream, label, limit).decode("utf-8")
        stream = getattr(sys.stdin, "buffer", None)
        if stream is not None:
            return _read_bytes(stream, label, limit).decode("utf-8")
        # Embedders may supply a text-only stdin. Bound each read and count
        # encoded bytes so multibyte characters use the same limit.
        if limit is None:
            return sys.stdin.read()
        chunks: list[str] = []
        size = 0
        while size <= limit:
            chunk = sys.stdin.read(min(_READ_SIZE, limit + 1 - size))
            if not chunk:
                return "".join(chunks)
            chunks.append(chunk)
            size += len(chunk.encode("utf-8"))
        raise _too_large(label, limit)
    except (OSError, UnicodeError) as error:
        raise InvalidCliInputError(f"Could not read {label}: {error}.") from error
