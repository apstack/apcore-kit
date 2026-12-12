"""MCPServerFactory: create and configure MCP Server with tools from apcore Registry."""

from __future__ import annotations

import asyncio
import base64
import json
import logging
import math
from contextlib import nullcontext
from copy import deepcopy
from decimal import Decimal, DecimalException
from typing import Any
from urllib.parse import parse_qs, unquote, urlsplit

import anyio
import jsonschema  # type: ignore[import-untyped]  # MCP supplies jsonschema without its optional typing stubs.
from apcore import CancelToken, Identity, ModuleError, SchemaParseError
from apcore import Registry as CoreRegistry
from apcore.schema.hardening import validate_schema_dict
from mcp import types as mcp_types
from mcp.server.context import CallNext, HandlerResult, ServerRequestContext
from mcp.server.lowlevel import NotificationOptions, Server
from mcp.server.lowlevel.helper_types import ReadResourceContents
from mcp.server.models import InitializationOptions
from mcp.shared.exceptions import MCPError
from pydantic import ValidationError
from referencing import Registry, Resource
from referencing.jsonschema import DRAFT7, DRAFT201909, DRAFT202012

import apcore_kit.mcp.markdown as _markdown
from apcore_kit.mcp.adapters.annotations import AnnotationMapper
from apcore_kit.mcp.artifacts import ARTIFACT_URI_PREFIX, MCPArtifactStore
from apcore_kit.mcp.auth.middleware import _REQUEST_IDENTITY_KEY, auth_identity_var
from apcore_kit.mcp.multi_round import MultiRound, MultiRoundComplete
from apcore_kit.mcp.server._audit import request_idempotency_key
from apcore_kit.mcp.server._request_context import bind_request_context, request_context
from apcore_kit.mcp.server.approval_bridge import ApprovalBridge, _approval_response_log, _protect_sdk_approval_logs
from apcore_kit.mcp.server.async_task_bridge import RESERVED_PREFIX, AsyncTaskBridge
from apcore_kit.mcp.server.router import (
    ExecutionRouter,
    _descriptor_version_hint,
    _matches_registered_version,
    _request_version_hint,
)
from apcore_kit.mcp.server.transport import _protocol_source_var, _scoped_sse_request, transport_session_var

try:
    from apcore.artifacts import ArtifactRef
except ImportError:
    ArtifactRef = None  # type: ignore[assignment]

logger = logging.getLogger(__name__)


_NO_APPROVAL_CREDENTIAL = object()


def _require_fresh_request(ctx: ServerRequestContext, params: mcp_types.InputResponseRequestParams) -> None:
    if ctx.protocol_version == mcp_types.LATEST_PROTOCOL_VERSION and (
        params.request_state is not None or params.input_responses is not None
    ):
        raise MCPError(code=mcp_types.INVALID_PARAMS, message="Input continuations are unavailable for this method")


_AI_INTENT_KEYS = ("x-when-to-use", "x-when-not-to-use", "x-common-mistakes", "x-workflow-hints")
_ARTIFACT_REFERENCE_ASSERTIONS = frozenset({"x-artifact-ref", "x-media-types", "x-max-bytes"})
_ARTIFACT_REFERENCE_FIELDS = frozenset({"type", "title", "description"})
_ARTIFACT_ROOT_APPLICATORS = frozenset(
    {
        "$ref",
        "$dynamicRef",
        "$recursiveRef",
        "allOf",
        "anyOf",
        "oneOf",
        "if",
        "then",
        "else",
        "dependentSchemas",
        "dependencies",
        "patternProperties",
    }
)

# apstack/apcore-mcp#15: the three read-only `system.*` namespaces.
# `system.control.*` is deliberately excluded -- it performs writes and stays
# a Tool. Classification is by module_id prefix ONLY (no adapter-level
# toggle), so it can never drift from what the registry actually holds.
_READONLY_SYSTEM_PREFIXES = ("system.health.", "system.usage.", "system.manifest.")

# The URI scheme this factory reads read-only system.* modules under.
_SYSTEM_RESOURCE_SCHEME = "apcore"

# Summary/full read-only modules -> one static Resource each, keyed by the
# apcore module_id they proxy. `system.usage.summary` additionally accepts an
# optional `?period=` query parameter on read (not advertised as a template
# parameter -- it is a plain optional query string, matching the module's own
# optional `period` input).
_SYSTEM_STATIC_RESOURCE_IDS = (
    "system.health.summary",
    "system.usage.summary",
    "system.manifest.full",
)

# Per-module read-only modules -> one ResourceTemplate each, parameterized by
# `{module_id}` as a URI path segment. `system.usage.module` additionally
# accepts an optional `?period=` query parameter on read.
_SYSTEM_TEMPLATE_RESOURCE_IDS = (
    "system.health.module",
    "system.usage.module",
    "system.manifest.module",
)

# apstack/apcore-mcp#15's URI-convention table declares
# `system.usage.module`'s template as `apcore://system.usage.module/{module_id}{?period}`
# (RFC 6570 form-style query expansion) -- the only one of the three templates
# with an optional query parameter. Cross-checked against apcore-mcp-typescript's
# `systemResourceUriTemplate()`, which appends the same `{?period}` suffix.
_SYSTEM_TEMPLATE_QUERY_SUFFIX = {"system.usage.module": "{?period}"}


# The read-only management modules this adapter actually projects as
# resources. Membership in this set -- not a bare prefix match -- is what
# removes a module from `tools/list`; see `is_readonly_system_module`.
_SYSTEM_RESOURCE_IDS = frozenset(_SYSTEM_STATIC_RESOURCE_IDS + _SYSTEM_TEMPLATE_RESOURCE_IDS)


def is_readonly_system_module(module_id: str) -> bool:
    """Return True when *module_id* is projected as an MCP resource, not a tool.

    Per apstack/apcore-mcp#15, `system.health.*`, `system.usage.*` and
    `system.manifest.*` are read-only and MUST be projected as MCP resources
    rather than tools. `system.control.*` performs writes and is unaffected --
    it is not matched here and keeps its normal Tool projection.

    Matches the six canonical ids exactly rather than the three prefixes. The
    two agree for every registry `register_sys_modules` produces, and differ
    only for a read-only `system.*` id this adapter has no resource for --
    a seventh module added by a future apcore, or one a host registered
    through `register_internal` itself. A prefix match would drop such a
    module from `tools/list` while `register_resource_handlers` (which builds
    from these same canonical ids) gave it no resource either, so it would
    vanish from both discovery surfaces at once. Keeping it a tool is the
    safer failure: visible and callable, merely classified as a tool until
    this adapter learns its resource shape. Discovery is all that is at stake
    -- `tools/call` dispatches by id and never consulted this list.
    """
    return module_id in _SYSTEM_RESOURCE_IDS


# apstack/apcore-mcp#16 Phase A -- the `org.apstack/management`
# initialize-time extension capability, and the stable order its `surfaces`
# array is emitted in.
_MANAGEMENT_EXTENSION_KEY = "org.apstack/management"
_MANAGEMENT_SURFACE_ORDER = ("health", "usage", "manifest", "control")
_APPROVAL_PREFLIGHT_EXTENSION_KEY = "org.apstack/approval-preflight"
# apcore's PROTOCOL_SPEC version as of this file's last sync (PROTOCOL_SPEC.md
# header, apcore repo, 2026-08-31: "Version: 1.30.0"). apcore does not export
# this as a runtime constant (`apcore.__version__` is the *package* version,
# a different number), so it must be updated here by hand when the spec the
# management-extension contract (§6.6.5) lives in bumps.
_PROTOCOL_SPEC_VERSION = "1.30.0"


def _request_identity() -> Identity | None:
    ctx = request_context.get()
    scope = getattr(ctx.request, "scope", None) if ctx is not None else None
    if isinstance(scope, dict) and _REQUEST_IDENTITY_KEY in scope:
        identity = scope[_REQUEST_IDENTITY_KEY]
        if isinstance(identity, Identity):
            return identity
        if not _scoped_sse_request.get():
            return None
    if _scoped_sse_request.get():
        raise RuntimeError("Missing authenticated request identity for the scoped SSE session")
    return auth_identity_var.get()


def _supports_structured_output() -> bool:
    """Use the SDK's authenticated transport negotiation, never caller metadata."""
    context = request_context.get()
    return context is not None and context.protocol_version >= "2025-06-18"


def _reject_non_finite_json_constant(value: str) -> None:
    raise ValueError("Non-finite numbers are not JSON values")


def _parse_finite_json_float(value: str) -> float:
    number = float(value)
    if not math.isfinite(number):
        raise ValueError("Non-finite numbers are not JSON values")
    try:
        exact = Decimal(value) == Decimal(repr(number))
    except DecimalException:
        exact = False
    if not exact:
        raise ValueError("JSON number cannot be represented without rounding")
    return number


def _select_output_validator(schema: dict[str, Any]) -> Any:
    validator = jsonschema.validators.validator_for(
        schema, default=jsonschema.Draft202012Validator if "$schema" not in schema else None
    )
    supported = (jsonschema.Draft7Validator, jsonschema.Draft201909Validator, jsonschema.Draft202012Validator)
    if validator not in supported:
        raise ValueError("Unsupported output schema dialect")
    return validator


def _validate_local_schema_references(schema: dict[str, Any]) -> None:
    """Check references and one supported draft over genuine schema positions."""
    validator = _select_output_validator(schema)
    specification = {
        jsonschema.Draft7Validator: DRAFT7,
        jsonschema.Draft201909Validator: DRAFT201909,
        jsonschema.Draft202012Validator: DRAFT202012,
    }[validator]
    root = Resource.from_contents(schema, default_specification=specification)
    resolver = Registry().resolver_with_root(root)
    pending = [(root, resolver)]
    seen: set[int] = set()
    while pending:
        resource, context = pending.pop()
        if id(resource.contents) in seen:
            continue
        seen.add(id(resource.contents))
        if isinstance(resource.contents, dict):
            if "$schema" in resource.contents and _select_output_validator(resource.contents) is not validator:
                raise ValueError("Mixed output schema dialects are unsupported")
            for keyword in ("$ref", "$dynamicRef", "$recursiveRef"):
                reference = resource.contents.get(keyword)
                if keyword in validator.VALIDATORS and isinstance(reference, str):
                    resolved = context.lookup(reference)
                    target = Resource.from_contents(resolved.contents, default_specification=specification)
                    pending.append((target, resolved.resolver))
        for child in resource.subresources():
            pending.append((child, context.in_subresource(child)))


def _build_call_result(
    content: list[mcp_types.TextContent],
    is_error: bool,
    output_schema: dict[str, Any] | None,
    *,
    approval: dict[str, str] | None = None,
    audit_metadata: dict[str, Any] | None = None,
) -> mcp_types.CallToolResult:
    """Project only the router's already-redacted JSON text as structured data."""
    apcore_metadata = dict(audit_metadata or {})
    if is_error and approval:
        apcore_metadata["approval"] = approval
    metadata = {"apcore": apcore_metadata} if apcore_metadata else None
    structured: dict[str, Any] | None = None
    if not is_error and _supports_structured_output():
        try:
            candidate = (
                json.loads(
                    content[0].text,
                    parse_constant=_reject_non_finite_json_constant,
                    parse_float=_parse_finite_json_float,
                )
                if content
                else None
            )
        except (ValueError, TypeError, RecursionError):
            candidate = None
        if isinstance(candidate, dict):
            structured = candidate
        if output_schema is not None:
            try:
                if structured is None:
                    raise ValueError("Structured object output is required")
                validator = _select_output_validator(output_schema)
                validator.check_schema(output_schema)
                _validate_local_schema_references(output_schema)
                # An explicit registry resolves local resources without fetching URLs.
                validator(output_schema, registry=Registry()).validate(structured)
            except Exception:
                # Validation messages can quote output values, including secrets.
                return mcp_types.CallToolResult(
                    content=[
                        mcp_types.TextContent(
                            type="text", text="Output does not match the advertised output schema after redaction"
                        )
                    ],
                    isError=True,
                    _meta=metadata,
                )
    return mcp_types.CallToolResult(content=[*content], structuredContent=structured, isError=is_error, _meta=metadata)


class MCPServerFactory:
    """Creates and configures MCP Server instances from apcore Registry."""

    def __init__(
        self,
        *,
        strict: bool = True,
        rich_description: bool = False,
        artifact_store: MCPArtifactStore | None = None,
        multi_round: MultiRound | None = None,
    ) -> None:
        self._artifact_store = artifact_store
        self._multi_round = multi_round
        # When ``rich_description`` is True, MCP Tool descriptions are
        # rendered as apcore-toolkit Markdown (title, description,
        # behavior table, schemas, examples) instead of the plain
        # one-line description. LLMs select tools primarily from this
        # field — Markdown packs more decision-relevant signal per
        # token. Requires apcore-toolkit (install via the
        # ``[markdown]`` extra); falls back to plain text + WARN log
        # when toolkit is unavailable.
        self._rich_description = rich_description
        # One-shot flag so we only log a single "toolkit missing" WARN
        # per factory instance instead of one per descriptor (matches
        # the TS factory's `_warnedToolkitMissing` guard).
        self._warned_toolkit_missing = False
        self._annotation_mapper = AnnotationMapper()
        from apcore_kit.mcp.adapters.errors import ErrorMapper

        self._error_mapper = ErrorMapper()

    @staticmethod
    async def prepare() -> bool:
        """Cross-SDK parity no-op for ``MCPServerFactory.prepare()``.

        TypeScript's factory uses this to prime the apcore-toolkit Markdown
        renderer (the toolkit's import has measurable startup cost in Node).
        Python imports apcore-toolkit lazily inside the rendering path, so
        no priming is required. Exposed as an awaitable no-op so cross-SDK
        application code can call ``await MCPServerFactory.prepare()`` at
        startup without a language-specific branch. See
        ``docs/features/mcp-server-factory.md`` §"Py/Rust no-op for parity".
        """
        return False

    def create_server(self, name: str = "apcore-mcp", version: str = "0.1.0") -> Server:
        """Create a new MCP low-level Server instance.

        Args:
            name: Server name for identification. Must be non-empty and at most
                255 characters (spec: cross-SDK parity with TS/Rust).
            version: Server version string. Note: the MCP SDK's ``Server``
                constructor only accepts ``name``; ``version`` is surfaced to
                clients through :meth:`build_init_options` / ``InitializationOptions``.

        Returns:
            A configured Server. Handlers are NOT registered yet.

        Raises:
            ValueError: If ``name`` is empty or exceeds 255 characters.
        """
        # [D10-002] Validate name per spec: non-empty, max 255 chars.
        if not name or len(name) > 255:
            raise ValueError(f"Server name must be non-empty and at most 255 chars, got {len(name)} chars")
        return Server(name, version=version)

    def build_tool(
        self,
        descriptor: Any,
        *,
        registry: Any | None = None,
        strict: bool | None = None,
    ) -> mcp_types.Tool:
        """Build an MCP Tool from a ModuleDescriptor.

        Mapping:
        - descriptor.module_id -> Tool.name
        - descriptor.description -> Tool.description
        - descriptor.input_schema -> independent MCP Tool.inputSchema copy
        - AnnotationMapper -> ToolAnnotations hints and requires_approval metadata
        - descriptor.annotations.streaming -> streaming metadata

        Args:
            descriptor: ModuleDescriptor with module_id, description,
                        input_schema, and annotations attributes.
            registry: Retained for source compatibility; strict exports are not used.
            strict: Retained for source compatibility; runtime schema semantics win.

        Returns:
            An MCP Tool object ready for registration.
        """
        # Reject reserved-prefix ids so user modules cannot shadow async meta-tools.
        if getattr(descriptor, "module_id", "").startswith(RESERVED_PREFIX):
            raise ValueError(f"Module id {descriptor.module_id!r} uses reserved prefix {RESERVED_PREFIX!r}")

        # MCP uses the runtime's input contract. OpenAI strict export makes
        # optional properties required/nullable and cannot be used here.
        # Retain strict/registry parameters for source compatibility only.
        source_schema = descriptor.input_schema
        if source_schema is not None and not isinstance(source_schema, dict):
            raise ValueError("MCP input schema must be an object")
        input_schema = deepcopy(source_schema) or {"properties": {}}
        root_type = input_schema.get("type", "object")
        valid_types = {"object", "array", "string", "number", "integer", "boolean", "null"}
        object_union = (
            isinstance(root_type, list)
            and "object" in root_type
            and all(isinstance(member, str) and member in valid_types for member in root_type)
            and len(set(root_type)) == len(root_type)
        )
        if root_type != "object" and not object_union:
            raise ValueError("MCP input schema must allow an object root")
        input_schema["type"] = "object"

        tool_annotations = mcp_types.ToolAnnotations(
            **self._annotation_mapper.to_mcp_annotations(descriptor.annotations),
        )

        # Build optional _meta with requires_approval and streaming hints
        meta: dict[str, object] | None = None
        if self._annotation_mapper.has_requires_approval(descriptor.annotations):
            meta = {"requiresApproval": True}
        # apcore 0.32.0 exports streaming in _meta; read the source annotation
        # directly, as the TypeScript and Rust factories do.
        if getattr(descriptor.annotations, "streaming", False):
            if meta is None:
                meta = {}
            meta["streaming"] = True

        # Resolve display overlay fields (§5.13)
        metadata = getattr(descriptor, "metadata", None) or {}
        display = metadata.get("display") or {}
        mcp_display = display.get("mcp") or {}

        tool_name: str = mcp_display.get("alias") or descriptor.module_id
        # Display-overlay ``mcp.description`` is a hard override the
        # operator typed by hand — it always wins, even when
        # ``rich_description=True`` is enabled. Otherwise, when rich
        # descriptions are on, the LLM-facing description is rendered
        # via apcore-toolkit's ``format_module``.
        if mcp_display.get("description"):
            description = mcp_display["description"]
        elif self._rich_description and _markdown.is_available():
            # render_module_markdown never raises; it returns None when the
            # toolkit is unavailable or could not produce a string. [A-D-MD-3]
            description = _markdown.render_module_markdown(descriptor) or descriptor.description
        else:
            if self._rich_description and not _markdown.is_available() and not self._warned_toolkit_missing:
                self._warned_toolkit_missing = True
                logger.warning(
                    "rich_description: Toolkit Markdown renderer is unavailable. Falling back to plain descriptions."
                )
            description = descriptor.description

        # Append guidance if present (AI usage hints)
        guidance: str | None = mcp_display.get("guidance")
        if guidance:
            description = f"{description}\n\nGuidance: {guidance}"

        # Append legacy x- AI intent metadata for backward compatibility
        intent_parts = []
        for key in _AI_INTENT_KEYS:
            val = metadata.get(key)
            if val:
                label = key.replace("x-", "").replace("-", " ").title()
                intent_parts.append(f"{label}: {val}")
        if intent_parts:
            description += "\n\n" + "\n".join(intent_parts)

        return mcp_types.Tool(
            name=tool_name,
            description=description,
            inputSchema=input_schema,
            outputSchema=(
                deepcopy(descriptor.output_schema)
                if isinstance(getattr(descriptor, "output_schema", None), dict)
                and descriptor.output_schema.get("type") == "object"
                and not AsyncTaskBridge.is_async_module(descriptor)
                else None
            ),
            annotations=tool_annotations,
            _meta=meta,
        )

    def build_tools(
        self,
        registry: Any,
        tags: list[str] | None = None,
        prefix: str | None = None,
        *,
        strict: bool | None = None,
        discovery_sources: dict[int, str] | None = None,
    ) -> list[mcp_types.Tool]:
        """Build Tool objects for all modules in a Registry.

        Uses registry.list(tags=tags, prefix=prefix) to discover module IDs,
        then registry.get_definition() to obtain each descriptor. Modules
        whose definition is None are skipped. Errors during build_tool are
        logged as warnings and the module is skipped.

        [apstack/apcore-mcp#15] Read-only `system.*` modules
        (`system.health.*`, `system.usage.*`, `system.manifest.*`) are
        skipped here -- they are projected as MCP resources instead, by
        :meth:`register_resource_handlers`. `system.control.*` is unaffected
        and still becomes a Tool.

        Args:
            registry: An apcore Registry (or compatible stub) with list()
                      and get_definition() methods.
            tags: Optional tag filter passed to registry.list().
            prefix: Optional prefix filter passed to registry.list().

        Returns:
            List of successfully built MCP Tool objects.
        """
        tools: list[mcp_types.Tool] = []
        for module_id in registry.list(tags=tags, prefix=prefix):
            if is_readonly_system_module(module_id):
                continue
            descriptor = registry.get_definition(module_id)
            if descriptor is None:
                logger.warning("Skipped module %s: no definition found", module_id)
                continue
            try:
                # Advertise the same registration used when an unhinted
                # request takes the module's configured version default.
                version_hint = _descriptor_version_hint(descriptor)
                if isinstance(registry, CoreRegistry) and version_hint is not None:
                    selected = registry.get_definition(module_id, version_hint)
                    if selected is not None and _matches_registered_version(
                        registry, module_id, version_hint, selected.version,
                    ):
                        descriptor = selected
                # Keep compatibility arguments while preserving the runtime schema.
                tool = self.build_tool(descriptor, registry=registry, strict=strict)
                if discovery_sources is not None:
                    discovery_sources[id(tool)] = module_id
                tools.append(tool)
            except ValueError as e:
                # Reserved-prefix violations are hard config errors — re-raise so
                # misconfiguration is visible at startup rather than silently
                # producing a missing tool.
                if "reserved prefix" in str(e).lower():
                    raise
                logger.warning("Failed to build tool for %s: %s", module_id, e)
                continue
            except Exception as e:
                logger.warning("Failed to build tool for %s: %s", module_id, e)
                continue
        return tools

    def _bind_requested_version(
        self,
        router: ExecutionRouter,
        published: mcp_types.Tool,
        extra: dict[str, Any],
        *,
        async_enabled: bool,
    ) -> str | None:
        try:
            selection = router._select_wire_version(published.name, extra)
        except ModuleError as error:
            return self._error_mapper.to_mcp_error(error)["message"]
        if selection is None:
            return None
        selected, default, can_pin = selection
        mismatch = f"Requested version {selected.version} does not match the advertised tool contract."
        try:
            selected_tool = self.build_tool(selected)
        except ValueError:
            return mismatch
        fields = {"input_schema", "annotations", "meta"}
        if _supports_structured_output():
            fields.add("output_schema")
        published_contract = json.dumps(published.model_dump(mode="json", include=fields), sort_keys=True)
        selected_contract = json.dumps(selected_tool.model_dump(mode="json", include=fields), sort_keys=True)
        if selected_tool.name != published.name or published_contract != selected_contract:
            return mismatch
        if not can_pin:
            return "This Core version cannot confirm the requested tool registration."
        if async_enabled:
            default_async = AsyncTaskBridge.is_async_module(default)
            if default_async != AsyncTaskBridge.is_async_module(selected):
                return mismatch
            if default_async:
                return "Version hints are unavailable for background tool execution."
        extra["version_hint"] = selected.version
        extra["_mcp_wire_version"] = True
        return None

    def register_handlers(
        self,
        server: Server,
        tools: list[mcp_types.Tool],
        router: Any,
        *,
        async_bridge: AsyncTaskBridge | None = None,
        approval_bridge: ApprovalBridge | None = None,
        descriptor_lookup: Any = None,
        discovery_sources: dict[int, str] | None = None,
    ) -> None:
        """Register list_tools and call_tool handlers on the Server.

        The call_tool handler extracts the progress token from the MCP
        request context (if present) and passes it to the router via
        the ``extra`` dict so that the router can stream chunks as
        ``notifications/progress`` messages.

        Args:
            server: The MCP Server to register handlers on.
            tools: Tool objects exposed by list_tools; each call reads their
                current output schemas to keep discovery and validation aligned.
            router: A router with an async handle_call(name, arguments, extra)
                    method that returns (content_list, is_error, trace_id).
            async_bridge: Optional :class:`AsyncTaskBridge`. When present,
                four ``__apcore_task_*`` meta-tools are appended to ``tools``
                and async-hinted modules are routed through the bridge.
            approval_bridge: Optional :class:`ApprovalBridge`. When present,
                ``__apcore_approval_check`` meta-tool is appended to ``tools``
                and approval poll calls are routed through the bridge.
            descriptor_lookup: Optional callable ``(module_id) -> descriptor``
                used by the handler to detect async-hinted modules and feed
                the bridge's submit meta-tool.
        """
        # Meta-tools are surfaced alongside regular tools so MCP clients can
        # discover the submit/status/cancel/list API via list_tools.
        combined_tools: list[mcp_types.Tool] = list(tools)
        if bind_request_context not in server.middleware:
            server.middleware.append(bind_request_context)
        if async_bridge is not None:
            combined_tools.extend(async_bridge.build_meta_tools())
        if approval_bridge is not None:
            combined_tools.extend(approval_bridge.build_meta_tools())
            _protect_sdk_approval_logs(server)

        regular_tool_ids = {id(tool) for tool in tools}
        captured_sources = discovery_sources or {}
        caller_aware = isinstance(router, ExecutionRouter) and router.supports_capability_discovery
        async_enabled = async_bridge is not None and descriptor_lookup is not None

        def visible_tool(tool: mcp_types.Tool, identity: Identity | None) -> mcp_types.Tool | None:
            if not caller_aware or id(tool) not in regular_tool_ids:
                return tool
            module_id = captured_sources.get(id(tool), tool.name)
            descriptor = router.callable_descriptor(module_id, identity, tool_default=True)
            if descriptor is None:
                return None
            try:
                live_tool = self.build_tool(descriptor)
            except ValueError:
                return None
            return live_tool if live_tool.name == tool.name else None

        def published_tool(name: str) -> mcp_types.Tool | None:
            return next((tool for tool in reversed(combined_tools) if tool.name == name), None)

        def bind_preview_version(module_id: str, extra: dict[str, Any], identity: Identity | None) -> bool:
            if not isinstance(router, ExecutionRouter):
                return True
            published = published_tool(module_id)
            if published is not None and id(published) in regular_tool_ids:
                live_tool = visible_tool(published, identity)
                if live_tool is not None:
                    return self._bind_requested_version(
                        router, live_tool, extra, async_enabled=async_enabled,
                    ) is None

            # An undiscoverable target must not disclose whether a hinted
            # version exists. Preserve the unhinted Core preflight response.
            if caller_aware and router.callable_descriptor(module_id, identity, tool_default=True) is None:
                return _request_version_hint(extra) is None

            # A visible canonical ID may be missing from the published list
            # due to a server-side prefix or tag filter.
            try:
                selection = router._select_wire_version(module_id, extra)
            except ModuleError:
                return False
            if selection is not None:
                selected, _, can_pin = selection
                if not can_pin:
                    return False
                extra["version_hint"] = selected.version
                extra["_mcp_wire_version"] = True
            return True

        async def handle_list_tools(
            ctx: ServerRequestContext, params: mcp_types.PaginatedRequestParams
        ) -> mcp_types.ListToolsResult:
            identity = _request_identity()
            listed = [live for tool in combined_tools if (live := visible_tool(tool, identity)) is not None]
            if not _supports_structured_output():
                listed = [tool.model_copy(update={"output_schema": None}) for tool in listed]
            return mcp_types.ListToolsResult(tools=listed)

        server.add_request_handler("tools/list", mcp_types.PaginatedRequestParams, handle_list_tools)

        # The MCP SDK's schema cache is shared across request identities. Core
        # validates on dispatch, and any prevalidation here uses a live tool
        # descriptor scoped to this caller.
        async def handle_call_tool(
            ctx: ServerRequestContext, params: mcp_types.CallToolRequestParams,
        ) -> mcp_types.CallToolResult | mcp_types.InputRequiredResult:
            if self._multi_round is None:
                _require_fresh_request(ctx, params)
            name, arguments = params.name, params.arguments or {}
            nested_arguments = (
                arguments.get("arguments") if name in {"__apcore_task_submit", "__apcore_module_preview"} else None
            )
            if "_approval_token" in arguments or (
                isinstance(nested_arguments, dict) and "_approval_token" in nested_arguments
            ):
                message = mcp_types.TextContent(type="text", text="Send the approval credential in MCP request metadata.")
                return _build_call_result([message], True, None)
            meta = dict(ctx.meta or {})
            progress_token = meta.get("progress_token", meta.get("progressToken"))

            # Always pass session for elicitation support
            extra: dict[str, Any] = {"session": ctx.session}

            approval_token = meta.pop("approvalId", _NO_APPROVAL_CREDENTIAL)
            if meta:
                extra["_meta"] = meta

            # Bridge authenticated identity from ASGI middleware
            identity = _request_identity()
            if identity is not None:
                extra["identity"] = identity

            if progress_token is not None:

                async def send_notification(notification: dict[str, Any]) -> None:
                    await ctx.session.report_progress(
                        progress=notification["params"]["progress"],
                        total=notification["params"].get("total"),
                        message=notification["params"].get("message"),
                    )

                extra["send_notification"] = send_notification
                extra["progress_token"] = progress_token

            published = published_tool(name)
            regular_tool = published is not None and id(published) in regular_tool_ids
            canonical_name = captured_sources.get(id(published), name)
            if published is not None:
                published = visible_tool(published, identity)
            if self._multi_round is not None:
                visible = regular_tool and published is not None
                version = _request_version_hint(extra)
                if visible and caller_aware and name in self._multi_round.tools:
                    descriptor = router.callable_descriptor(
                        canonical_name, identity, version_hint=version, tool_default=version is None,
                    )
                    visible = descriptor is not None
                    if descriptor is not None:
                        version = descriptor.version
                step = await self._multi_round._step(
                    ctx, params, name=name, server=server, arguments=arguments, identity=identity, visible=visible,
                    target=(canonical_name, version),
                )
                if isinstance(step, mcp_types.InputRequiredResult):
                    return step
                if isinstance(step, MultiRoundComplete) and step.arguments is not None:
                    arguments = step.arguments
                    if "_approval_token" in arguments:
                        raise MCPError(code=mcp_types.INVALID_PARAMS, message="Send the approval credential in MCP request metadata")
            if published is not None:
                try:
                    jsonschema.validate(instance=arguments, schema=published.input_schema)
                except jsonschema.ValidationError as error:
                    message = mcp_types.TextContent(type="text", text=f"Input validation error: {error.message}")
                    return _build_call_result([message], True, None)
            if published is not None and regular_tool and isinstance(router, ExecutionRouter):
                error = self._bind_requested_version(
                    router,
                    published,
                    extra,
                    async_enabled=async_enabled,
                )
                if error is not None:
                    return _build_call_result([mcp_types.TextContent(type="text", text=error)], True, None)

            async_meta_tool = async_bridge is not None and async_bridge.is_meta_tool(name)
            approval_meta_tool = approval_bridge is not None and approval_bridge.is_meta_tool(name)
            background_tool = (
                not async_meta_tool
                and not approval_meta_tool
                and async_bridge is not None
                and descriptor_lookup is not None
                and async_bridge.is_async_module(descriptor_lookup(name))
            )
            response_log = _approval_response_log(ctx.request)
            can_deliver_approval = ctx.request is None or (
                _protocol_source_var.get() != "session" and response_log is not None
            )
            scoped_approval = (
                approval_bridge is not None
                and regular_tool
                and can_deliver_approval
                and not background_tool
                and isinstance(router, ExecutionRouter)
            )
            credential_error = None
            if approval_token is not _NO_APPROVAL_CREDENTIAL:
                if not scoped_approval:
                    credential_error = "Scoped approval is unavailable for this call."
                elif not isinstance(approval_token, str) or not 0 < len(approval_token) <= 256:
                    credential_error = "Invalid approval credential."
                else:
                    extra["_mcp_approval_token"] = approval_token
            if credential_error is not None:
                return _build_call_result([mcp_types.TextContent(type="text", text=credential_error)], True, None)

            pending_approval = None
            # Meta-tool route: handled entirely by the async bridge.
            if async_bridge is not None and async_meta_tool:
                module_id = arguments.get("module_id") if arguments else None
                if (
                    name == "__apcore_module_preview"
                    and isinstance(module_id, str)
                    and module_id
                    and not module_id.startswith(RESERVED_PREFIX)
                    and not bind_preview_version(module_id, extra, identity)
                ):
                    error = json.dumps({
                        "error": "PREVIEW_UNAVAILABLE",
                        "message": "The requested module version cannot be previewed.",
                    })
                    return _build_call_result([mcp_types.TextContent(type="text", text=error)], True, None)
                content, is_error, _trace_id = await async_bridge.handle_meta_tool(
                    name,
                    arguments or {},
                    resolve_descriptor=descriptor_lookup,
                    router_extra=extra,
                )
            # Approval meta-tool route: handled by the approval bridge.
            elif approval_bridge is not None and approval_meta_tool:
                content, is_error, _trace_id = await approval_bridge.handle_meta_tool(
                    name, arguments or {}, identity=identity,
                )
            # Async-hint route: submit to AsyncTaskManager, return task envelope.
            elif async_bridge is not None and background_tool:
                from apcore import Context
                from apcore.trace_context import TraceContext, TraceParent

                trace_parent: TraceParent | None = None
                meta_in = extra.get("_meta") if isinstance(extra.get("_meta"), dict) else None
                if meta_in is not None:
                    raw_tp = meta_in.get("traceparent")
                    if isinstance(raw_tp, str):
                        trace_parent = TraceContext.extract({"traceparent": raw_tp})
                submit_ctx = Context.create(
                    data={}, identity=identity, trace_parent=trace_parent,
                    idempotency_key=request_idempotency_key(meta_in),
                )
                try:
                    # [TM-4] Forward the active transport session id so the
                    # bridge can record this task under that session. The
                    # transport sets ``transport_session_var`` in
                    # ``_scoped_session``; on disconnect, the same id is
                    # passed to ``bridge.cancel_session_tasks`` for mass
                    # cancellation. ``None`` is fine — the bridge skips
                    # session indexing when no key is supplied.
                    envelope = await async_bridge.submit(
                        name,
                        arguments or {},
                        submit_ctx,
                        progress_token=extra.get("progress_token"),
                        send_notification=extra.get("send_notification"),
                        session_key=transport_session_var.get(),
                    )
                    import json as _json

                    content = [{"type": "text", "text": _json.dumps(envelope)}]
                    is_error = False
                except Exception as exc:
                    logger.error("async submit failed for %s: %s", name, exc)
                    info = self._error_mapper.to_mcp_error(exc)
                    content = [{"type": "text", "text": info["message"]}]
                    is_error = True
            else:
                # The SDK cancels the request coroutine for its own session and
                # JSON-RPC request ID. Signal the linked APCore invocation
                # before letting that cancellation interrupt its cleanup.
                token = CancelToken()
                extra["_transport_cancel_token"] = token
                extra["call_id"] = f"mcp:{id(ctx.session)}:{ctx.request_id!r}"
                capture = approval_bridge.delivery(name) if scoped_approval and approval_bridge else nullcontext()
                with capture as delivery:
                    call = asyncio.create_task(router.handle_call(name, arguments or {}, extra=extra))
                    try:
                        content, is_error, _trace_id = await asyncio.shield(call)
                    except asyncio.CancelledError:
                        token.cancel()
                        call.cancel()
                        with anyio.CancelScope(shield=True):
                            await asyncio.gather(call, return_exceptions=True)
                        raise
                if delivery is not None:
                    pending_approval = delivery.metadata
                    if pending_approval is not None and response_log is not None:
                        response_log.carries_credential = True

            # A direct CallToolResult preserves error status and text metadata.
            text_contents: list[mcp_types.TextContent] = []
            for item in content:
                if item.get("type") != "text":
                    continue
                item_meta = item.get("_meta")
                if isinstance(item_meta, dict) and item_meta:
                    text_contents.append(mcp_types.TextContent(type="text", text=item["text"], _meta=item_meta))
                else:
                    text_contents.append(mcp_types.TextContent(type="text", text=item["text"]))
            output_schema = published.output_schema if published is not None else None
            if output_schema is not None and "_mcp_live_output_schema" in extra:
                schema = extra["_mcp_live_output_schema"]
                output_schema = schema if isinstance(schema, dict) and schema.get("type") == "object" else None
            result = _build_call_result(
                text_contents, is_error, output_schema, approval=pending_approval,
                audit_metadata=extra.get("_mcp_audit_metadata"),
            )
            if regular_tool and not background_tool:
                self._attach_artifact_links(result, output_schema, identity)
            return result

        server.add_request_handler("tools/call", mcp_types.CallToolRequestParams, handle_call_tool)

    def register_resource_handlers(
        self,
        server: Server,
        registry: Any,
        router: Any | None = None,
    ) -> None:
        """Register list_resources/list_resource_templates/read_resource handlers.

        Two independent sources feed the resource surface:

        - Modules with a non-null ``documentation`` field are exposed as
          ``docs://{module_id}`` resources (unchanged behaviour).
        - [apstack/apcore-mcp#15] Read-only ``system.*`` modules
          (``system.health.*``, ``system.usage.*``, ``system.manifest.*``)
          are exposed under the ``apcore://`` scheme: the three
          summary/full modules as static resources, the three per-module
          ones as resource *templates* parameterized by ``{module_id}``.
          Only module ids the registry actually holds get a resource --
          classification is by module_id prefix alone (see
          :func:`is_readonly_system_module`); there is no separate
          enable/disable toggle for this. Reading any ``apcore://system.*``
          URI dispatches through ``router.handle_call`` -- never directly
          against the registry/module -- so ACL and audit are never
          bypassed for a call made via resources/read instead of
          tools/call.

        Args:
            server: The MCP Server to register handlers on.
            registry: An apcore Registry with list() and get_definition() methods.
            router: An :class:`~apcore_kit.mcp.server.router.ExecutionRouter` (or
                compatible stub) with an async ``handle_call(module_id,
                arguments, extra)`` method. Required for the ``apcore://``
                system-module resources; when ``None`` those resources are
                not registered (the ``docs://`` behaviour is unaffected).
        """
        # Build a map of module_id -> documentation for modules with docs
        docs_map: dict[str, str] = {}
        registered_ids: set[str] = set()
        for module_id in registry.list():
            registered_ids.add(module_id)
            try:
                descriptor = registry.get_definition(module_id)
                if descriptor is not None and getattr(descriptor, "documentation", None):
                    docs_map[module_id] = descriptor.documentation
            except Exception as e:
                logger.warning("Failed to get definition for %s: %s", module_id, e)

        # [apstack/apcore-mcp#15] Only project a system.* resource for a
        # module id the registry actually holds -- registering one for a
        # module that was never registered (e.g. sys_modules disabled, or a
        # future SDK exposing a subset) would advertise a resource that 404s
        # on every read.
        static_system_ids = [mid for mid in _SYSTEM_STATIC_RESOURCE_IDS if mid in registered_ids] if router else []
        template_system_ids = [mid for mid in _SYSTEM_TEMPLATE_RESOURCE_IDS if mid in registered_ids] if router else []

        caller_aware = isinstance(router, ExecutionRouter) and router.supports_capability_discovery

        def visible_documentation(module_id: str, identity: Identity | None) -> str | None:
            if module_id not in docs_map:
                return None
            if not caller_aware:
                return docs_map[module_id]
            descriptor = router.callable_descriptor(module_id, identity)
            return descriptor.documentation if descriptor is not None else None

        if bind_request_context not in server.middleware:
            server.middleware.append(bind_request_context)

        async def handle_list_resources(
            _ctx: ServerRequestContext, _params: mcp_types.PaginatedRequestParams
        ) -> mcp_types.ListResourcesResult:
            identity = _request_identity()
            resources: list[mcp_types.Resource] = []
            for mid in docs_map:
                if not visible_documentation(mid, identity):
                    continue
                resources.append(
                    mcp_types.Resource(
                        uri=f"docs://{mid}",
                        name=f"{mid} documentation",
                        mimeType="text/plain",
                    )
                )
            for mid in static_system_ids:
                resources.append(
                    mcp_types.Resource(
                        uri=f"{_SYSTEM_RESOURCE_SCHEME}://{mid}",
                        name=mid,
                        mimeType="application/json",
                    )
                )
            return mcp_types.ListResourcesResult(resources=resources)

        server.add_request_handler("resources/list", mcp_types.PaginatedRequestParams, handle_list_resources)

        if template_system_ids:
            async def handle_list_resource_templates(
                _ctx: ServerRequestContext, _params: mcp_types.PaginatedRequestParams
            ) -> mcp_types.ListResourceTemplatesResult:
                return mcp_types.ListResourceTemplatesResult(resource_templates=[
                    mcp_types.ResourceTemplate(
                        uriTemplate=(
                            f"{_SYSTEM_RESOURCE_SCHEME}://{mid}/{{module_id}}"
                            f"{_SYSTEM_TEMPLATE_QUERY_SUFFIX.get(mid, '')}"
                        ),
                        name=mid,
                        mimeType="application/json",
                    )
                    for mid in template_system_ids
                ])

            server.add_request_handler(
                "resources/templates/list", mcp_types.PaginatedRequestParams, handle_list_resource_templates
            )

        async def handle_read_resource(uri: Any) -> list[ReadResourceContents]:
            uri_str = str(uri)
            if self._artifact_store is not None and uri_str.startswith(ARTIFACT_URI_PREFIX):
                artifact = self._artifact_store.read_uri(uri_str, _request_identity())
                if artifact is None:
                    raise ValueError("Artifact not found")
                return [ReadResourceContents(content=artifact.content, mime_type=artifact.mime_type)]
            docs_prefix = "docs://"
            system_prefix = f"{_SYSTEM_RESOURCE_SCHEME}://system."
            if uri_str.startswith(system_prefix):
                return await self._read_system_resource(uri_str, router, static_system_ids, template_system_ids)
            if not uri_str.startswith(docs_prefix):
                raise ValueError(f"Unsupported URI scheme: {uri_str}")
            module_id = uri_str[len(docs_prefix) :]
            documentation = visible_documentation(module_id, _request_identity())
            if not documentation:
                raise ValueError(f"Resource not found: {uri_str}")
            return [ReadResourceContents(content=documentation, mime_type="text/plain")]

        async def read_resource(
            ctx: ServerRequestContext, params: mcp_types.ReadResourceRequestParams
        ) -> mcp_types.ReadResourceResult | mcp_types.InputRequiredResult:
            if self._multi_round is None:
                _require_fresh_request(ctx, params)
            else:
                uri = str(params.uri)
                identity = _request_identity()
                visible = False
                if uri in self._multi_round.resources:
                    if uri.startswith("docs://"):
                        visible = bool(visible_documentation(uri[len("docs://"):], identity))
                    elif uri.startswith(f"{_SYSTEM_RESOURCE_SCHEME}://system."):
                        parsed = urlsplit(uri)
                        base = parsed.hostname or ""
                        visible = base in static_system_ids or (base in template_system_ids and bool(parsed.path.strip("/")))
                        if visible and caller_aware:
                            visible = router.callable_descriptor(base, identity) is not None
                    elif self._artifact_store is not None and uri.startswith(ARTIFACT_URI_PREFIX):
                        visible = self._artifact_store.read_uri(uri, identity) is not None
                step = await self._multi_round._step(
                    ctx, params, name=uri, server=server, arguments=None, identity=identity, visible=visible,
                )
                if isinstance(step, mcp_types.InputRequiredResult):
                    return step
            contents = await handle_read_resource(params.uri)
            projected = [
                mcp_types.TextResourceContents(uri=params.uri, mime_type=item.mime_type, text=item.content)
                if isinstance(item.content, str) else
                mcp_types.BlobResourceContents(
                    uri=params.uri, mime_type=item.mime_type, blob=base64.b64encode(item.content).decode("ascii")
                )
                for item in contents
            ]
            return mcp_types.ReadResourceResult(contents=projected)

        server.add_request_handler("resources/read", mcp_types.ReadResourceRequestParams, read_resource)

    def _attach_artifact_links(
        self,
        result: mcp_types.CallToolResult,
        schema: dict[str, Any] | None,
        identity: Identity | None,
    ) -> None:
        store = self._artifact_store
        if store is None or result.is_error or result.structured_content is None or schema is None:
            return
        properties = schema.get("properties")
        if not isinstance(properties, dict):
            return
        if (
            schema.get("type") != "object"
            or schema.get("x-sensitive")
            or not _ARTIFACT_ROOT_APPLICATORS.isdisjoint(schema)
        ):
            return
        emitted: set[str] = set()
        for name, definition in properties.items():
            if not isinstance(definition, dict) or definition.get("x-mcp-artifact") is not True:
                continue
            if definition.get("x-sensitive") or not _ARTIFACT_ROOT_APPLICATORS.isdisjoint(definition):
                continue
            value = result.structured_content.get(name)
            reference = None
            if not _ARTIFACT_REFERENCE_ASSERTIONS.isdisjoint(definition):
                if (
                    ArtifactRef is None
                    or not isinstance(value, dict)
                    or definition.get("type") not in (None, "object")
                    or any(
                        key not in _ARTIFACT_REFERENCE_FIELDS
                        and (not isinstance(key, str) or not key.startswith("x-"))
                        for key in definition
                    )
                ):
                    continue
                try:
                    if not validate_schema_dict(value, definition).valid:
                        continue
                    reference = ArtifactRef.model_validate(value)
                except (SchemaParseError, ValidationError):
                    continue
            elif definition.get("type") != "string":
                continue
            key = reference.id if reference is not None else value
            if not isinstance(key, str) or len(key) != 32 or key in emitted:
                continue
            uri = ARTIFACT_URI_PREFIX + key
            artifact = store.read_uri(uri, identity)
            if artifact is not None and (
                reference is None
                or (artifact.mime_type, len(artifact.content)) == (reference.media_type, reference.size_bytes)
            ):
                emitted.add(key)
                result.content.append(mcp_types.ResourceLink(
                    type="resource_link",
                    uri=uri,
                    name=artifact.name,
                    mimeType=artifact.mime_type,
                    size=len(artifact.content),
                ))

    async def _read_system_resource(
        self,
        uri_str: str,
        router: Any | None,
        static_system_ids: list[str],
        template_system_ids: list[str],
    ) -> list[ReadResourceContents]:
        """Resolve an ``apcore://system.*`` resource read via the router.

        [apstack/apcore-mcp#15] Parses the module id and optional
        ``period`` query parameter out of *uri*, assembles tool-call-style
        arguments, and dispatches through ``router.handle_call`` -- the same
        entry point ``tools/call`` uses -- so ACL and audit apply identically
        regardless of whether the caller used ``tools/call`` or
        ``resources/read``. Errors (unknown resource, ACL denial, execution
        failure) are all raised as :class:`ValueError`, matching the
        ``docs://`` "Resource not found" style already used by this handler.
        """
        if router is None:
            raise ValueError(f"Resource not found: {uri_str}")

        uri = urlsplit(uri_str)
        base_module_id = uri.hostname or ""
        raw_path = (uri.path or "").lstrip("/")
        target_module_id = unquote(raw_path) if raw_path else None
        period = None
        if uri.query:
            parsed_query = parse_qs(uri.query)
            values = parsed_query.get("period")
            if values:
                period = values[0]

        arguments: dict[str, Any] = {}
        if base_module_id in static_system_ids:
            if base_module_id == "system.usage.summary" and period is not None:
                arguments["period"] = period
        elif base_module_id in template_system_ids:
            if not target_module_id:
                raise ValueError(f"Resource not found: {uri_str} (missing module_id path segment)")
            arguments["module_id"] = target_module_id
            if base_module_id == "system.usage.module" and period is not None:
                arguments["period"] = period
        else:
            raise ValueError(f"Resource not found: {uri_str}")

        extra: dict[str, Any] = {}
        identity = _request_identity()
        if identity is not None:
            extra["identity"] = identity

        content, is_error, _trace_id = await router.handle_call(base_module_id, arguments, extra=extra)
        text_parts = [item["text"] for item in content if item.get("type") == "text"]
        text_output = "\n".join(text_parts) if text_parts else json.dumps({})
        if is_error:
            raise ValueError(f"Resource not found: {uri_str} ({text_output})")
        return [ReadResourceContents(content=text_output, mime_type="application/json")]

    def build_init_options(
        self,
        server: Server,
        name: str,
        version: str,
        *,
        management_surfaces: dict[str, bool] | None = None,
        async_bridge: AsyncTaskBridge | None = None,
    ) -> InitializationOptions:
        """Build InitializationOptions for running the server.

        Args:
            server: The configured Server instance.
            name: Server name.
            version: Server version.
            management_surfaces: [apstack/apcore-mcp#16 Phase A]
                Optional ``{"health": bool, "usage": bool, "manifest": bool,
                "control": bool}`` -- when any value is true, the
                ``org.apstack/management`` extension capability is
                advertised in ``initialize``'s ``capabilities`` with
                ``surfaces`` listing only the true keys (stable order:
                health, usage, manifest, control). A client that ignores
                this capability keeps working exactly as before -- it is
                purely additive discovery, not a behaviour gate. ``None`` or
                all-false omits the capability entirely, matching pre-#16
                behaviour.
            async_bridge: The bridge registered for this server. A working
                preview handler enables the approval preflight capability.

        Returns:
            InitializationOptions ready for server.run().
        """
        capabilities = server.get_capabilities(
            # [A-D-FA-1] resources_changed must be advertised explicitly:
            # NotificationOptions defaults it to False, which surfaced as
            # `resources: {listChanged: false}` in the initialize response
            # and stopped clients from subscribing to
            # notifications/resources/list_changed. TypeScript declares
            # `resources: { listChanged: true }` (factory.ts:131) and Rust
            # returns ResourcesCapability { list_changed: true }
            # (factory.rs:690).
            notification_options=NotificationOptions(tools_changed=True, resources_changed=True),
            experimental_capabilities={},
        )

        extensions: dict[str, dict[str, Any]] = {}
        if management_surfaces:
            surfaces = [key for key in _MANAGEMENT_SURFACE_ORDER if management_surfaces.get(key)]
            if surfaces:
                extensions[_MANAGEMENT_EXTENSION_KEY] = {
                    "surfaces": surfaces,
                    "protocolVersion": _PROTOCOL_SPEC_VERSION,
                }
        if async_bridge is not None and async_bridge.supports_preview:
            extensions[_APPROVAL_PREFLIGHT_EXTENSION_KEY] = {
                "toolListApproval": "static",
                "previewTool": "__apcore_module_preview",
            }
        if extensions:
            server.extensions.update(extensions)
            capabilities.extensions = extensions

        # The 2025 serializer discards extension settings. Only preserve the
        # legacy projection here. Modern server/discover uses Server.extensions.
        async def legacy_initialize(ctx: ServerRequestContext, call_next: CallNext) -> HandlerResult:
            result = await call_next(ctx)
            if ctx.method == "initialize" and isinstance(result, dict):
                published = result["capabilities"]
                if extensions:
                    published.setdefault("extensions", {}).update(extensions)
                for kind in ("tools", "resources"):
                    if kind in published:
                        published[kind]["listChanged"] = True
            return result

        server.middleware.append(legacy_initialize)
        server.name, server.version = name, version

        return InitializationOptions(
            server_name=name,
            server_version=version,
            capabilities=capabilities,
        )
