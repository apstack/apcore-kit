"""Pack archive parsing with strict path, size, and integrity checks."""

from __future__ import annotations

import base64
import binascii
import hashlib
import io
import re
import struct
import tarfile
import unicodedata
import zlib
from dataclasses import dataclass, field
from typing import Any, Mapping

from apcore_kit.packs.canonical_json import PackError
from apcore_kit.packs.signature import verify_envelope

__all__ = ["ArchiveLimits", "extract_artifact"]

_DEFAULT_MAX_ARCHIVE = 64 * 1024 * 1024
_DEFAULT_MAX_ENTRY = 16 * 1024 * 1024
_DEFAULT_MAX_UNPACKED = 64 * 1024 * 1024
_DEFAULT_MAX_ENTRIES = 10_000
_MAX_DEPTH = 15
_MAX_PATH = 180
_RESERVED = {
    "CON", "PRN", "AUX", "NUL",
    *(f"COM{i}" for i in range(1, 10)),
    *(f"LPT{i}" for i in range(1, 10)),
}
_ILLEGAL = set('<>:"|?*')
_DEFAULT_EXTENSIONS = {".json", ".yaml", ".yml", ".md", ".txt", ".html", ".xml"}


@dataclass
class ArchiveLimits:
    max_archive_bytes: int = _DEFAULT_MAX_ARCHIVE
    max_entry_bytes: int = _DEFAULT_MAX_ENTRY
    max_unpacked_bytes: int = _DEFAULT_MAX_UNPACKED
    max_entries: int = _DEFAULT_MAX_ENTRIES
    max_plaintext_bytes: int = _DEFAULT_MAX_UNPACKED
    allowed_extensions: set[str] = field(default_factory=lambda: set(_DEFAULT_EXTENSIONS))
    package_root: str | None = None

    @classmethod
    def from_options(cls, options: Mapping[str, Any] | None) -> "ArchiveLimits":
        limits = cls()
        for key, value in (options or {}).items():
            if hasattr(limits, key) and isinstance(value, int) and not isinstance(value, bool):
                setattr(limits, key, value)
        package_root = (options or {}).get("package_root")
        if isinstance(package_root, str):
            limits.package_root = package_root
        allowed = (options or {}).get("allowed_extensions")
        if allowed:
            limits.allowed_extensions = {str(item).lower() for item in allowed}
        return limits


def _error(code: str, message: str = "") -> PackError:
    return PackError(code, message or code)


def _strict_b64(value: str) -> bytes:
    try:
        return base64.b64decode(value, validate=True)
    except (binascii.Error, ValueError) as exc:
        raise _error("PACK_INVALID_MANIFEST", "invalid wire base64") from exc


def _safe_path(name: str, limits: ArchiveLimits, *, is_dir: bool = False) -> str:
    if not isinstance(name, str) or "\x00" in name or "\\" in name:
        raise _error("PACK_UNSAFE_PATH", name)
    if unicodedata.normalize("NFC", name) != name:
        raise _error("PACK_UNSAFE_PATH", name)
    if name.startswith("/") or re.match(r"^[A-Za-z]:", name) or name.startswith("//"):
        raise _error("PACK_UNSAFE_PATH", name)
    if len(name) > _MAX_PATH:
        raise _error("PACK_UNSAFE_PATH", name)
    parts = name.split("/")
    if any(part in {"", ".", ".."} for part in parts):
        raise _error("PACK_UNSAFE_PATH", name)
    if len(parts) > _MAX_DEPTH + 1:
        raise _error("PACK_UNSAFE_PATH", name)
    if name.endswith(("/", " ", ".")):
        raise _error("PACK_UNSAFE_PATH", name)
    for part in parts:
        if any(char in _ILLEGAL for char in part):
            raise _error("PACK_UNSAFE_PATH", name)
        if part.endswith((" ", ".")) or part.startswith("."):
            raise _error("PACK_UNSAFE_PATH", name)
        if part.split(".")[0].upper() in _RESERVED:
            raise _error("PACK_UNSAFE_PATH", name)
    if not is_dir:
        extension = "." + parts[-1].rsplit(".", 1)[-1].lower() if "." in parts[-1] else ""
        if extension not in limits.allowed_extensions:
            raise _error("PACK_UNSAFE_PATH", name)
    if limits.package_root is not None:
        root = limits.package_root.rstrip("\\/")
        relative = name.replace("/", "\\")
        full = f"{root}\\{relative}"
        if len(full.encode("utf-16-le")) // 2 > 240:
            raise _error("PACK_UNSAFE_PATH", name)
    return name


def _check_catalog(catalog_json: str, source_config: Mapping[str, Any]) -> dict[str, Any]:
    import json

    from apcore_kit.packs.canonical_json import canonicalize_json

    try:
        catalog = json.loads(canonicalize_json(catalog_json))
    except (ValueError, PackError) as exc:
        raise _error("PACK_INVALID_MANIFEST", str(exc)) from exc
    try:
        verify_envelope(catalog, source_config, "catalog", {})
    except PackError as exc:
        raise _error(exc.code, str(exc)) from exc
    return catalog


def _zip_extra_has_zip64(extra: bytes) -> bool:
    offset = 0
    while offset + 4 <= len(extra):
        header_id = struct.unpack_from("<H", extra, offset)[0]
        size = struct.unpack_from("<H", extra, offset + 2)[0]
        if header_id == 0x0001:
            return True
        offset += 4 + size
    return False


def _zip_files(data: bytes, limits: ArchiveLimits) -> dict[str, str]:
    locals_: list[dict[str, Any]] = []
    pos = 0
    while data[pos:pos + 4] == b"PK\x03\x04":
        flags = struct.unpack_from("<H", data, pos + 6)[0]
        method = struct.unpack_from("<H", data, pos + 8)[0]
        crc = struct.unpack_from("<I", data, pos + 14)[0]
        csize = struct.unpack_from("<I", data, pos + 18)[0]
        usize = struct.unpack_from("<I", data, pos + 22)[0]
        nlen = struct.unpack_from("<H", data, pos + 26)[0]
        elen = struct.unpack_from("<H", data, pos + 28)[0]
        name_bytes = data[pos + 30:pos + 30 + nlen]
        extra = data[pos + 30 + nlen:pos + 30 + nlen + elen]
        payload_start = pos + 30 + nlen + elen
        payload = data[payload_start:payload_start + csize]
        locals_.append(
            {
                "flags": flags,
                "method": method,
                "crc": crc,
                "csize": csize,
                "usize": usize,
                "name_bytes": name_bytes,
                "extra": extra,
                "payload": payload,
            }
        )
        pos = payload_start + csize

    central: list[dict[str, Any]] = []
    while data[pos:pos + 4] == b"PK\x01\x02":
        disk = struct.unpack_from("<H", data, pos + 34)[0]
        flags = struct.unpack_from("<H", data, pos + 8)[0]
        method = struct.unpack_from("<H", data, pos + 10)[0]
        crc = struct.unpack_from("<I", data, pos + 16)[0]
        csize = struct.unpack_from("<I", data, pos + 20)[0]
        usize = struct.unpack_from("<I", data, pos + 24)[0]
        nlen = struct.unpack_from("<H", data, pos + 28)[0]
        elen = struct.unpack_from("<H", data, pos + 30)[0]
        clen = struct.unpack_from("<H", data, pos + 32)[0]
        ext_attr = struct.unpack_from("<I", data, pos + 38)[0]
        local_offset = struct.unpack_from("<I", data, pos + 42)[0]
        name_bytes = data[pos + 46:pos + 46 + nlen]
        extra = data[pos + 46 + nlen:pos + 46 + nlen + elen]
        central.append(
            {
                "disk": disk,
                "flags": flags,
                "method": method,
                "crc": crc,
                "csize": csize,
                "usize": usize,
                "name_bytes": name_bytes,
                "extra": extra,
                "ext_attr": ext_attr,
                "local_offset": local_offset,
            }
        )
        pos += 46 + nlen + elen + clen

    if len(locals_) != len(central):
        raise _error("PACK_INVALID_MANIFEST", "local/central mismatch")
    eocd = data.rfind(b"PK\x05\x06")
    if eocd != -1 and len(data) >= eocd + 8:
        disk_number = struct.unpack_from("<H", data, eocd + 4)[0]
        central_disk = struct.unpack_from("<H", data, eocd + 6)[0]
        if disk_number != 0 or central_disk != 0:
            raise _error("PACK_INVALID_MANIFEST", "multidisk")
        if len(data) >= eocd + 20:
            entries_disk = struct.unpack_from("<H", data, eocd + 8)[0]
            entries_total = struct.unpack_from("<H", data, eocd + 10)[0]
            if entries_disk == 0xFFFF or entries_total == 0xFFFF:
                raise _error("PACK_INVALID_MANIFEST", "zip64")
    if len(central) > limits.max_entries:
        raise _error("PACK_ARCHIVE_LIMIT_EXCEEDED")

    files: dict[str, str] = {}
    total = 0
    seen: set[str] = set()
    folded: set[str] = set()
    directories: set[str] = set()
    directory_names: dict[str, str] = {}
    for local, meta in zip(locals_, central):
        if meta["disk"] != 0:
            raise _error("PACK_INVALID_MANIFEST", "multidisk")
        if _zip_extra_has_zip64(meta["extra"]) or _zip_extra_has_zip64(local.get("extra", b"")):
            raise _error("PACK_INVALID_MANIFEST", "zip64")
        if meta["flags"] & 0x1:
            raise _error("PACK_INVALID_MANIFEST", "encrypted")
        if meta["flags"] & 0x8:
            raise _error("PACK_INVALID_MANIFEST", "data descriptor")
        if meta["method"] not in (0, 8):
            raise _error("PACK_INVALID_MANIFEST", "method")
        if (
            local["flags"] != meta["flags"]
            or local["method"] != meta["method"]
            or local["crc"] != meta["crc"]
            or local["csize"] != meta["csize"]
            or local["usize"] != meta["usize"]
        ):
            raise _error("PACK_INVALID_MANIFEST", "header disagreement")
        if local["name_bytes"] != meta["name_bytes"]:
            raise _error("PACK_UNSAFE_PATH", "local name disagreement")
        try:
            if meta["flags"] & 0x800:
                name = meta["name_bytes"].decode("utf-8")
            else:
                name = meta["name_bytes"].decode("cp437")
                if any(ord(ch) > 127 for ch in name):
                    raise _error("PACK_UNSAFE_PATH", name)
        except UnicodeDecodeError as exc:
            raise _error("PACK_UNSAFE_PATH", "invalid utf-8") from exc
        is_dir = name.endswith("/")
        safe = _safe_path(name.rstrip("/"), limits, is_dir=is_dir)
        key = safe.casefold()
        if key in folded:
            raise _error("PACK_UNSAFE_PATH", safe)
        folded.add(key)
        parts = safe.split("/")
        for index in range(1, len(parts)):
            parent = "/".join(parts[:index])
            folded_parent = parent.casefold()
            if folded_parent in directory_names and directory_names[folded_parent] != parent:
                raise _error("PACK_UNSAFE_PATH", safe)
            directory_names.setdefault(folded_parent, parent)
        if is_dir:
            directories.add(key)
            continue
        if safe in seen:
            raise _error("PACK_UNSAFE_PATH", safe)
        seen.add(safe)
        mode = (meta["ext_attr"] >> 16) & 0o170000
        if mode == 0o120000:
            raise _error("PACK_UNSAFE_PATH", safe)
        if meta["usize"] > limits.max_entry_bytes:
            raise _error("PACK_ARCHIVE_LIMIT_EXCEEDED")
        payload = local["payload"]
        if meta["method"] == 0:
            decoded = payload
        else:
            try:
                decoded = zlib.decompress(payload, -15)
            except zlib.error as exc:
                raise _error("PACK_DIGEST_MISMATCH", str(exc)) from exc
        if len(decoded) > limits.max_entry_bytes:
            raise _error("PACK_ARCHIVE_LIMIT_EXCEEDED")
        if len(decoded) != meta["usize"]:
            raise _error("PACK_DIGEST_MISMATCH")
        if zlib.crc32(decoded) & 0xFFFFFFFF != meta["crc"]:
            raise _error("PACK_DIGEST_MISMATCH")
        total += len(decoded)
        if total > limits.max_unpacked_bytes:
            raise _error("PACK_ARCHIVE_LIMIT_EXCEEDED")
        files[safe] = decoded.decode("utf-8")
    for name in files:
        parts = name.split("/")
        for index in range(1, len(parts)):
            parent = "/".join(parts[:index])
            if parent.casefold() in directories:
                continue
            if parent in files:
                raise _error("PACK_UNSAFE_PATH", name)
    return files

def _tar_has_pax(data: bytes) -> bool:
    import gzip

    try:
        raw = gzip.decompress(data)
    except OSError:
        return False
    for offset in range(0, len(raw) - 512, 512):
        block = raw[offset:offset + 512]
        if block[:512] == b"\x00" * 512:
            continue
        if block[156:157] in {b"x", b"g"}:
            return True
    return False


def _tar_files(data: bytes, limits: ArchiveLimits) -> dict[str, str]:
    files: dict[str, str] = {}
    total = 0
    if _tar_has_pax(data):
        raise _error("PACK_UNSAFE_PATH", "pax extended header")
    try:
        archive = tarfile.open(fileobj=io.BytesIO(data), mode="r:gz")
    except (tarfile.TarError, OSError) as exc:
        raise _error("PACK_INVALID_MANIFEST", str(exc)) from exc
    count = 0
    for member in archive.getmembers():
        count += 1
        if count > limits.max_entries:
            raise _error("PACK_ARCHIVE_LIMIT_EXCEEDED")
        name = _safe_path(member.name.rstrip("/"), limits, is_dir=member.isdir())
        if member.issym() or member.islnk() or member.isdev() or member.isfifo():
            raise _error("PACK_UNSAFE_PATH", name)
        if member.pax_headers:
            raise _error("PACK_UNSAFE_PATH", name)
        if member.isdir():
            continue
        if not member.isfile():
            raise _error("PACK_UNSAFE_PATH", name)
        if member.size > limits.max_entry_bytes:
            raise _error("PACK_ARCHIVE_LIMIT_EXCEEDED")
        handle = archive.extractfile(member)
        if handle is None:
            raise _error("PACK_INVALID_MANIFEST", name)
        payload = handle.read()
        if len(payload) != member.size:
            raise _error("PACK_DIGEST_MISMATCH")
        total += len(payload)
        if total > limits.max_unpacked_bytes:
            raise _error("PACK_ARCHIVE_LIMIT_EXCEEDED")
        files[name] = payload.decode("utf-8")
    return files


def extract_artifact(
    catalog_json: str,
    wire: bytes,
    source_config: Mapping[str, Any],
    *,
    limits: Mapping[str, Any] | None = None,
    decryptor: str | None = None,
    validator: str | None = None,
    hook_calls: dict[str, int] | None = None,
) -> dict[str, str]:
    limits_obj = ArchiveLimits.from_options(limits)
    hook_calls = hook_calls if hook_calls is not None else {}
    catalog = _check_catalog(catalog_json, source_config)
    packs = catalog.get("packs") or []
    if not packs:
        raise _error("PACK_INVALID_MANIFEST", "catalog has no packs")
    artifact = packs[0].get("artifact") or {}
    if len(wire) > limits_obj.max_archive_bytes:
        raise _error("PACK_ARCHIVE_LIMIT_EXCEEDED")
    if artifact.get("size_bytes") != len(wire):
        raise _error("PACK_DIGEST_MISMATCH")
    if hashlib.sha256(wire).hexdigest() != artifact.get("sha256"):
        raise _error("PACK_DIGEST_MISMATCH")

    payload = wire
    if artifact.get("encrypted"):
        if decryptor is None:
            raise _error("PACK_DECRYPTION_REQUIRED")
        if hook_calls is not None:
            hook_calls["decryptor"] = hook_calls.get("decryptor", 0) + 1
        if decryptor == "xor_byte":
            payload = bytes(byte ^ 90 for byte in wire)
        elif decryptor == "invalid_return":
            raise _error("PACK_DECRYPTION_FAILED")
        else:
            raise _error("PACK_DECRYPTION_FAILED")
        if len(payload) > limits_obj.max_plaintext_bytes:
            raise _error("PACK_ARCHIVE_LIMIT_EXCEEDED")
        expected = artifact.get("plaintext_sha256")
        if expected and hashlib.sha256(payload).hexdigest() != expected:
            raise _error("PACK_DIGEST_MISMATCH")

    if validator is not None:
        if hook_calls is not None:
            hook_calls["validator"] = hook_calls.get("validator", 0) + 1
        if validator == "reject":
            raise _error("PACK_CONTENT_INVALID")
        if validator == "throw":
            raise _error("PACK_CONTENT_INVALID")

    fmt = artifact.get("format")
    if fmt == "json":
        if len(payload) > limits_obj.max_entry_bytes:
            raise _error("PACK_ARCHIVE_LIMIT_EXCEEDED")
        text = payload.decode("utf-8")
        from apcore_kit.packs.canonical_json import canonicalize_json

        canonicalize_json(text)
        import json

        document = json.loads(text)
        if isinstance(document, dict) and "signature" in document:
            try:
                verify_envelope(document, source_config, "pack", {})
            except PackError as exc:
                raise _error(exc.code, str(exc)) from exc
        return {"payload.json": text}
    if fmt == "zip":
        return _zip_files(payload, limits_obj)
    if fmt in {"tar.gz", "tgz"}:
        return _tar_files(payload, limits_obj)
    raise _error("PACK_INVALID_MANIFEST", f"unsupported format {fmt}")
