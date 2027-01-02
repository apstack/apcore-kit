"""Discovery commands — list, describe, exec, validate (FE-04, FE-11, FE-13).

FE-13 §4.9 split the batched ``register_discovery_commands`` into four
per-subcommand registrars (``register_list_command``,
``register_describe_command``, ``register_exec_command``,
``register_validate_command``). The per-command shape is required for
apcli include/exclude filtering — the factory dispatcher decides at
registration time whether each subcommand should be attached to the
``apcli`` group or skipped.

The legacy :func:`register_discovery_commands` remains as a thin wrapper
so pre-v0.7 test fixtures and call sites keep working.
"""

from __future__ import annotations

import json
import logging
import re
from collections.abc import Callable, Mapping
from typing import Any

import click

import apcore_kit.cli.cli as _cli_module
from apcore_kit._internal.exact_numbers import require_exact_runtime
from apcore_kit.cli.acl_loader import cli_context, enforce_acl_for_unguarded_path, get_cli_acl
from apcore_kit.cli.cli import (
    _assert_valid_module_id,
    _check_sandbox_options,
    _invocation_context,
    _read_module_input,
    _run_stream,
    _run_strict_stream,
    _strict_stream_opener,
    collect_input,
    format_preflight_result,
    validate_module_id,
)
from apcore_kit.cli.display_helpers import get_cli_display_fields
from apcore_kit.cli.exit import exit_with
from apcore_kit.cli.output import (
    format_exec_result,
    format_grouped_module_list,
    format_module_detail,
    format_module_list,
    resolve_format,
)
from apcore_kit.cli.validate import preflight_exit_code

logger = logging.getLogger("apcore_kit.cli.discovery")

_TAG_PATTERN = re.compile(r"^[a-z][a-z0-9_-]*$")


def _require_exact_for_dispatch(
    module_id: str,
    module_def: Any,
    registry: Any,
    executor: Any,
) -> None:
    """Verify exact-numbers/v1 support against both CLI and Executor descriptors."""
    from apcore_kit._internal.surface_executor import resolve_core_executor

    require_exact_runtime(module_def, executor)
    seen: set[int] = {id(registry)}
    candidates = [getattr(executor, "registry", None)]
    core_executor = resolve_core_executor(executor)
    if core_executor is not None:
        candidates.append(getattr(core_executor, "registry", None))
    for backend_registry in candidates:
        if backend_registry is None or id(backend_registry) in seen:
            continue
        seen.add(id(backend_registry))
        lookup = getattr(backend_registry, "get_definition", None)
        if callable(lookup):
            require_exact_runtime(lookup(module_id), executor)


def _validate_with_context(executor: Any, module_id: str, inputs: dict[str, Any]) -> Any:
    """Run ``executor.validate``, carrying the FE-14 identity when one is set.

    The context is passed **only when non-None** so the no-identity path keeps
    the exact two-argument call it has always made.
    """
    acl_context = cli_context()
    if acl_context is not None:
        return executor.validate(module_id, inputs, acl_context)
    return executor.validate(module_id, inputs)


def _validate_tag(tag: str) -> None:
    """Validate tag format."""
    if not _TAG_PATTERN.match(tag):
        click.echo(
            f"Error: Invalid tag format: '{tag}'. Tags must match [a-z][a-z0-9_-]*.",
            err=True,
        )
        exit_with(2)


def _resolve_group_for_display(descriptor: Any) -> tuple[str | None, str]:
    """Resolve group name and command name for display — delegates to GroupedModuleGroup."""
    from apcore_kit.cli.cli import GroupedModuleGroup

    module_id = getattr(descriptor, "module_id", "") or ""
    return GroupedModuleGroup._resolve_group(module_id, descriptor)


# ---------------------------------------------------------------------------
# Per-subcommand registrars (FE-13 §4.9)
# ---------------------------------------------------------------------------


def register_list_command(
    apcli_group: click.Group,
    registry: Any,
    exposure_filter: Any | None = None,
) -> None:
    """Register the ``list`` subcommand on the given group.

    Accepts the apcli Click group (post-FE-13 canonical attachment point)
    or any other Click group for back-compat test fixtures.
    """
    from apcore_kit.cli.exposure import ExposureFilter

    if exposure_filter is None:
        exposure_filter = ExposureFilter()

    @apcli_group.command("list")
    @click.option("--tag", multiple=True, help="Filter modules by tag (AND logic). Repeatable.")
    @click.option("--flat", is_flag=True, default=False, help="Show flat list (no grouping).")
    @click.option(
        "--format",
        "output_format",
        type=click.Choice(["table", "json", "csv", "yaml", "jsonl", "markdown", "skill"]),
        default=None,
        help="Output format. Default: table (TTY) or json (non-TTY).",
    )
    @click.option("--search", "-s", default=None, help="Filter by substring match on ID and description.")
    @click.option(
        "--status",
        type=click.Choice(["enabled", "disabled", "all"]),
        default="enabled",
        help="Filter by module status. Default: enabled.",
    )
    @click.option(
        "--annotation",
        "-a",
        multiple=True,
        type=click.Choice(
            [
                "destructive",
                "requires-approval",
                "readonly",
                "streaming",
                "cacheable",
                "idempotent",
                # apcore >= 0.19.0 ModuleAnnotations additions.
                "paginated",
            ]
        ),
        help="Filter by annotation flag (AND logic). Repeatable.",
    )
    @click.option(
        "--sort",
        type=click.Choice(["id", "calls", "errors", "latency"]),
        default="id",
        help="Sort order. Default: id.",
    )
    @click.option("--reverse", is_flag=True, default=False, help="Reverse sort order.")
    @click.option("--deprecated", is_flag=True, default=False, help="Include deprecated modules.")
    @click.option("--deps", is_flag=True, default=False, help="Show dependency count column.")
    @click.option(
        "--exposure",
        type=click.Choice(["exposed", "hidden", "all"]),
        default="exposed",
        help="Filter by exposure status. Default: exposed.",
    )
    @click.pass_context
    def list_cmd(
        ctx: click.Context,
        tag: tuple[str, ...],
        flat: bool,
        output_format: str | None,
        search: str | None,
        status: str,
        annotation: tuple[str, ...],
        sort: str,
        reverse: bool,
        deprecated: bool,
        deps: bool,
        exposure: str,
    ) -> None:
        """List available modules in the registry."""
        for t in tag:
            _validate_tag(t)

        # Prefer a filter pushed into ctx.obj (factory.py wires it there);
        # fall back to the closure-captured default (mode=all) for tests.
        obj = (ctx.obj or {}) if ctx else {}
        ctx_filter = obj.get("exposure_filter") if isinstance(obj, dict) else None
        active_filter = ctx_filter if ctx_filter is not None else exposure_filter

        modules = []
        for mid in registry.list():
            mdef = registry.get_definition(mid)
            if mdef is not None:
                try:
                    require_exact_runtime(mdef)
                except RuntimeError:
                    logger.warning("Skipping module '%s': exact-numbers/v1 unavailable", mid)
                    continue
                modules.append(mdef)

        if tag:
            filter_tags = set(tag)
            modules = [m for m in modules if filter_tags.issubset(set(getattr(m, "tags", [])))]

        if search:
            query = search.lower()
            modules = [
                m
                for m in modules
                if query in (getattr(m, "module_id", "") or "").lower()
                or query in (getattr(m, "description", "") or "").lower()
            ]

        if status == "enabled":
            modules = [m for m in modules if getattr(m, "enabled", None) is not False]
        elif status == "disabled":
            modules = [m for m in modules if getattr(m, "enabled", None) is False]

        if not deprecated:
            modules = [m for m in modules if getattr(m, "deprecated", False) is not True]

        if annotation:
            _ann_map = {
                "destructive": "destructive",
                "requires-approval": "requires_approval",
                "readonly": "readonly",
                "streaming": "streaming",
                "cacheable": "cacheable",
                "idempotent": "idempotent",
                "paginated": "paginated",
            }
            for ann_flag in annotation:
                attr = _ann_map.get(ann_flag, ann_flag)
                modules = [m for m in modules if getattr(getattr(m, "annotations", None), attr, False) is True]

        if exposure == "exposed":
            modules = [m for m in modules if active_filter.is_exposed(getattr(m, "module_id", ""))]
        elif exposure == "hidden":
            modules = [m for m in modules if not active_filter.is_exposed(getattr(m, "module_id", ""))]

        if sort in ("calls", "errors", "latency"):
            from apcore_kit.cli.system_usage import sort_modules_by_usage

            # Audit D11-B-006 (2026-05-08): spec T-LST-04 mandates
            # `--sort calls/errors/latency` default direction is DESCENDING.
            # `sort_modules_by_usage` defaults `reverse=True`; pass `not reverse`
            # so the user's `--reverse` flag flips the default rather than
            # adopting it directly. Cross-SDK parity with Rust discovery.rs:209
            # (`!opts.reverse`) and TS discovery.ts:186.
            modules, used_data = sort_modules_by_usage(modules, sort, reverse=not reverse)
            if not used_data:
                # Audit log empty for the requested period: fall back to id-sort
                # using the user's `--reverse` flag directly (NOT inverted) —
                # spec says `id` sort defaults ASCENDING. Without this re-sort,
                # the data-path's `not reverse` would propagate to the fallback
                # branch inside `sort_modules_by_usage` and produce z..a.
                modules.sort(key=lambda m: getattr(m, "module_id", "") or "", reverse=reverse)
                # Issue #17 AC: visible message (not just logger.warning) when
                # the audit log has no matching entries — fresh installs, or
                # when the user asked for usage-based sorting before the log
                # has accumulated data in the period window.
                click.echo(
                    f"note: no usage data available for --sort {sort}; "
                    "sorted by id. Run some modules first to populate "
                    "~/.apcore-cli/audit.jsonl.",
                    err=True,
                )
        else:
            modules.sort(key=lambda m: getattr(m, "module_id", ""), reverse=reverse)

        fmt = resolve_format(output_format)
        show_exposure_col = exposure == "all"

        if flat or fmt in ("json", "csv", "yaml", "jsonl", "markdown", "skill"):
            format_module_list(
                modules,
                fmt,
                filter_tags=tag,
                show_deps=deps,
                exposure_filter=active_filter if show_exposure_col else None,
            )
        else:
            grouped: dict[str | None, list[tuple[str, str, list[str]]]] = {}
            for m in modules:
                group_name, cmd_name = _resolve_group_for_display(m)
                _, desc, tags_val = get_cli_display_fields(m)
                grouped.setdefault(group_name, []).append((cmd_name, desc, tags_val))
            format_grouped_module_list(grouped, filter_tags=tag)

    _ = list_cmd  # silence unused-var checker


def register_describe_command(apcli_group: click.Group, registry: Any) -> None:
    """Register the ``describe`` subcommand on the given group."""

    @apcli_group.command("describe")
    @click.argument("module_id")
    @click.option(
        "--format",
        "output_format",
        type=click.Choice(["table", "json", "csv", "yaml", "jsonl", "markdown", "skill"]),
        default=None,
        help="Output format. Default: table (TTY) or json (non-TTY).",
    )
    def describe_cmd(module_id: str, output_format: str | None) -> None:
        """Show metadata, schema, and annotations for a module."""
        validate_module_id(module_id)

        module_def = registry.get_definition(module_id)
        if module_def is None:
            click.echo(f"Error: Module '{module_id}' not found.", err=True)
            exit_with(44)
        try:
            require_exact_runtime(module_def)
        except RuntimeError:
            click.echo(f"Error: Module '{module_id}' not found.", err=True)
            exit_with(44)

        fmt = resolve_format(output_format)
        format_module_detail(module_def, fmt)

    _ = describe_cmd


def register_exec_command(
    apcli_group: click.Group,
    registry: Any,
    executor: Any,
    *,
    host_config: bool = True,
    print_result: bool = True,
    on_result: Callable[[Any, str], None] | None = None,
    on_error: Callable[[Any], None] | None = None,
    exit_codes: Mapping[str, int] | None = None,
    exit: Callable[[int], None] | None = None,
    error_stream: Any = None,
    extra_input: Mapping[str, Any] | Callable[[], Mapping[str, Any]] | None = None,
) -> None:
    """Register the generic ``exec`` subcommand on the apcli group (FE-13).

    Dispatch shape: ``apcli exec <module-id> [--input JSON] [--format fmt]``.
    Unlike the per-module commands built by :func:`build_module_command`, this
    command does not derive options from the module's input schema — inputs
    are passed as a JSON object via ``--input``.
    """
    from apcore_kit.cli.approval import check_approval, has_matching_sandbox_acl, invocation_approval
    from apcore_kit.cli.module_errors import (
        InvalidCliInputError,
        emit_audit_diagnostic,
        handle_module_error,
        resolve_exit_code,
    )

    @apcli_group.command("exec")
    @click.argument("module_id")
    @click.option(
        "--format",
        "output_format",
        type=click.Choice(["json", "table", "csv", "yaml", "jsonl"]),
        default=None,
        help="Output format.",
    )
    @click.option("--fields", default=None, help="Comma-separated dot-paths to select from the result.")
    @click.option(
        "--input",
        "stdin_input",
        default=None,
        help="JSON object passed as input to the module. Use '-' to read JSON from stdin.",
    )
    @click.option("--large-input", is_flag=True, help="Disable the byte limit for stdin JSON.")
    @click.option(
        "--max-input-bytes",
        type=click.IntRange(min=1, max=9_007_199_254_740_991),
        help="Maximum bytes of stdin JSON (default 10 MiB).",
    )
    @click.option("-y", "--yes", "auto_approve", is_flag=True, default=False, help="Auto-approve.")
    @click.option(
        "--approval-timeout",
        type=int,
        default=None,
        help="Seconds to wait for interactive approval.",
    )
    @click.option(
        "--sandbox",
        is_flag=True,
        default=False,
        help="Run module in an isolated subprocess with restricted filesystem and env access.",
    )
    @click.option("--trace", is_flag=True, default=False, help="Enable pipeline trace output.")
    @click.option("--dry-run", "dry_run", is_flag=True, default=False, help="Validate inputs without executing.")
    @click.option("--stream", is_flag=True, default=False, help="Stream output as JSONL.")
    @click.option(
        "--strict-stream", is_flag=True, default=False, help="Stream JSONL and require successful completion."
    )
    def exec_cmd(
        module_id: str,
        output_format: str | None,
        fields: str | None,
        stdin_input: str | None,
        large_input: bool,
        max_input_bytes: int | None,
        auto_approve: bool,
        approval_timeout: int | None,
        sandbox: bool,
        trace: bool,
        dry_run: bool,
        stream: bool,
        strict_stream: bool,
    ) -> None:
        """Execute a module by ID with JSON input."""
        import time

        from apcore_kit.cli.security.sandbox import ModuleNotFoundError, Sandbox

        merged: dict[str, Any] = {}
        context = None
        dry_run_exit_code = None
        audit_start = time.monotonic()
        try:
            strict_opener = _strict_stream_opener(
                executor, strict_stream=strict_stream, sandbox=sandbox, trace=trace, dry_run=dry_run
            )
            _check_sandbox_options(sandbox=sandbox, trace=trace, stream=stream, dry_run=dry_run)
            _assert_valid_module_id(module_id)

            module_def = registry.get_definition(module_id)
            if module_def is None:
                raise ModuleNotFoundError(f"Module '{module_id}' not found.")
            _require_exact_for_dispatch(module_id, module_def, registry, executor)

            if stdin_input == "-":
                merged = _read_module_input("-", {}, large_input, max_input_bytes, host_config=host_config)
            elif stdin_input is not None:
                try:
                    parsed = json.loads(stdin_input)
                except json.JSONDecodeError as error:
                    raise InvalidCliInputError(f"--input is not valid JSON: {error}") from error
                if not isinstance(parsed, dict):
                    raise InvalidCliInputError("--input JSON must be an object.")
                merged = parsed

            if extra_input is not None:
                injected = extra_input() if callable(extra_input) else extra_input
                if not isinstance(injected, Mapping):
                    raise InvalidCliInputError("extra_input must resolve to a mapping")
                merged.update(injected)

            # §4.10: `--sandbox` runs in a subprocess that never sees the
            # attached ACL, so the access decision is reached here, in the
            # parent, before the spawn — and its `approval: required` is
            # unioned with the annotation below.
            acl_approval = False
            governed = getattr(executor, "is_governed", None) is True
            if sandbox:
                if not host_config:
                    raise InvalidCliInputError("--sandbox requires CLI host assembly")
                if governed and not has_matching_sandbox_acl(executor, get_cli_acl()):
                    raise InvalidCliInputError("--sandbox requires a CLI-owned governed Executor")
                acl_approval = enforce_acl_for_unguarded_path(module_id, cli_context(), arguments=merged)
            if sandbox or not governed:
                check_approval(
                    module_def,
                    auto_approve=auto_approve,
                    timeout=approval_timeout,
                    acl_requires_approval=acl_approval,
                )

            if dry_run:
                if hasattr(executor, "validate"):
                    preflight = _validate_with_context(executor, module_id, merged)
                    format_preflight_result(preflight, output_format)
                    dry_run_exit_code = preflight_exit_code(preflight)
                else:
                    click.echo(json.dumps({"valid": True}))
                return

            context = _invocation_context(executor, sandbox=sandbox)
            use_stream = (
                stream and getattr(getattr(module_def, "annotations", None), "streaming", False)
                and callable(getattr(executor, "stream", None))
            )
            with invocation_approval(module_id, auto_approve=auto_approve, timeout=approval_timeout):
                if strict_opener is not None:
                    result = _run_strict_stream(strict_opener, module_id, merged, context, print_result=print_result)
                elif use_stream:
                    result = _run_stream(executor, module_id, merged, context, print_result=print_result)
                elif trace and hasattr(executor, "call_with_trace"):
                    acl_context = context
                    if acl_context is not None:
                        result, _trace_data = executor.call_with_trace(
                            module_id,
                            merged,
                            acl_context,
                        )
                    else:
                        result, _trace_data = executor.call_with_trace(
                            module_id,
                            merged,
                        )
                else:
                    result = Sandbox(enabled=sandbox).execute(module_id, merged, executor, context)

            # Format output FIRST (canonical order: format → audit on success)
            if print_result and strict_opener is None and not use_stream:
                format_exec_result(result, resolve_format(output_format), fields)
            if on_result is not None and not use_stream:
                on_result(result, module_id)
            duration_ms = int((time.monotonic() - audit_start) * 1000)
            _al = _cli_module.get_audit_logger() if host_config else None
            if _al is not None:
                _al.log_execution(module_id, merged, "success", 0, duration_ms)
            emit_audit_diagnostic(context.audit_diagnostic if context is not None else None)
        except (Exception, KeyboardInterrupt) as e:
            audit = context.audit_diagnostic if context is not None else None
            if isinstance(e, KeyboardInterrupt) and audit is None:
                click.echo("Execution cancelled.", err=True)
                (exit or exit_with)(130)
                raise SystemExit(130) from e
            duration_ms = int((time.monotonic() - audit_start) * 1000)
            _al = _cli_module.get_audit_logger() if host_config else None
            if _al is not None:
                try:
                    _al.log_execution(module_id, merged, "error", resolve_exit_code(e, exit_codes, audit=audit), duration_ms)
                except Exception:
                    logger.debug("Failed to audit dispatch error for '%s'", module_id, exc_info=True)
            handle_module_error(
                e,
                module_id=module_id,
                output_format=output_format,
                on_error=on_error,
                exit_codes=exit_codes,
                exit=exit,
                error_stream="stderr" if strict_stream else error_stream,
                audit=audit,
            )
        finally:
            if dry_run_exit_code:
                (exit or exit_with)(dry_run_exit_code)
                raise SystemExit(dry_run_exit_code)

    _ = exec_cmd


def register_validate_command(
    apcli_group: click.Group, registry: Any, executor: Any, *, host_config: bool = True
) -> None:
    """Register the ``validate`` subcommand on the given group."""
    from apcore_kit.cli.cli import _emit_error_tty
    from apcore_kit.cli.exit_codes import exit_code_for_error

    @apcli_group.command("validate")
    @click.argument("module_id")
    @click.option("--input", "stdin_input", default=None, help="JSON input file or '-' for stdin.")
    @click.option(
        "--format",
        "output_format",
        type=click.Choice(["table", "json"]),
        default=None,
        help="Output format.",
    )
    def validate_cmd(module_id: str, stdin_input: str | None, output_format: str | None) -> None:
        """Run preflight checks without executing a module."""
        validate_module_id(module_id)

        module_def = registry.get_definition(module_id)
        if module_def is None:
            click.echo(f"Error: Module '{module_id}' not found.", err=True)
            exit_with(44)
        try:
            require_exact_runtime(module_def)
        except RuntimeError:
            click.echo(f"Error: Module '{module_id}' not found.", err=True)
            exit_with(44)

        merged: dict[str, Any] = {}
        try:
            _require_exact_for_dispatch(module_id, module_def, registry, executor)
            merged = collect_input(stdin_input, {}, False) if stdin_input else {}
            preflight = _validate_with_context(executor, module_id, merged)
            format_preflight_result(preflight, output_format)
        except Exception as e:
            # See register_exec_command's sibling fix: use the full
            # error->exit-code mapping (class-based AND wire-code-based),
            # not just the narrow apcore wire-code table, so AuthenticationError
            # / ConfigDecryptionError / ApprovalDeniedError etc. resolve to
            # their canonical exit code instead of falling through to 1.
            exit_code = exit_code_for_error(e)
            _al = _cli_module.get_audit_logger() if host_config else None
            if _al is not None:
                _al.log_execution(module_id, merged, "error", exit_code, 0)
            _emit_error_tty(e, exit_code)
            exit_with(exit_code)
        exit_with(preflight_exit_code(preflight))

    _ = validate_cmd


# ---------------------------------------------------------------------------
# Back-compat batched registrar (pre-v0.7 call sites)
# ---------------------------------------------------------------------------


def register_discovery_commands(
    cli: click.Group,
    registry: Any,
    exposure_filter: Any | None = None,
) -> None:
    """Legacy wrapper — delegates to the per-subcommand registrars.

    Pre-FE-13 callers (the original ``register_discovery_commands``) attached
    ``list`` + ``describe`` directly to the root Click group. FE-13 moves
    those under the ``apcli`` group; the new canonical wiring lives in
    :func:`apcore_kit.cli.factory._register_apcli_subcommands`. This shim keeps
    existing tests working by registering ``list`` + ``describe`` on the
    group the caller passes in.
    """
    register_list_command(cli, registry, exposure_filter=exposure_filter)
    register_describe_command(cli, registry)
