"""Core Dispatcher — CLI entry point and module routing (FE-01)."""

from __future__ import annotations

import asyncio
import inspect
import json
import logging
import re
import sys
import time
from collections.abc import Callable, Mapping
from contextlib import aclosing
from typing import TYPE_CHECKING, Any

import click
import jsonschema
from apcore import Context, ModuleError

from apcore_kit.cli.acl_loader import cli_context as _cli_acl_context
from apcore_kit.cli.acl_loader import enforce_acl_for_unguarded_path as _enforce_acl_for_unguarded_path
from apcore_kit.cli.acl_loader import get_cli_acl
from apcore_kit.cli.approval import check_approval, has_matching_sandbox_acl, invocation_approval
from apcore_kit.cli.builtin_group import RESERVED_GROUP_NAMES as RESERVED_GROUP_NAMES  # noqa: PLC0414
from apcore_kit.cli.display_helpers import get_display as _get_display
from apcore_kit.cli.exit import exit_with
from apcore_kit.cli.exit_codes import (
    APCORE_ERROR_CODE_MAP,
    EXIT_INVALID_INPUT,
    EXIT_SCHEMA_CIRCULAR_REF,
    EXIT_SCHEMA_VALIDATION_ERROR,
)
from apcore_kit.cli.input_limits import read_input_text, resolve_input_limit
from apcore_kit.cli.module_errors import (
    ErrorStream,
    InvalidCliInputError,
    ModuleErrorContext,
    emit_audit_diagnostic,
    handle_module_error,
    resolve_exit_code,
)
from apcore_kit.cli.module_errors import (
    emit_error_json as _emit_error_json_impl,
)
from apcore_kit.cli.module_errors import (
    emit_error_tty as _emit_error_tty_impl,
)
from apcore_kit.cli.output import format_exec_result
from apcore_kit.cli.ref_resolver import (
    CircularRefError,
    MaxDepthExceededError,
    RefResolverError,
    UnresolvableRefError,
    resolve_refs,
)
from apcore_kit.cli.schema_parser import (
    build_positionals,
    extract_structured_flags,
    merge_positionals,
    reconvert_enum_values,
    schema_to_click_options,
)

# Re-exported: get_audit_logger/set_audit_logger live in security.audit (not
# defined here) so that acl_loader.py — which cli.py imports above — can also
# read the singleton without importing back from cli, which would make
# cli -> acl_loader -> cli a real circular import. Kept importable as
# apcore_kit.cli.cli.set_audit_logger for existing callers (factory.py, __init__.py).
from apcore_kit.cli.security.audit import get_audit_logger as get_audit_logger  # noqa: PLC0414
from apcore_kit.cli.security.audit import set_audit_logger as set_audit_logger  # noqa: PLC0414
from apcore_kit.cli.security.sandbox import Sandbox
from apcore_kit.cli.strategy import warn_if_acl_bypassed

# FE-13 §11.4: ``BUILTIN_COMMANDS`` was retired in v0.7.0. All apcore-cli-provided
# commands now live under the single reserved ``apcli`` group, so the only
# collision surface is the group name itself (see ``RESERVED_GROUP_NAMES`` above,
# imported from :mod:`apcore_kit.cli.builtin_group`). Stale ``from apcore_kit.cli.cli
# import BUILTIN_COMMANDS`` imports will fail at import time rather than drift
# silently — intentional per spec §11.4.

if TYPE_CHECKING:
    from apcore import Executor, Registry
    from apcore.registry.types import ModuleDescriptor

logger = logging.getLogger("apcore_kit.cli.cli")

# Module-level all-options help flag, set during CLI init
_all_options_help: bool = False


def set_all_options_help(all_options: bool) -> None:
    """Set the all-options help flag. When False, built-in options are hidden.

    Controls the ``--all-options`` flag introduced in FR-DISP-007 (v0.9.0).
    """
    global _all_options_help
    _all_options_help = all_options


def set_verbose_help(verbose: bool) -> None:
    """Deprecated alias for :func:`set_all_options_help`.

    The name ``set_verbose_help`` is kept for backward compatibility.
    Use ``set_all_options_help`` in new code.
    """
    set_all_options_help(verbose)


# Module-level docs URL, set by downstream projects
_docs_url: str | None = None


def set_docs_url(url: str | None) -> None:
    """Set the base URL for online documentation links in help and man pages.

    Pass None to disable. Command-level help appends ``/commands/{name}``
    automatically.

    Example::

        set_docs_url("https://docs.apcore.dev/cli")
    """
    global _docs_url
    _docs_url = url.rstrip("/") if url is not None else None


class _LazyGroup(click.Group):
    """Click Group for a single command group — lazily builds subcommands."""

    def __init__(
        self,
        members: dict[str, tuple[str, Any]],
        executor: Any,
        help_text_max_length: int = 1000,
        extensions_root: str | None = None,
        *,
        host_config: bool = True,
        print_result: bool = True,
        on_result: Callable[[Any, str], None] | None = None,
        on_error: Callable[[ModuleErrorContext], None] | None = None,
        exit_codes: Mapping[str, int] | None = None,
        exit: Callable[[int], None] | None = None,
        error_stream: ErrorStream = None,
        extra_input: Mapping[str, Any] | Callable[[], Mapping[str, Any]] | None = None,
        **kwargs: Any,
    ) -> None:
        super().__init__(**kwargs)
        self._members = members  # dict[cmd_name, (module_id, descriptor)]
        self._executor = executor
        self._help_text_max_length = help_text_max_length
        self._extensions_root = extensions_root
        self._host_config = host_config
        self._print_result = print_result
        self._on_result = on_result
        self._on_error = on_error
        self._exit_codes = exit_codes
        self._exit = exit
        self._error_stream = error_stream
        self._extra_input = extra_input
        self._cmd_cache: dict[str, click.Command] = {}

    def list_commands(self, ctx: click.Context) -> list[str]:
        return sorted(self._members.keys())

    def get_command(self, ctx: click.Context, cmd_name: str) -> click.Command | None:
        if cmd_name in self._cmd_cache:
            return self._cmd_cache[cmd_name]
        entry = self._members.get(cmd_name)
        if entry is None:
            return None
        _, descriptor = entry
        cmd = build_module_command(
            descriptor,
            self._executor,
            help_text_max_length=self._help_text_max_length,
            cmd_name=cmd_name,
            extensions_root=self._extensions_root,
            print_result=self._print_result,
            on_result=self._on_result,
            on_error=self._on_error,
            exit_codes=self._exit_codes,
            exit=self._exit,
            error_stream=self._error_stream,
            extra_input=self._extra_input,
            host_config=self._host_config,
        )
        self._cmd_cache[cmd_name] = cmd
        return cmd


class LazyModuleGroup(click.Group):
    """Custom Click Group that lazily loads apcore modules as subcommands."""

    def __init__(
        self,
        registry: Registry,
        executor: Executor,
        help_text_max_length: int = 1000,
        extensions_root: str | None = None,
        *,
        host_config: bool = True,
        print_result: bool = True,
        on_result: Callable[[Any, str], None] | None = None,
        on_error: Callable[[ModuleErrorContext], None] | None = None,
        exit_codes: Mapping[str, int] | None = None,
        exit: Callable[[int], None] | None = None,
        error_stream: ErrorStream = None,
        extra_input: Mapping[str, Any] | Callable[[], Mapping[str, Any]] | None = None,
        **kwargs: Any,
    ) -> None:
        super().__init__(**kwargs)
        self._registry = registry
        self._executor = executor
        self._help_text_max_length = help_text_max_length
        self._extensions_root = extensions_root
        self._host_config = host_config
        self._print_result = print_result
        self._on_result = on_result
        self._on_error = on_error
        self._exit_codes = exit_codes
        self._exit = exit
        self._error_stream = error_stream
        self._extra_input = extra_input
        self._module_cache: dict[str, click.Command] = {}
        # alias → canonical module_id (populated lazily)
        self._alias_map: dict[str, str] = {}
        # module_id → descriptor cache (populated during alias map build)
        self._descriptor_cache: dict[str, Any] = {}
        self._alias_map_built: bool = False

    def _build_alias_map(self) -> None:
        """Build alias→module_id map from display overlay metadata."""
        if self._alias_map_built:
            return
        try:
            for module_id in self._registry.list():
                descriptor = self._registry.get_definition(module_id)
                if descriptor is None:
                    continue
                self._descriptor_cache[module_id] = descriptor
                display = _get_display(descriptor)
                cli_alias: str | None = (display.get("cli") or {}).get("alias")
                if cli_alias and cli_alias != module_id:
                    self._alias_map[cli_alias] = module_id
            self._alias_map_built = True
        except Exception:
            logger.warning("Failed to build alias map from registry")

    def list_commands(self, ctx: click.Context) -> list[str]:
        # Root-level commands are whatever the factory has registered
        # (post-FE-13 v0.8: the `apcli` group + any caller extras — the
        # legacy root-level shims were retired). Module-derived commands
        # live on top of those.
        registered = [name for name, cmd in self.commands.items() if not cmd.hidden]
        try:
            self._build_alias_map()
            reverse: dict[str, str] = {v: k for k, v in self._alias_map.items()}
            module_ids = self._registry.list()
            names = [reverse.get(mid, mid) for mid in module_ids]
        except Exception:
            logger.warning("Failed to list modules from registry")
            names = []
        return sorted(set(registered + names))

    def get_command(self, ctx: click.Context, cmd_name: str) -> click.Command | None:
        # Check built-in commands first
        if cmd_name in self.commands:
            return self.commands[cmd_name]

        # Check cache
        if cmd_name in self._module_cache:
            return self._module_cache[cmd_name]

        # Resolve alias → canonical module_id
        self._build_alias_map()
        module_id = self._alias_map.get(cmd_name, cmd_name)

        # Look up in descriptor cache (populated during alias map build) or registry
        module_def = self._descriptor_cache.get(module_id)
        if module_def is None:
            module_def = self._registry.get_definition(module_id)
        if module_def is None:
            return None

        cmd = build_module_command(
            module_def,
            self._executor,
            help_text_max_length=self._help_text_max_length,
            cmd_name=cmd_name,
            extensions_root=self._extensions_root,
            print_result=self._print_result,
            on_result=self._on_result,
            on_error=self._on_error,
            exit_codes=self._exit_codes,
            exit=self._exit,
            error_stream=self._error_stream,
            extra_input=self._extra_input,
            host_config=self._host_config,
        )
        self._module_cache[cmd_name] = cmd
        return cmd


class GroupedModuleGroup(LazyModuleGroup):
    """Extended LazyModuleGroup that organises modules into named groups."""

    def __init__(self, **kwargs: Any) -> None:
        from apcore_kit.cli.exposure import ExposureFilter

        exposure_filter = kwargs.pop("exposure_filter", None)
        super().__init__(**kwargs)
        self._exposure_filter: ExposureFilter = exposure_filter or ExposureFilter()
        self._group_map: dict[str, dict[str, tuple[str, Any]]] = {}
        self._top_level_modules: dict[str, tuple[str, Any]] = {}
        self._group_cache: dict[str, _LazyGroup] = {}
        self._group_map_built: bool = False
        # Names that business modules MUST NOT claim. Default mirrors the
        # static :data:`RESERVED_GROUP_NAMES` constant (= {"apcli"}); when
        # ``create_cli`` is invoked with ``builtin_group_name`` overridden,
        # the factory replaces this with ``frozenset({apcli_cfg.name})``
        # so the collision check fires against the renamed group too.
        self._reserved_group_names: frozenset[str] = RESERVED_GROUP_NAMES

    @staticmethod
    def _resolve_group(module_id: str, descriptor: Any) -> tuple[str | None, str]:
        """Determine (group, command_name) for a module from its display overlay."""
        if not module_id:
            logger.warning("Empty module_id encountered in _resolve_group")
            return (None, "")

        display = _get_display(descriptor)
        cli_display = display.get("cli") or {}
        explicit_group = cli_display.get("group")

        if isinstance(explicit_group, str) and explicit_group != "":
            return (explicit_group, cli_display.get("alias") or module_id)
        if explicit_group == "":
            return (None, cli_display.get("alias") or module_id)

        cli_name = cli_display.get("alias") or module_id
        if "." in cli_name:
            group, _, cmd = cli_name.partition(".")
            return (group, cmd)
        return (None, cli_name)

    def _build_group_map(self) -> None:
        """Build the group map from registry modules.

        Applies the exposure filter before building groups — hidden modules are
        excluded from --help and tab-completion but remain invocable via exec.

        FE-13 §4.10: rejects modules whose explicit group name, dotted-ID
        auto-extracted group, or top-level CLI name is ``apcli`` (reserved).
        Rejection is a hard :class:`click.UsageError` — exit 2 at import time.
        """
        if self._group_map_built:
            return
        try:
            self._build_alias_map()
            for module_id in self._registry.list():
                descriptor = self._descriptor_cache.get(module_id)
                if descriptor is None:
                    continue
                # Skip modules that should not appear as CLI commands (FE-12).
                if not self._exposure_filter.is_exposed(module_id):
                    continue
                group, cmd = self._resolve_group(module_id, descriptor)
                # FE-13: reserved-name enforcement covers all three collision
                # shapes — explicit group, auto-grouped from dotted module_id,
                # and top-level CLI name. Raised as UsageError so Click exits
                # with code 2 per spec §7 FR-13-09. UsageError must propagate
                # past the below try/except so test fixtures and live CLI see
                # the intended failure path.
                if group is not None and group in self._reserved_group_names:
                    raise click.UsageError(
                        f"Module '{module_id}': group name '{group}' is reserved. "
                        f"Use a different CLI alias or set display.cli.group to another value."
                    )
                if group is None and cmd in self._reserved_group_names:
                    raise click.UsageError(
                        f"Module '{module_id}': top-level CLI name '{cmd}' is reserved. Use a different CLI alias."
                    )
                if group is None:
                    self._top_level_modules[cmd] = (module_id, descriptor)
                elif not re.fullmatch(r"[a-z][a-z0-9_-]*", group):
                    logger.warning(
                        "Module '%s': group name '%s' is not shell-safe — treating as top-level.",
                        module_id,
                        group,
                    )
                    self._top_level_modules[cmd] = (module_id, descriptor)
                else:
                    self._group_map.setdefault(group, {})[cmd] = (module_id, descriptor)
            self._group_map_built = True
        except click.UsageError:
            raise
        except Exception:
            # Transient registry errors — allow retry on next call.
            logger.warning("Failed to build group map")

    def list_commands(self, ctx: click.Context) -> list[str]:
        self._build_group_map()
        # Registered root commands (post-FE-13: `apcli` group + deprecation
        # shims + caller extras). Hidden entries (e.g. the apcli group when
        # mode=none) are filtered out so tab-completion matches --help.
        registered = [name for name, cmd in self.commands.items() if not cmd.hidden]
        group_names = list(self._group_map.keys())
        top_names = list(self._top_level_modules.keys())
        return sorted(set(registered + group_names + top_names))

    def get_command(self, ctx: click.Context, cmd_name: str) -> click.Command | None:
        # Check built-in commands first
        if cmd_name in self.commands:
            return self.commands[cmd_name]

        self._build_group_map()

        # Check group cache
        if cmd_name in self._group_cache:
            return self._group_cache[cmd_name]

        # Check if it's a group
        if cmd_name in self._group_map:
            grp = _LazyGroup(
                members=self._group_map[cmd_name],
                executor=self._executor,
                help_text_max_length=self._help_text_max_length,
                extensions_root=self._extensions_root,
                print_result=self._print_result,
                on_result=self._on_result,
                host_config=self._host_config,
                name=cmd_name,
            )
            self._group_cache[cmd_name] = grp
            return grp

        # Check top-level modules
        if cmd_name in self._top_level_modules:
            if cmd_name in self._module_cache:
                return self._module_cache[cmd_name]
            _, descriptor = self._top_level_modules[cmd_name]
            cmd = build_module_command(
                descriptor,
                self._executor,
                help_text_max_length=self._help_text_max_length,
                cmd_name=cmd_name,
                extensions_root=self._extensions_root,
                print_result=self._print_result,
                on_result=self._on_result,
                on_error=self._on_error,
                exit_codes=self._exit_codes,
                exit=self._exit,
                error_stream=self._error_stream,
                extra_input=self._extra_input,
                host_config=self._host_config,
            )
            self._module_cache[cmd_name] = cmd
            return cmd

        return None

    def format_help(self, ctx: click.Context, formatter: click.HelpFormatter) -> None:
        self._build_group_map()
        self.format_usage(ctx, formatter)
        if self.help:
            formatter.write_paragraph()
            formatter.write(self.help)

        # Options section
        opts = []
        for p in self.get_params(ctx):
            rv = p.get_help_record(ctx)
            if rv is not None:
                opts.append(rv)
        if opts:
            with formatter.section("Options"):
                formatter.write_dl(opts)

        # Commands section. Post-FE-13, all apcore-cli built-ins live under
        # the `apcli` group — at root we only show non-hidden registered
        # commands (the apcli group itself when visible, help, and any
        # user-added extras via extra_commands / add_command).
        cmd_records = []
        for name in sorted(self.commands):
            cmd = self.commands[name]
            if cmd is None or cmd.hidden:
                continue
            cmd_records.append((name, cmd.get_short_help_str()))
        if cmd_records:
            with formatter.section("Commands"):
                formatter.write_dl(cmd_records)

        # Modules section (top-level)
        if self._top_level_modules:
            module_records = []
            for name in sorted(self._top_level_modules.keys()):
                _, descriptor = self._top_level_modules[name]
                desc = getattr(descriptor, "description", "") or ""
                module_records.append((name, desc))
            with formatter.section("Modules"):
                formatter.write_dl(module_records)

        # Groups section (business-module-derived groups only — the `apcli`
        # reserved group was rejected in _build_group_map, so filtering here
        # is defensive rather than load-bearing).
        if self._group_map:
            group_records = []
            for group_name in sorted(self._group_map.keys()):
                count = len(self._group_map[group_name])
                suffix = "s" if count != 1 else ""
                group_records.append((group_name, f"({count} command{suffix})"))
            if group_records:
                with formatter.section("Groups"):
                    formatter.write_dl(group_records)

        # Footer hints for discoverability
        formatter.write_paragraph()
        formatter.write(
            "Use --help --all-options to show all options (including built-in options).\n"
            "Use --help --man to display a formatted man page."
        )


# Error code mapping from apcore error codes to CLI exit codes. Single source
# of truth lives in exit_codes so the dispatch paths that map by wire code and
# exit_code_for_error cannot drift apart.
_ERROR_CODE_MAP = APCORE_ERROR_CODE_MAP


# D9-005: format_preflight_result and _first_failed_exit_code moved to
# apcore_kit.cli.validate to mirror apcore-cli-rust/src/validate.rs split.
# Re-imported here for back-compat with legacy callers that did
# ``from apcore_kit.cli.cli import format_preflight_result``.
from apcore_kit.cli.validate import (  # noqa: E402
    first_failed_exit_code as _first_failed_exit_code,
)
from apcore_kit.cli.validate import (  # noqa: E402
    format_preflight_result,
)


def _emit_error_json(e: Exception, exit_code: int, file: Any = None) -> None:
    """Emit structured JSON error for AI agents (stderr unless overridden)."""
    _emit_error_json_impl(e, exit_code, file)


def _emit_error_tty(e: Exception, exit_code: int, file: Any = None) -> None:
    """Emit human-readable error with guidance fields (stderr unless overridden)."""
    _emit_error_tty_impl(e, exit_code, file)


def _get_module_id(module_def: ModuleDescriptor) -> str:
    """Get the canonical module ID, falling back to module_id."""
    cid = getattr(module_def, "canonical_id", None)
    if isinstance(cid, str):
        return cid
    return module_def.module_id


def _check_sandbox_options(*, sandbox: bool, trace: bool, strategy: str | None, stream: bool, dry_run: bool) -> None:
    if sandbox and not dry_run and (trace or strategy is not None or stream):
        raise InvalidCliInputError("--sandbox cannot be combined with --trace, --stream, or --strategy.")


def _strict_stream_opener(
    executor: Any,
    *,
    strict_stream: bool,
    sandbox: bool,
    trace: bool,
    strategy: str | None,
    dry_run: bool,
) -> Callable[..., Any] | None:
    if not strict_stream or dry_run:
        return None
    if sandbox or trace or strategy is not None:
        raise InvalidCliInputError("--strict-stream cannot be combined with --sandbox, --trace, or --strategy.")
    opener = (
        getattr(executor, "stream_with_completion", None)
        if inspect.getattr_static(executor, "stream_with_completion", None) is not None
        else None
    )
    if not callable(opener):
        raise InvalidCliInputError("--strict-stream requires an executor with stream completion support.")
    return opener


def _invocation_context(executor: Any, *, sandbox: bool) -> Context | None:
    context = _cli_acl_context()
    if not sandbox and getattr(executor, "is_governed", None) is True:
        context = (context if context is not None else Context.create()).with_audit_diagnostic_capture()
    return context


def _run_strict_stream(
    opener: Callable[..., Any], module_id: str, inputs: dict[str, Any], context: Context | None, *, print_result: bool
) -> dict[str, Any]:
    """Emit each JSONL chunk and return only after successful completion."""

    async def run() -> dict[str, Any]:
        async with aclosing(opener(module_id, inputs, context)) as execution:
            async for chunk in execution.chunks:
                if print_result:
                    click.echo(json.dumps(chunk, default=str))
                    sys.stdout.flush()
            completion = await execution.completion()
        output = completion.output
        if completion.reason != "completed" or not isinstance(output, dict):
            raise ModuleError(completion.error_code or "MODULE_EXECUTE_ERROR", "Stream did not complete")
        allowed_skips = {"not_configured", "no_match", "strategy_skipped"}
        for outcome, code, message in (
            (completion.output_validation, "SCHEMA_VALIDATION_ERROR", "Stream output validation failed"),
            (completion.middleware_after, "MODULE_EXECUTE_ERROR", "Stream after-middleware failed"),
        ):
            if outcome.status != "passed" and not (outcome.status == "skipped" and outcome.reason in allowed_skips):
                raise ModuleError(code, message)
        return output

    return asyncio.run(run())


def _run_stream(
    executor: Any, module_id: str, inputs: dict[str, Any], context: Context | None, *, print_result: bool
) -> None:
    async def run() -> None:
        stream = executor.stream(module_id, inputs, context) if context is not None else executor.stream(module_id, inputs)
        chunks = 0
        async for chunk in stream:
            chunks += 1
            if print_result:
                click.echo(json.dumps(chunk, default=str))
                sys.stdout.flush()
            if sys.stderr.isatty():
                click.echo(f"\rStreaming {module_id}... ({chunks} chunks)", err=True, nl=False)
        if sys.stderr.isatty():
            click.echo("", err=True)

    asyncio.run(run())


def build_module_command(
    module_def: ModuleDescriptor,
    executor: Executor,
    help_text_max_length: int = 1000,
    cmd_name: str | None = None,
    extensions_root: str | None = None,
    *,
    host_config: bool = True,
    print_result: bool = True,
    on_result: Callable[[Any, str], None] | None = None,
    on_error: Callable[[ModuleErrorContext], None] | None = None,
    exit_codes: Mapping[str, int] | None = None,
    exit: Callable[[int], None] | None = None,
    error_stream: ErrorStream = None,
    extra_input: Mapping[str, Any] | Callable[[], Mapping[str, Any]] | None = None,
) -> click.Command:
    """Build a Click command from an apcore module definition.

    Generates Click options from the module's input_schema, wires up
    STDIN input collection, schema validation, approval gating,
    execution, audit logging, and output formatting. For a successful
    non-streaming call, ``print_result`` controls stdout and ``on_result``
    receives the raw result and canonical module ID.

    Embedded hosts can own the failure path with ``on_error`` (receives a
    :class:`ModuleErrorContext`), ``exit_codes`` (apcore code -> host code),
    ``exit`` (replace the exit action), ``error_stream`` (``"stdout"`` for
    agent contracts), and ``extra_input`` (host-injected input merged before
    validation).
    """
    # Resolve display overlay fields (§5.13)
    display = _get_display(module_def)
    cli_display = display.get("cli") or {}

    raw_schema = getattr(module_def, "input_schema", None)
    module_id = _get_module_id(module_def)
    # cmd_name is the user-facing name (alias or module_id)
    effective_cmd_name: str = cmd_name or cli_display.get("alias") or module_id
    cmd_help: str = cli_display.get("description") or module_def.description

    # Defensively convert Pydantic model class to dict
    if raw_schema is None:
        input_schema: dict = {}
    elif isinstance(raw_schema, dict):
        input_schema = raw_schema
    elif hasattr(raw_schema, "model_json_schema"):
        # Pydantic v2 BaseModel class
        input_schema = raw_schema.model_json_schema()
    elif hasattr(raw_schema, "schema"):
        # Pydantic v1 BaseModel class
        input_schema = raw_schema.schema()
    else:
        input_schema = {}

    if input_schema.get("properties"):
        try:
            resolved_schema = resolve_refs(input_schema, max_depth=32, module_id=module_id)
        except SystemExit:
            raise
        except (CircularRefError, MaxDepthExceededError) as e:
            # D10-003: translate typed circular/depth errors to the documented
            # exit 48 contract. Mirrors the schema_parser flag-collision path
            # (schema_parser.py:111) and matches Rust/TS exit codes.
            handle_module_error(
                e,
                module_id=module_id,
                on_error=on_error,
                exit_codes=exit_codes,
                exit=exit,
                error_stream=error_stream,
                explicit_code=EXIT_SCHEMA_CIRCULAR_REF,
            )
        except UnresolvableRefError as e:
            # D10-003: translate unresolvable $ref errors to exit 45.
            handle_module_error(
                e,
                module_id=module_id,
                on_error=on_error,
                exit_codes=exit_codes,
                exit=exit,
                error_stream=error_stream,
                explicit_code=EXIT_SCHEMA_VALIDATION_ERROR,
            )
        except RefResolverError as e:
            # Unknown subclasses of RefResolverError fall through to the
            # generic schema-validation exit code rather than leaking a
            # traceback. Mirrors TS resolveRefs catch-all.
            handle_module_error(
                e,
                module_id=module_id,
                on_error=on_error,
                exit_codes=exit_codes,
                exit=exit,
                error_stream=error_stream,
            )
        except Exception as e:
            logger.warning("Failed to resolve $refs in schema for '%s', using raw schema: %s", module_id, e)
            resolved_schema = input_schema
    else:
        resolved_schema = input_schema

    try:
        schema_options = schema_to_click_options(resolved_schema, max_help_length=help_text_max_length)
        positionals = build_positionals(resolved_schema, schema_options)
    except ValueError as e:
        click.echo(f"Error: Module '{module_id}' schema error: {e}", err=True)
        exit_with(2)

    def callback(**kwargs: Any) -> None:
        # Separate built-in options from schema-generated kwargs
        stdin_input = kwargs.pop("input", None)
        auto_approve = kwargs.pop("yes", False)
        large_input = kwargs.pop("large_input", False)
        max_input_bytes = kwargs.pop("max_input_bytes", None)
        output_format = kwargs.pop("format", None)
        output_fields = kwargs.pop("fields", None)
        sandbox_flag = kwargs.pop("sandbox", False)
        dry_run = kwargs.pop("dry_run", False)
        trace_flag = kwargs.pop("trace", False)
        stream_flag = kwargs.pop("stream", False)
        strict_stream = kwargs.pop("strict_stream", False)
        strategy_name = kwargs.pop("strategy", None)
        approval_timeout = kwargs.pop("approval_timeout", None)
        governed = getattr(executor, "is_governed", None) is True

        def invoke(call: Callable[..., Any], *args: Any, **options: Any) -> Any:
            with invocation_approval(module_id, auto_approve=auto_approve, timeout=approval_timeout):
                return call(*args, **options)

        approval_token = kwargs.pop("approval_token", None)

        merged: dict[str, Any] = {}
        context: Context | None = None
        preflight_exit_code = None
        audit_start = time.monotonic()
        try:
            strict_opener = _strict_stream_opener(
                executor,
                strict_stream=strict_stream,
                sandbox=sandbox_flag,
                trace=trace_flag,
                strategy=strategy_name,
                dry_run=dry_run,
            )
            _check_sandbox_options(
                sandbox=sandbox_flag, trace=trace_flag, strategy=strategy_name, stream=stream_flag, dry_run=dry_run
            )
            # Decode property and document inputs with the same byte limit.
            merge_positionals(kwargs, positionals)
            input_limit = resolve_input_limit(large_input, max_input_bytes, host_config=host_config)
            structured, structured_defaults = extract_structured_flags(kwargs, schema_options, input_limit)
            merged = {**structured_defaults, **_merge_module_input(stdin_input, kwargs, input_limit), **structured}

            # 2. Reconvert enum values to original types
            merged = reconvert_enum_values(merged, schema_options)

            # 2b. Host-injected input (program-level flags, envelope fields).
            if extra_input is not None:
                injected = extra_input() if callable(extra_input) else extra_input
                if not isinstance(injected, Mapping):
                    raise InvalidCliInputError("extra_input must resolve to a mapping")
                merged.update(dict(injected))

            # -- Dry-run: preflight validation only, no execution --
            if dry_run:
                _acl_ctx = _cli_acl_context()
                if _acl_ctx is not None:
                    preflight = executor.validate(module_id, merged, _acl_ctx)
                else:
                    preflight = executor.validate(module_id, merged)
                format_preflight_result(preflight, output_format)
                # --trace --dry-run: show which pipeline steps would run
                if trace_flag and hasattr(preflight, "checks"):
                    click.echo("\nPipeline preview (dry-run):", err=True)
                    _pure_steps = {
                        "context_creation",
                        "call_chain_guard",
                        "module_lookup",
                        "acl_check",
                        "input_validation",
                    }
                    _all_steps = [
                        "context_creation",
                        "call_chain_guard",
                        "module_lookup",
                        "acl_check",
                        "approval_gate",
                        "middleware_before",
                        "input_validation",
                        "execute",
                        "output_validation",
                        "middleware_after",
                        "return_result",
                    ]
                    for s in _all_steps:
                        if s in _pure_steps:
                            click.echo(f"  \u2713 {s:<24} (pure — would execute)", err=True)
                        else:
                            click.echo(f"  \u25cb {s:<24} (impure — skipped in dry-run)", err=True)
                preflight_exit_code = 0 if preflight.valid else _first_failed_exit_code(preflight)
                return

            # 3. Validate against schema (if schema has properties)
            if (sandbox_flag or not governed) and resolved_schema.get("properties"):
                try:
                    jsonschema.validate(merged, resolved_schema)
                except jsonschema.ValidationError as ve:
                    from apcore_kit.cli.security.sandbox import SchemaValidationError

                    raise SchemaValidationError(f"Validation failed for '{ve.path}': {ve.message}.") from ve

            # -- Inject approval token if provided --
            if approval_token:
                merged["_approval_token"] = approval_token

            # 4. Check approval gate.
            #
            # §4.10: `--sandbox` executes in a subprocess that never sees the
            # attached ACL, so the access decision is reached here, in the
            # parent, before the spawn — and its `approval: required` is
            # unioned with the annotation so one rule demands a human on every
            # path. `Sandbox.execute` re-checks the deny half as a backstop for
            # direct API callers; `check_access` is a pure query, so asking
            # twice costs nothing and executes nothing.
            _acl_approval = False
            if sandbox_flag:
                if not host_config:
                    raise InvalidCliInputError("--sandbox requires CLI host assembly")
                if governed and not has_matching_sandbox_acl(executor, get_cli_acl()):
                    raise InvalidCliInputError("--sandbox requires a CLI-owned governed Executor")
                _acl_approval = _enforce_acl_for_unguarded_path(module_id, _cli_acl_context(), arguments=merged)
            if sandbox_flag or not governed:
                check_approval(
                    module_def,
                    auto_approve,
                    timeout=approval_timeout,
                    acl_requires_approval=_acl_approval,
                )

            # 5. Execute (optionally sandboxed)
            context = _invocation_context(executor, sandbox=sandbox_flag)

            if strict_opener is not None:
                result = invoke(_run_strict_stream, strict_opener, module_id, merged, context, print_result=print_result)
                if on_result is not None:
                    on_result(result, module_id)
                audit_logger = get_audit_logger() if host_config else None
                if audit_logger is not None:
                    duration_ms = int((time.monotonic() - audit_start) * 1000)
                    audit_logger.log_execution(module_id, merged, "success", 0, duration_ms)
                emit_audit_diagnostic(context.audit_diagnostic if context is not None else None)
                return

            # -- Streaming execution --
            if stream_flag:
                # Streaming always outputs JSONL; --format table is ignored (spec §3.6.2)
                if output_format == "table":
                    logger.warning("Streaming mode always outputs JSONL; --format table is ignored.")

                annotations = getattr(module_def, "annotations", None)
                is_streaming = getattr(annotations, "streaming", False)
                if not is_streaming:
                    logger.warning(
                        "Module '%s' does not declare streaming support. Falling back to standard execution.",
                        module_id,
                    )

                if is_streaming and hasattr(executor, "stream"):

                    invoke(_run_stream, executor, module_id, merged, context, print_result=print_result)
                    duration_ms = int((time.monotonic() - audit_start) * 1000)
                    audit_logger = get_audit_logger() if host_config else None
                    if audit_logger is not None:
                        audit_logger.log_execution(module_id, merged, "success", 0, duration_ms)
                    emit_audit_diagnostic(context.audit_diagnostic if context is not None else None)
                    return
                # else: fall through to normal execution

            # -- Traced execution --
            if trace_flag and hasattr(executor, "call_with_trace"):
                warn_if_acl_bypassed(strategy_name)
                _acl_ctx = context
                if _acl_ctx is not None:
                    result, trace = invoke(
                        executor.call_with_trace,
                        module_id,
                        merged,
                        _acl_ctx,
                        strategy=strategy_name,
                    )
                else:
                    result, trace = invoke(
                        executor.call_with_trace,
                        module_id,
                        merged,
                        strategy=strategy_name,
                    )
                duration_ms = int((time.monotonic() - audit_start) * 1000)

                # Print result (before audit so a formatter raise doesn't double-log)
                if output_format == "json" or not sys.stdout.isatty():
                    if print_result:
                        # Merge _trace into JSON output
                        trace_data = {
                            "strategy": trace.strategy_name,
                            "total_duration_ms": trace.total_duration_ms,
                            "success": trace.success,
                            "steps": [
                                {
                                    "name": s.name,
                                    "duration_ms": s.duration_ms,
                                    "skipped": s.skipped,
                                    **({"skip_reason": s.skip_reason} if s.skipped else {}),
                                }
                                for s in trace.steps
                            ],
                        }
                        if isinstance(result, dict):
                            output = {**result, "_trace": trace_data}
                        else:
                            output = {"result": result, "_trace": trace_data}
                        click.echo(json.dumps(output, indent=2, default=str))
                else:
                    if print_result:
                        format_exec_result(result, output_format, fields=output_fields)
                    # Print trace to stderr
                    step_count = len(trace.steps)
                    click.echo(
                        f"\nPipeline Trace (strategy: {trace.strategy_name}, "
                        f"{step_count} steps, {trace.total_duration_ms:.1f}ms)",
                        err=True,
                    )
                    for s in trace.steps:
                        if s.skipped:
                            sym = "\u25cb"
                            dur = "\u2014"
                            reason = f"  skipped ({s.skip_reason or 'n/a'})"
                        else:
                            sym = "\u2713"
                            dur = f"{s.duration_ms:.1f}ms"
                            reason = ""
                        click.echo(f"  {sym} {s.name:<24} {dur:>8}{reason}", err=True)

                if on_result is not None:
                    on_result(result, module_id)

                # Audit after formatting — formatter raise will not produce a
                # duplicate success+error pair
                audit_logger = get_audit_logger() if host_config else None
                if audit_logger is not None:
                    audit_logger.log_execution(module_id, merged, "success", 0, duration_ms)
                emit_audit_diagnostic(context.audit_diagnostic if context is not None else None)
                return

            # -- Standard execution (with optional strategy) --
            sandbox = Sandbox(enabled=sandbox_flag).with_extensions_root(extensions_root)
            _acl_ctx = context
            if strategy_name and hasattr(executor, "call_with_trace"):
                warn_if_acl_bypassed(strategy_name)
                if _acl_ctx is not None:
                    result, _trace = invoke(
                        executor.call_with_trace,
                        module_id,
                        merged,
                        _acl_ctx,
                        strategy=strategy_name,
                    )
                else:
                    # Strategy requires call_with_trace to pass strategy param
                    result, _trace = invoke(
                        executor.call_with_trace,
                        module_id,
                        merged,
                        strategy=strategy_name,
                    )
                if strategy_name != "standard" and sys.stderr.isatty():
                    click.echo(
                        f"Warning: Using '{strategy_name}' strategy.",
                        err=True,
                    )
            else:
                if strategy_name and not hasattr(executor, "call_with_trace"):
                    logger.warning(
                        "--strategy '%s' requested but executor does not support call_with_trace; "
                        "using default pipeline.",
                        strategy_name,
                    )
                result = invoke(sandbox.execute, module_id, merged, executor, _acl_ctx)
            duration_ms = int((time.monotonic() - audit_start) * 1000)

            # 6. Format and print result (before audit so a formatter raise doesn't
            #    produce a spurious success entry followed by an error entry)
            if print_result:
                format_exec_result(result, output_format, fields=output_fields)
            if on_result is not None:
                on_result(result, module_id)

            # 7. Audit log (success) — only reached if formatting did not raise
            audit_logger = get_audit_logger() if host_config else None
            if audit_logger is not None:
                audit_logger.log_execution(module_id, merged, "success", 0, duration_ms)
            emit_audit_diagnostic(context.audit_diagnostic if context is not None else None)

        except SystemExit:
            raise
        except (Exception, KeyboardInterrupt) as e:
            audit = context.audit_diagnostic if context is not None else None
            if isinstance(e, KeyboardInterrupt) and audit is None:
                click.echo("Execution cancelled.", err=True)
                (exit or exit_with)(130)
                raise SystemExit(130) from e
            # Audit log (error)
            audit_logger = get_audit_logger() if host_config else None
            if audit_logger is not None:
                duration_ms = int((time.monotonic() - audit_start) * 1000)
                try:
                    audit_logger.log_execution(
                        module_id, merged, "error", resolve_exit_code(e, exit_codes, audit=audit), duration_ms
                    )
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
            if preflight_exit_code is not None:
                (exit or exit_with)(preflight_exit_code)
                raise SystemExit(preflight_exit_code)

    # Build the command with schema-generated options + built-in options
    _epilog_parts: list[str] = []
    if not _all_options_help:
        _epilog_parts.append("Use --all-options to show all options (including built-in options).")
    if _docs_url:
        _epilog_parts.append(f"Docs: {_docs_url}/commands/{module_id}")
    _epilog = "\n".join(_epilog_parts) if _epilog_parts else None
    cmd = click.Command(
        name=effective_cmd_name,
        help=cmd_help,
        callback=callback,
        epilog=_epilog,
    )

    # Add built-in options (hidden unless --all-options is passed with --help)
    _hide = not _all_options_help
    cmd.params.append(
        click.Option(
            ["--input"],
            default=None,
            help="Read JSON input from a file path, or use '-' to read from stdin pipe.",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--yes", "-y"],
            is_flag=True,
            default=False,
            help="Skip interactive approval prompts (for scripts and CI).",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--large-input"],
            is_flag=True,
            default=False,
            help="Disable the byte limit for stdin and JSON files.",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--max-input-bytes"],
            type=click.IntRange(min=1, max=9_007_199_254_740_991),
            help="Maximum bytes per stdin or JSON file input (default 10 MiB).",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--format"],
            type=click.Choice(["json", "table", "csv", "yaml", "jsonl"]),
            default=None,
            help="Output format: json, table, csv, yaml, jsonl.",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--fields"],
            default=None,
            help="Comma-separated dot-paths to select from the result (e.g., 'status,data.count').",
            hidden=_hide,
        )
    )
    # --sandbox is always hidden (not yet implemented)
    cmd.params.append(
        click.Option(
            ["--sandbox"],
            is_flag=True,
            default=False,
            help="Run module in an isolated subprocess with restricted filesystem and env access.",
            hidden=True,
        )
    )
    cmd.params.append(
        click.Option(
            ["--dry-run"],
            is_flag=True,
            default=False,
            help="Run preflight checks without executing the module. Shows validation results.",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--trace"],
            is_flag=True,
            default=False,
            help="Show execution pipeline trace with per-step timing after the result.",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--stream"],
            is_flag=True,
            default=False,
            help="Stream module output as JSONL (one JSON object per line, flushed immediately).",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--strict-stream"],
            is_flag=True,
            default=False,
            help="Stream JSONL and require successful pipeline completion.",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--strategy"],
            type=click.Choice(["standard", "internal", "testing", "performance", "minimal"]),
            default=None,
            help="Execution pipeline strategy: standard (default), internal, testing, performance.",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--approval-timeout"],
            type=int,
            default=None,
            help="Override approval prompt timeout in seconds (default: 60).",
            hidden=_hide,
        )
    )
    cmd.params.append(
        click.Option(
            ["--approval-token"],
            default=None,
            help="Resume a pending approval with the given token (for async approval flows).",
            hidden=_hide,
        )
    )

    # Guard: schema property names must not collide with built-in option names.
    _reserved = {
        "input",
        "yes",
        "large_input",
        "max_input_bytes",
        "format",
        "fields",
        "sandbox",
        "all_options",
        "dry_run",
        "trace",
        "stream",
        "strict_stream",
        "strategy",
        "approval_timeout",
        "approval_token",
    }
    for opt in schema_options:
        if opt.name in _reserved:
            click.echo(
                f"Error: Module '{module_id}' schema property '{opt.name}' conflicts "
                f"with a reserved CLI option name. Rename the property.",
                err=True,
            )
            (exit or exit_with)(EXIT_INVALID_INPUT)
            raise SystemExit(EXIT_INVALID_INPUT)

    # Add schema-generated options
    cmd.params.extend(schema_options)
    cmd.params.extend(argument for argument, _ in positionals)

    return cmd


def validate_module_id(module_id: str) -> None:
    """Validate module ID format and length.

    Length limit tracks PROTOCOL_SPEC §2.7 EBNF constraint #1 — bumped from
    128 to 192 in spec 1.6.0-draft to accommodate Java/.NET deep-namespace
    FQN-derived IDs. Filesystem-safe (192 + len('.binding.yaml')=205 < 255).
    """
    try:
        _assert_valid_module_id(module_id)
    except InvalidCliInputError as error:
        click.echo(f"Error: {error}", err=True)
        exit_with(EXIT_INVALID_INPUT)


def _assert_valid_module_id(module_id: str) -> None:
    if len(module_id) > 192:
        raise InvalidCliInputError(f"Invalid module ID format: '{module_id}'. Maximum length is 192 characters.")
    if not re.fullmatch(r"[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*", module_id):
        raise InvalidCliInputError(f"Invalid module ID format: '{module_id}'.")


def collect_input(
    stdin_flag: str | None,
    cli_kwargs: dict[str, Any],
    large_input: bool = False,
) -> dict[str, Any]:
    """Collect and merge input from STDIN, a file path, and CLI flags.

    ``stdin_flag`` accepts three forms:
      * ``None`` or empty — use CLI kwargs only.
      * ``"-"`` — read JSON from STDIN (10 MB cap unless ``large_input``).
      * any other string — treat as a file path; open and read JSON.

    CLI flags override STDIN/file values for duplicate keys.
    """
    try:
        return _read_module_input(stdin_flag, cli_kwargs, large_input)
    except InvalidCliInputError as error:
        click.echo(f"Error: {error}", err=True)
        exit_with(EXIT_INVALID_INPUT)


def _read_module_input(
    stdin_flag: str | None,
    cli_kwargs: dict[str, Any],
    large_input: bool = False,
    max_input_bytes: int | None = None,
    *,
    host_config: bool = True,
) -> dict[str, Any]:
    return _merge_module_input(stdin_flag, cli_kwargs, resolve_input_limit(large_input, max_input_bytes, host_config=host_config))


def _merge_module_input(
    stdin_flag: str | None,
    cli_kwargs: dict[str, Any],
    input_limit: int | None,
) -> dict[str, Any]:
    # Remove None values from CLI kwargs
    cli_kwargs_non_none = {k: v for k, v in cli_kwargs.items() if v is not None}

    if not stdin_flag:
        return cli_kwargs_non_none

    from_stdin = stdin_flag == "-"
    source_label = "STDIN" if from_stdin else f"--input file '{stdin_flag}'"
    raw = read_input_text(stdin_flag, source_label, input_limit)
    if not raw:
        return cli_kwargs_non_none

    try:
        stdin_data = json.loads(raw)
    except json.JSONDecodeError as error:
        raise InvalidCliInputError(f"{source_label} does not contain valid JSON: {error.msg}.") from error

    if not isinstance(stdin_data, dict):
        raise InvalidCliInputError(f"{source_label} JSON must be an object, got {type(stdin_data).__name__}.")

    # CLI flags override STDIN/file for duplicate keys
    return {**stdin_data, **cli_kwargs_non_none}
