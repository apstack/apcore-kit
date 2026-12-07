"""Registration checks shared by the OpenAPI protocol adapters."""

from __future__ import annotations

from collections.abc import Callable, Iterable
from inspect import signature
from typing import TYPE_CHECKING, Any, Pattern

if TYPE_CHECKING:
    from apcore_kit.toolkit.output.types import WriteResult


def illegal_segment(module_id: str, pattern: Pattern[str]) -> str | None:
    """Return the first illegal segment, including an empty segment."""
    return next((segment for segment in module_id.split(".") if not pattern.fullmatch(segment)), None)


def document_server_url(document: Any) -> str | None:
    """Read the first advertised server URL when it is absolute HTTP(S)."""
    servers = document.get("servers") if isinstance(document, dict) else None
    if not isinstance(servers, list) or not servers or not isinstance(servers[0], dict):
        return None
    url = servers[0].get("url")
    return url if isinstance(url, str) and url.startswith(("http://", "https://")) else None


def registry_ids(registry: Any) -> list[str]:
    """List visible and hidden IDs, propagating failures before any write."""
    listing = registry.list
    options = {"visibility": ["public", "hidden"]}
    try:
        parameters = signature(listing)
    except (TypeError, ValueError):  # e.g. a callable implemented in an extension
        return list(listing(**options))
    try:
        parameters.bind(**options)
    except TypeError:  # established legacy signatures without the visibility parameter
        return list(listing())
    return list(listing(**options))


def find_registry_collisions(module_ids: Iterable[str], existing_ids: Iterable[str]) -> list[str]:
    """Return all distinct conflicts in stable order before calling the writer."""
    return sorted(set(module_ids).intersection(existing_ids))


def collect_registration_failures(
    expected_ids: Iterable[str],
    write_results: Iterable[WriteResult],
    lookup: Callable[[str], object | None],
) -> list[tuple[str, str]]:
    """Verify writer outcomes against the registry in input order."""
    results_by_id = {result.module_id: result for result in write_results}
    failures = []
    for module_id in expected_ids:
        result = results_by_id.get(module_id)
        if result is not None and result.verified and lookup(module_id) is not None:
            continue
        reason = result.verification_error if result is not None else None
        failures.append((module_id, reason or "module not registered"))
    return failures
