"""Opt-in hosted download links for finalized A2A results."""

from __future__ import annotations

import re
import time
from collections.abc import Awaitable, Callable, Iterable
from copy import deepcopy
from dataclasses import dataclass
from typing import Any
from urllib.parse import urlsplit

from a2a.types import Part
from apcore import Executor, Identity, SchemaParseError
from apcore.builtin_steps import (
    BuiltinACLCheck,
    BuiltinApprovalGate,
    BuiltinCallChainGuard,
    BuiltinContextCreation,
    BuiltinExecute,
    BuiltinInputValidation,
    BuiltinMiddlewareAfter,
    BuiltinMiddlewareBefore,
    BuiltinModuleLookup,
    BuiltinOutputValidation,
    BuiltinReturnResult,
)
from apcore.registry.registry import GenerationHandle
from apcore.schema.hardening import validate_schema_dict
from pydantic import ValidationError

try:
    from apcore.artifacts import ArtifactRef
except ImportError:
    ArtifactRef = None  # type: ignore[assignment]

_OPAQUE_ID = re.compile(r"[A-Za-z0-9_-]{1,128}")
_HOST = re.compile(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:[.][a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*")
_MEDIA_TYPE = re.compile(r"[A-Za-z0-9][A-Za-z0-9!#$&^_.+-]*/[A-Za-z0-9][A-Za-z0-9!#$&^_.+-]*")
# Pilot support is limited to direct declarations. These schema applicators
# can place a second annotation on the same instance path.
_SCHEMA_APPLICATORS = frozenset(
    {
        "$ref", "$dynamicRef", "$recursiveRef", "allOf", "anyOf", "oneOf", "if", "then", "else",
        "dependentSchemas", "dependencies", "patternProperties",
    }
)
_REFERENCE_ASSERTIONS = frozenset({"x-artifact-ref", "x-media-types", "x-max-bytes"})
_REFERENCE_FIELDS = frozenset({"type", "title", "description"})
_GOVERNED_OUTPUT_STEPS = (
    (BuiltinContextCreation, "context_creation"),
    (BuiltinModuleLookup, "module_lookup"),
    (BuiltinACLCheck, "acl_check"),
    (BuiltinApprovalGate, "approval_gate"),
    (BuiltinExecute, "execute"),
    (BuiltinOutputValidation, "output_validation"),
    (BuiltinReturnResult, "return_result"),
)
_OTHER_CORE_STEPS = frozenset(
    {
        BuiltinCallChainGuard,
        BuiltinInputValidation,
        BuiltinMiddlewareBefore,
        BuiltinMiddlewareAfter,
    }
)


@dataclass(frozen=True, slots=True)
class HostedArtifact:
    """An authorized download issued by the host, with expiry in Unix seconds."""

    url: str
    filename: str
    media_type: str
    size_bytes: int
    expires_at: float


ArtifactResolver = Callable[[str, Identity], Awaitable[HostedArtifact | None]]


class ArtifactLinkPolicy:
    """Ask a trusted host resolver for A2A links without fetching any content."""

    def __init__(self, resolve: ArtifactResolver, allowed_hosts: Iterable[str], *, max_bytes: int = 8_388_608) -> None:
        if not callable(resolve):
            raise ValueError("Expected an artifact resolver")
        if isinstance(allowed_hosts, str):
            raise ValueError("Pass a collection of exact allowed hostnames")
        candidates = tuple(allowed_hosts)
        if not all(isinstance(host, str) for host in candidates):
            raise ValueError("Artifact links require exact allowed hostnames")
        hosts = frozenset(host.lower() for host in candidates)
        if not hosts or any(len(host) > 253 or not _HOST.fullmatch(host) for host in hosts):
            raise ValueError("Artifact links require exact allowed hostnames")
        if type(max_bytes) is not int or max_bytes <= 0:
            raise ValueError("Artifact link size limit must be a positive integer")
        self._resolve = resolve
        self._allowed_hosts = hosts
        self._max_bytes = max_bytes

    def _is_allowed(self, artifact: HostedArtifact) -> bool:
        return (
            type(artifact.size_bytes) is int
            and 0 <= artifact.size_bytes <= self._max_bytes
            and type(artifact.expires_at) in (int, float)
            and time.time() < artifact.expires_at < float("inf")
            and isinstance(artifact.filename, str)
            and 0 < len(artifact.filename) <= 200
            and artifact.filename.isprintable()
            and artifact.filename not in (".", "..")
            and "/" not in artifact.filename
            and chr(92) not in artifact.filename
            and isinstance(artifact.media_type, str)
            and len(artifact.media_type) <= 127
            and _MEDIA_TYPE.fullmatch(artifact.media_type) is not None
            and self._is_allowed_url(artifact.url)
        )

    def _is_allowed_url(self, url: str) -> bool:
        if not isinstance(url, str) or not 0 < len(url) <= 4096 or chr(92) in url:
            return False
        if not url.isascii() or any(not char.isprintable() or char.isspace() for char in url):
            return False
        try:
            parts = urlsplit(url)
            host = parts.hostname
        except ValueError:
            return False
        return (
            parts.scheme == "https"
            and host in self._allowed_hosts
            and parts.netloc.lower() in (host, f"{host}:443")
            and not parts.fragment
        )

    async def _resolve_parts(
        self,
        output: dict[str, Any],
        fields: tuple[tuple[str, dict[str, Any] | None], ...],
        identity: Identity,
        *,
        is_active: Callable[[], bool] | None = None,
    ) -> list[Part]:
        artifacts: list[HostedArtifact] = []
        resolved: dict[str, HostedArtifact | None] = {}
        for field, reference_schema in fields:
            if is_active is not None and not is_active():
                return []
            value = output.get(field)
            reference = None
            if reference_schema is not None:
                if ArtifactRef is None or not isinstance(value, dict):
                    continue
                try:
                    if not validate_schema_dict(value, reference_schema).valid:
                        continue
                    reference = ArtifactRef.model_validate(value)
                except (SchemaParseError, ValidationError):
                    continue
            artifact_id = reference.id if reference is not None else value
            if not isinstance(artifact_id, str) or not _OPAQUE_ID.fullmatch(artifact_id):
                continue
            if artifact_id not in resolved:
                try:
                    metadata = await self._resolve(artifact_id, identity)
                except Exception:
                    metadata = None  # Keep resolver errors and URLs out of diagnostics.
                resolved[artifact_id] = (
                    metadata if isinstance(metadata, HostedArtifact) and self._is_allowed(metadata) else None
                )
            metadata = resolved[artifact_id]
            if metadata is None:
                continue
            if reference is not None and (metadata.media_type, metadata.size_bytes) != (
                reference.media_type,
                reference.size_bytes,
            ):
                continue
            resolved[artifact_id] = None
            artifacts.append(metadata)

        return [
            Part(url=artifact.url, media_type=artifact.media_type, filename=artifact.filename)
            for artifact in artifacts
            if self._is_allowed(artifact)
        ]


def _link_fields(schema: Any) -> tuple[tuple[str, dict[str, Any] | None], ...]:
    if not isinstance(schema, dict) or schema.get("type") != "object":
        return ()
    if schema.get("x-sensitive") or not _SCHEMA_APPLICATORS.isdisjoint(schema):
        return ()
    properties = schema.get("properties")
    if not isinstance(properties, dict):
        return ()
    fields: list[tuple[str, dict[str, Any] | None]] = []
    for name, declaration in properties.items():
        if not isinstance(declaration, dict) or declaration.get("x-a2a-artifact") is not True:
            continue
        if declaration.get("x-sensitive") or not _SCHEMA_APPLICATORS.isdisjoint(declaration):
            continue
        if not _REFERENCE_ASSERTIONS.isdisjoint(declaration):
            if (
                ArtifactRef is not None
                and declaration.get("type") in (None, "object")
                and all(
                    key in _REFERENCE_FIELDS or (isinstance(key, str) and key.startswith("x-")) for key in declaration
                )
            ):
                fields.append((name, declaration))
        elif declaration.get("type") == "string":
            fields.append((name, None))
    return tuple(fields)


@dataclass(frozen=True, slots=True)
class _ArtifactDeclaration:
    registry: Any
    skill_id: str
    registration: Any
    schema: dict[str, Any]
    fields: tuple[tuple[str, dict[str, Any] | None], ...]
    identity: Identity
    generation: GenerationHandle | None = None

    def is_current(self) -> bool:
        try:
            if self.generation is not None:
                _, descriptor, handle = self.registry.resolve_slot_snapshot(self.skill_id)
                return handle == self.generation and descriptor.output_schema == self.schema
            resolved = self.registry._resolve_registration(self.skill_id, None)
            if resolved is not self.registration:
                return False
            descriptor = self.registry._describe_registration(self.skill_id, resolved, warn_deprecation=False)
            return descriptor.output_schema == self.schema
        except Exception:
            return False

    def validates_output(self, output: dict[str, Any]) -> bool:
        # Middleware may replace the output after Core's validation step.
        try:
            return validate_schema_dict(output, self.schema).valid
        except Exception:
            # Malformed or unresolvable declarations cannot authorize links.
            return False


def _artifact_declaration(
    registry: Any, executor: Any, skill_id: str, identity: Identity
) -> _ArtifactDeclaration | None:
    """Use a stable declaration from the registry the Core executor actually uses."""
    if not isinstance(identity.id, str) or not identity.id:
        return None
    if not isinstance(executor, Executor) or executor.registry is not registry:
        return None
    try:
        if getattr(executor.call_async_with_trace, "__func__", None) is not Executor.call_async_with_trace:
            return None
        generation = None
        registration = None
        if executor.is_governed:
            # A successful call through the unmodified governed executor has passed
            # both authorization phases and output validation before returning.
            if type(executor) is not Executor:
                return None
            module, descriptor, generation = registry.resolve_slot_snapshot(skill_id)
        else:
            steps = executor.current_strategy.steps
            if any(getattr(step.execute, "__func__", None) is not type(step).execute for step in steps):
                return None
            # The bridge's legacy execution path can use mutable custom steps.
            if (
                tuple((type(step), step.name) for step in steps if type(step) not in _OTHER_CORE_STEPS)
                != _GOVERNED_OUTPUT_STEPS
            ):
                return None
            registration = registry._resolve_registration(skill_id, None)
            if registration is None:
                return None
            module = registration.module
            descriptor = registry._describe_registration(skill_id, registration, warn_deprecation=False)
        if callable(getattr(module, "stream", None)):
            return None
        annotations = descriptor.annotations
        streaming = (
            annotations.get("streaming") if isinstance(annotations, dict) else getattr(annotations, "streaming", False)
        )
        schema = deepcopy(descriptor.output_schema)
        fields = _link_fields(schema)
        if streaming or not fields:
            return None
        return _ArtifactDeclaration(registry, skill_id, registration, schema, fields, deepcopy(identity), generation)
    except Exception:
        # Older Core or an unprovable declaration keeps ordinary output behavior.
        return None


def _validated_output(trace: Any, *, governed: bool = False) -> bool:
    """Require ordered governance and final validation in the last attempt."""
    if governed:
        return trace.strategy_name == "governed" and trace.success
    required = tuple(name for _, name in _GOVERNED_OUTPUT_STEPS)
    next_step = 0
    for step in trace.steps:
        if step.name == "context_creation":
            next_step = 0
        if (
            next_step < len(required)
            and step.name == required[next_step]
            and not step.skipped
            and not step.skip_reason
            and step.result.action == "continue"
            and step.result.explanation is None
        ):
            next_step += 1
    return trace.success and next_step == len(required)
