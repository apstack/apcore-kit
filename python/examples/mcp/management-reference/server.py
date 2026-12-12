"""Stdio reference for the unofficial MCP management extension."""

from __future__ import annotations

import argparse
import json
from typing import Any
from urllib.parse import parse_qs, unquote, urlsplit

import anyio
import mcp_types as types
from apcore import Context, Executor, Registry
from apcore.approval import InMemoryGovernedApprovalHandler
from apcore.audit import InMemoryAuditSink
from apcore.context import Identity
from apcore.errors import ModuleError
from apcore_kit.config import ACL, ACLAuthorizer, ACLRule, Config
from apcore_kit.ops import InMemoryAuditStore, ToggleState, register_ops_modules
from mcp.server.context import CallNext, HandlerResult, ServerRequestContext
from mcp.server.lowlevel import Server
from mcp.server.stdio import stdio_server
from mcp.shared.exceptions import MCPError

EXTENSION_ID = "org.apstack/management"
GROUPS = ("health", "usage", "manifest", "control")
PROJECTION_VERSION = "1.30.0"
JSON_MIME = "application/json"
SEARCH = "system.manifest.search"
TOGGLE = "system.control.toggle_feature"


def management_server(
    executor: Executor,
    identity: Identity,
    *,
    advertise_extension: bool = False,
) -> Server:
    resources: dict[str, types.Resource] = {}
    templates: dict[str, types.ResourceTemplate] = {}
    tools: dict[str, types.Tool] = {}
    groups: set[str] = set()

    for module_id in executor.registry.list(prefix="system."):
        _, _, suffix = module_id.partition(".")
        group, separator, _ = suffix.partition(".")
        if not separator or group not in GROUPS:
            continue
        definition = executor.registry.get_definition(module_id)
        if definition is None:
            continue
        groups.add(group)
        if group == "control" or module_id == SEARCH:
            annotations = definition.annotations
            tools[module_id] = types.Tool(
                name=module_id,
                description=definition.description,
                input_schema=definition.input_schema,
                output_schema=definition.output_schema,
                annotations=types.ToolAnnotations(
                    read_only_hint=annotations.readonly,
                    destructive_hint=annotations.destructive,
                    idempotent_hint=annotations.idempotent,
                    open_world_hint=annotations.open_world,
                ),
                _meta={"requiresApproval": True} if annotations.requires_approval else None,
            )
        elif module_id.endswith(".module"):
            template = f"apcore://{module_id}/{{module_id}}"
            if group == "usage":
                template += "{?period}"
            templates[module_id] = types.ResourceTemplate(
                name=module_id,
                uri_template=template,
                mime_type=JSON_MIME,
            )
        else:
            resources[module_id] = types.Resource(
                name=module_id,
                uri=f"apcore://{module_id}",
                mime_type=JSON_MIME,
            )

    async def invoke(module_id: str, arguments: dict[str, Any]) -> dict[str, Any]:
        return await executor.call_async(module_id, arguments, context=Context.create(identity=identity))

    async def list_tools(_ctx, _params):
        return types.ListToolsResult(tools=list(tools.values()))

    async def list_resources(_ctx, _params):
        return types.ListResourcesResult(resources=list(resources.values()))

    async def list_templates(_ctx, _params):
        return types.ListResourceTemplatesResult(resource_templates=list(templates.values()))

    async def call_tool(_ctx, params: types.CallToolRequestParams) -> types.CallToolResult:
        if params.name not in tools:
            raise MCPError(types.INVALID_PARAMS, "Unknown management tool")
        try:
            output = await invoke(params.name, params.arguments or {})
        except ModuleError as exc:
            return types.CallToolResult(
                content=[types.TextContent(type="text", text=json.dumps({"code": exc.code}))],
                is_error=True,
            )
        return types.CallToolResult(
            content=[types.TextContent(type="text", text=json.dumps(output))],
            structured_content=output,
        )

    async def read_resource(_ctx, params: types.ReadResourceRequestParams) -> types.ReadResourceResult:
        try:
            uri = urlsplit(params.uri)
        except ValueError as exc:
            raise MCPError(types.INVALID_PARAMS, "Invalid management resource URI") from exc
        module_id = uri.netloc
        arguments = {}
        if uri.scheme == "apcore" and module_id in templates and uri.path.lstrip("/"):
            arguments["module_id"] = unquote(uri.path.lstrip("/"))
        elif uri.scheme != "apcore" or module_id not in resources or uri.path not in ("", "/"):
            raise MCPError(types.INVALID_PARAMS, "Unknown management resource")
        period = parse_qs(uri.query).get("period")
        if period and module_id in ("system.usage.summary", "system.usage.module"):
            arguments["period"] = period[0]
        try:
            output = await invoke(module_id, arguments)
        except ModuleError as exc:
            raise MCPError(-32000, "Management resource read failed", {"code": exc.code}) from exc
        return types.ReadResourceResult(
            contents=[
                types.TextResourceContents(uri=params.uri, mime_type=JSON_MIME, text=json.dumps(output)),
            ]
        )

    server = Server(
        "apcore-management-reference",
        version="0.1.0",
        on_list_tools=list_tools if tools else None,
        on_call_tool=call_tool if tools else None,
        on_list_resources=list_resources if resources or templates else None,
        on_list_resource_templates=list_templates if templates else None,
        on_read_resource=read_resource if resources or templates else None,
    )
    if advertise_extension and groups:
        settings = {
            "surfaces": [group for group in GROUPS if group in groups],
            "protocolVersion": PROJECTION_VERSION,
        }
        server.extensions[EXTENSION_ID] = settings

        async def preserve_legacy_extension(ctx: ServerRequestContext, call_next: CallNext) -> HandlerResult:
            result = await call_next(ctx)
            # SDK 2.3.0's legacy serializer drops extensions. Preserve the
            # Phase A entry after the SDK has handled the initialize request.
            if ctx.method == "initialize" and isinstance(result, dict):
                result["capabilities"].setdefault("extensions", {}).setdefault(EXTENSION_ID, settings)
            return result

        server.middleware.append(preserve_legacy_extension)
    return server


async def serve(args: argparse.Namespace) -> None:
    identity = Identity(id=f"reference-{args.role}", roles=(args.role,))
    rules = [
        ACLRule(
            callers=["@external"],
            targets=["system.health.*", "system.usage.*", "system.manifest.*"],
            effect="allow",
            conditions={"roles": ["reader", "operator"]},
        ),
        ACLRule(
            callers=["@external"],
            targets=[TOGGLE],
            effect="allow",
            conditions={"roles": ["operator"]},
        ),
    ]
    approval = {
        "missing": None,
        "deny": InMemoryGovernedApprovalHandler(default_decision="rejected"),
        "allow": InMemoryGovernedApprovalHandler(default_decision="approved"),
    }
    registry = Registry()
    authorizer = ACLAuthorizer(ACL(rules=rules, default_effect="deny"))
    executor = Executor(
        registry=registry,
        governed=True,
        authorizer=authorizer,
        audit_sink=InMemoryAuditSink(),
        governed_approval_handler=approval[args.demo_approval],
    )
    if not args.disable_management:
        register_ops_modules(
            registry,
            config=Config(),
            authorizer=authorizer,
            fail_on_error=True,
            audit_store=InMemoryAuditStore(),
            toggle_state=ToggleState(),
            include_control=args.enable_control,
        )
    server = management_server(executor, identity, advertise_extension=args.advertise_management)
    async with stdio_server() as (read_stream, write_stream):
        await server.run(read_stream, write_stream, server.create_initialization_options())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--advertise-management", action="store_true")
    parser.add_argument("--disable-management", action="store_true")
    parser.add_argument("--enable-control", action="store_true")
    parser.add_argument("--role", choices=("reader", "operator", "denied"), default="reader")
    parser.add_argument("--demo-approval", choices=("missing", "deny", "allow"), default="missing")
    anyio.run(serve, parser.parse_args())
