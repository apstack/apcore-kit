"""apcore-cli factory — `create_cli` lives here so it can be imported as a
library without pulling in `__main__`'s entry-point semantics (FE-01).

This module was extracted from `__main__.py` per audit finding D9 (parallel_impl)
so that downstream projects can `from apcore_kit.cli import create_cli` (or
`from apcore_kit.cli.factory import create_cli`) without importing the binary
entry-point script module.
"""

from __future__ import annotations

import logging
import os
import sys
from collections.abc import Callable, Mapping
from functools import partial
from typing import Any

import click

from apcore_kit import __version__

from apcore_kit.cli.acl_cmd import register_acl_command
from apcore_kit.cli.acl_loader import (
    acl_file_for_root,
    build_identity,
    load_cli_acl,
    resolve_acl_root,
    resolve_audit_settings,
    set_cli_acl,
    set_cli_identity,
)
from apcore_kit.cli.builtin_group import ApcliGroup
from apcore_kit.cli.cli import GroupedModuleGroup, set_audit_logger, set_verbose_help
from apcore_kit.cli.config import ConfigResolver, register_config_namespace
from apcore_kit.cli.discovery import (
    register_describe_command,
    register_exec_command,
    register_list_command,
    register_validate_command,
)
from apcore_kit.cli.exit import exit_with
from apcore_kit.cli.exposure import ExposureFilter
from apcore_kit.cli.init_cmd import register_init_command
from apcore_kit.cli.security.audit import AuditLogger
from apcore_kit.cli.shell import (
    configure_man_help,
    register_completion_command,
)
from apcore_kit.cli.strategy import register_pipeline_command
from apcore_kit.cli.system_cmd import (
    _system_modules_available,
    register_config_command,
    register_disable_command,
    register_enable_command,
    register_health_command,
    register_reload_command,
    register_usage_command,
)

logger = logging.getLogger("apcore_kit.cli")

EXIT_CONFIG_NOT_FOUND = 47


def _has_all_options_flag(argv: list[str] | None = None) -> bool:
    """Check if --all-options is present in argv (pre-parse, before Click)."""
    args = argv if argv is not None else sys.argv[1:]
    return "--all-options" in args


def create_cli(
    extensions_dir: str | None = None,
    prog_name: str | None = None,
    commands_dir: str | None = None,
    binding_path: str | None = None,
    registry: Any | None = None,
    executor: Any | None = None,
    extra_commands: list[Any] | None = None,
    app: Any | None = None,
    expose: dict | ExposureFilter | None = None,
    apcli: bool | dict | ApcliGroup | None = None,
    allowed_prefixes: list[str] | None = None,
    version: str | None = None,
    description: str | None = None,
    builtin_group_name: str = "apcli",
    acl: str | Any | None = None,
    *,
    _login_only: bool = False,
    host_config: bool = True,
    print_result: bool = True,
    on_result: Callable[[Any, str], None] | None = None,
    on_error: Callable[[Any], None] | None = None,
    exit_codes: Mapping[str, int] | None = None,
    exit: Callable[[int], None] | None = None,
    error_stream: Any = None,
    extra_input: Mapping[str, Any] | Callable[[], Mapping[str, Any]] | None = None,
) -> click.Group:
    """Create the CLI application.

    For successful non-streaming module calls, ``print_result`` controls stdout
    and ``on_result`` receives the raw result and canonical module ID. Embedded
    hosts can own the failure path with ``on_error``, ``exit_codes``,
    ``exit``, ``error_stream`` and ``extra_input``; see
    :func:`apcore_kit.cli.cli.build_module_command`.

    Args:
        host_config: Apply standalone defaults and host integrations. Set to
                     false with an in-memory registry for isolated command
                     projection and dispatch. Configure authorization and audit
                     on the supplied executor in that mode.
        extensions_dir: Override for extensions directory.
                        When None, resolves via ConfigResolver (env/file/default).
        prog_name: Name shown in help text and version output.
                   Defaults to the basename of sys.argv[0], so downstream projects
                   that install their own entry-point script get the correct name
                   automatically (e.g. ``mycli`` instead of ``apcore-cli``).
        commands_dir: Directory containing convention-based modules.
                      When set, scans for plain-function modules and registers
                      them via ConventionScanner (requires apcore-toolkit).
        binding_path: Path to binding.yaml file or directory for display resolution.
                      When set, applies DisplayResolver to convention-scanned modules
                      (requires apcore-toolkit).
        registry: Pre-populated apcore Registry instance. When provided, skips
                  filesystem discovery entirely. Useful for frameworks that register
                  modules at runtime (e.g. a host framework bridge).
        executor: Pre-built apcore Executor instance. When provided alongside
                  registry, skips Executor construction. If omitted but registry
                  is provided, an Executor is built from the given registry.
        extra_commands: Extra Click commands to add to the CLI root (FE-11 §3.11).
                        Names must not collide with the resolved built-in-group
                        name (default 'apcli'; see ``builtin_group_name``) or any
                        existing top-level command. Collisions with deprecation
                        shims are detected and raise ValueError. Note: BUILTIN_COMMANDS
                        was retired in v0.7.0; see cli.py for the retirement notice.
        app: APCore unified client (apcore >= 0.18.0). Mutually exclusive with
             registry/executor. When provided, registry and executor are extracted
             from app.registry and app.executor. Filesystem discovery is skipped
             if app.registry already has registered modules; otherwise discovery
             proceeds into app.registry. Note: ext_dir validation still runs when
             the app registry is empty (discovery fallthrough path).
        expose: Module exposure filter (FE-12). Accepts an ExposureFilter instance
                or a dict that ExposureFilter.from_config can parse.
        allowed_prefixes: Optional allowlist of module-path prefixes forwarded
                          to :meth:`apcore_kit.toolkit.RegistryWriter.write` when
                          registering convention-scanned or binding-loaded
                          modules. When set, ``resolve_target`` rejects any
                          ``target:`` path outside the listed prefixes
                          *before* calling ``importlib.import_module`` —
                          mitigates arbitrary-code-execution via forged
                          binding YAML (e.g. ``target: "os:system"``).
                          Mirrors the TypeScript SDK's ``allowedPrefixes``
                          option. Also settable from the CLI via the
                          repeatable ``--allowed-prefix`` flag (standalone
                          mode only).
        apcli: Built-in ``apcli`` group configuration (FE-13). Accepts:

               * ``True`` / ``False`` — shorthand for ``{mode: "all"}`` /
                 ``{mode: "none"}``.
               * A dict matching the ``ApcliConfig`` schema
                 (``{"mode": "...", "include": [...], "exclude": [...],
                 "disable_env": bool}``).
               * A pre-built :class:`~apcore_kit.cli.builtin_group.ApcliGroup`
                 instance (Tier 1 override; bypasses env var + yaml).
               * ``None`` — falls back to ``apcore.yaml``'s ``apcli:`` block,
                 then ``APCORE_CLI_APCLI`` env var, then auto-detect
                 (standalone → visible, embedded → hidden).
        builtin_group_name: Override the name of the built-in command group
                            (default ``"apcli"``). Downstream branded CLIs
                            that want their built-ins under a custom
                            namespace (e.g. ``mycorp-cli admin health``)
                            pass a different value here. Must match
                            ``/^[a-z][a-z0-9_-]*$/`` — non-empty, lowercase,
                            alphanumeric + ``_`` / ``-``. Invalid values
                            cause exit code 2. Note: env var
                            ``APCORE_CLI_APCLI`` and config keys ``apcli.*``
                            remain stable regardless of this rename — they
                            are apcore-cli-internal toggles, not user-facing.
                            Mirrors TS ``createCli({builtinGroupName})``.
                            Cross-SDK parity: 2026-05-08.
        acl: ACL governance source (FE-14 §4.1, tier 1). Accepts a **path**
             (file or directory, resolved with apcore's ``acl/global_acl.yaml``
             directory convention) or a pre-built ``apcore.ACL`` instance.
             ``None`` falls back to ``APCORE_ACL_ROOT``, then ``acl.root`` in
             ``apcore.yaml``, then ``./acl`` when it exists. A root that
             resolves to nothing attaches nothing — enforcement stays off and
             no default-deny ACL is synthesized. Discovery is **skipped**
             entirely when the caller supplied its own ``executor`` and passed
             no ``acl=``: an embedded host that built its own Executor owns its
             own governance, and attaching a CLI-discovered ACL over it would
             change enforcement behind the host's back. An explicit ``acl=``
             is an instruction and is always honoured. Also settable from the
             CLI via ``--acl PATH`` (standalone mode only).
    """
    if not host_config and (registry is None or app is not None or acl is not None or _login_only):
        raise ValueError("host_config=False requires an injected registry and executor-owned governance")

    if app is not None and (registry is not None or executor is not None):
        raise ValueError("app is mutually exclusive with registry/executor")

    # FE-13 FR-13-13: lock in "registry was caller-injected" BEFORE filesystem
    # discovery may assign `registry` to a freshly constructed Registry. This
    # drives both the auto-detect default (embedded → apcli hidden) and the
    # gating of the --extensions-dir/--commands-dir/--binding root flags.
    registry_injected = registry is not None or app is not None

    if app is not None:
        registry = app.registry
        executor = app.executor
    if _login_only:
        # Standalone login needs no module discovery. Keep the normal root
        # options and apcli visibility of the standalone command tree.
        from apcore import Registry

        registry = Registry()

    # FE-14 §4.2: lock in "the executor was caller-supplied" BEFORE the
    # discovery paths below may construct one. Attachment is skipped for an
    # injected executor unless the caller also passed an explicit `acl=`.
    executor_injected = executor is not None

    if prog_name is None:
        prog_name = os.path.basename(sys.argv[0]) or "apcore-cli"

    if host_config:
        # Pre-parse --all-options before Click runs so build_module_command knows
        # whether to hide built-in options.
        verbose = _has_all_options_flag()
        set_verbose_help(verbose)

        # Resolve CLI log level (3-tier precedence, evaluated before Click runs):
        #   APCORE_CLI_LOGGING_LEVEL (CLI-specific) > APCORE_LOGGING_LEVEL (global) > WARNING
        # The --log-level flag (parsed later) can further override at runtime.
        _cli_level_str = os.environ.get("APCORE_CLI_LOGGING_LEVEL", "").upper()
        _global_level_str = os.environ.get("APCORE_LOGGING_LEVEL", "").upper()
        _active_level_str = _cli_level_str or _global_level_str
        _default_level = getattr(logging, _active_level_str, logging.WARNING) if _active_level_str else logging.WARNING
        logging.basicConfig(level=_default_level, format="%(levelname)s: %(message)s")
        # basicConfig is a no-op if handlers already exist; always set the root level explicitly.
        logging.getLogger().setLevel(_default_level)
        # Silence noisy upstream apcore loggers unless the user requests verbose output.
        # Always set explicitly so the level is deterministic regardless of prior state.
        apcore_level = _default_level if _default_level <= logging.INFO else logging.ERROR
        logging.getLogger("apcore").setLevel(apcore_level)

    config = None
    if host_config:
        from apcore_kit.config.errors import ConfigNamespaceDuplicateError

        try:
            register_config_namespace()
        except ConfigNamespaceDuplicateError:
            pass
        config = ConfigResolver()

    if extensions_dir is not None:
        ext_dir = extensions_dir
    elif config is None:
        ext_dir = None
    else:
        ext_dir = config.resolve(
            "extensions.root",
            cli_flag="--extensions-dir",
            env_var="APCORE_EXTENSIONS_ROOT",
        )

    help_text_max_length = None
    if config is not None:
        help_text_max_length = config.resolve(
            "cli.help_text_max_length",
            env_var="APCORE_CLI_HELP_TEXT_MAX_LENGTH",
        )
    try:
        help_text_max_length = int(help_text_max_length)
    except (TypeError, ValueError):
        help_text_max_length = 1000

    if executor is not None and registry is None:
        raise ValueError("executor requires registry — pass both or neither")

    if registry is not None:
        # Pre-populated registry provided.
        # When called via app=, skip discovery only if the registry already has modules;
        # otherwise fall through to filesystem discovery into the provided registry.
        _app_registry_has_modules = (app is not None) and len(list(registry.list())) > 0
        _skip_discovery = (app is None) or _app_registry_has_modules

        if _skip_discovery:
            logger.info("Using pre-populated registry (%d modules).", len(list(registry.list())))
        else:
            # app= was provided but registry is empty — run discovery into app.registry.
            ext_dir_missing = not os.path.exists(ext_dir)
            ext_dir_unreadable = not ext_dir_missing and not os.access(ext_dir, os.R_OK)

            if ext_dir_missing:
                click.echo(
                    f"Error: Extensions directory not found: '{ext_dir}'."
                    " Set APCORE_EXTENSIONS_ROOT or verify the path.",
                    err=True,
                )
                exit_with(EXIT_CONFIG_NOT_FOUND)

            if ext_dir_unreadable:
                click.echo(
                    f"Error: Cannot read extensions directory: '{ext_dir}'. Check permissions.",
                    err=True,
                )
                exit_with(EXIT_CONFIG_NOT_FOUND)

            try:
                from apcore_kit.toolkit import DefaultDiscoverer

                logger.debug("Loading extensions from %s (into app.registry)", ext_dir)
                count = DefaultDiscoverer([ext_dir]).register_into(registry)
                logger.info("Initialized apcore-cli with %d modules (via app.registry).", count)
            except Exception as e:
                logger.warning("Discovery failed: %s", e)

    else:
        # Standard path: discover modules from filesystem.
        ext_dir_missing = not os.path.exists(ext_dir)
        ext_dir_unreadable = not ext_dir_missing and not os.access(ext_dir, os.R_OK)

        if ext_dir_missing:
            click.echo(
                f"Error: Extensions directory not found: '{ext_dir}'. Set APCORE_EXTENSIONS_ROOT or verify the path.",
                err=True,
            )
            exit_with(EXIT_CONFIG_NOT_FOUND)

        if ext_dir_unreadable:
            click.echo(
                f"Error: Cannot read extensions directory: '{ext_dir}'. Check permissions.",
                err=True,
            )
            exit_with(EXIT_CONFIG_NOT_FOUND)

        try:
            from apcore_kit.toolkit import create_discovery_registry

            registry = create_discovery_registry([ext_dir])
            try:
                logger.debug("Loading extensions from %s", ext_dir)
                count = len(registry.list())
                logger.info("Initialized apcore-cli with %d modules.", count)
            except Exception as e:
                logger.warning("Discovery failed: %s", e)

            # Toolkit integration: convention scanner + binding loader.
            # Split into a dedicated helper so the three SDK entry points
            # (ConventionScanner, BindingLoader, DisplayResolver) can be
            # composed cleanly — this brings the Python CLI to parity with
            # ``../apcore-cli-typescript/src/main.ts::loadBindingDisplayOverlay``
            # which wires BindingLoader through when only ``binding_path`` is
            # supplied (previously a no-op in the Python CLI).
            _apply_toolkit_integration(
                registry,
                commands_dir=commands_dir,
                binding_path=binding_path,
                allowed_prefixes=allowed_prefixes,
            )

        except Exception as e:
            click.echo(f"Error: Failed to initialize registry: {e}", err=True)
            exit_with(EXIT_CONFIG_NOT_FOUND)

    # The CLI owns governance only for executors it assembles.
    from apcore.audit import NoopAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore.executor import Executor
    from apcore_kit.cli.approval import CliApprovalHandler, bind_sandbox_acl

    audit_logger = None
    if host_config:
        try:
            audit_logger = AuditLogger()
        except Exception as e:
            logger.warning("Failed to initialize audit logger: %s", e)
        set_audit_logger(audit_logger)

    raw_approval_timeout = (
        config.resolve("cli.approval_timeout", env_var="APCORE_CLI_APPROVAL_TIMEOUT") if config is not None else None
    )
    try:
        approval_timeout = int(raw_approval_timeout) if raw_approval_timeout is not None else None
    except (TypeError, ValueError):
        approval_timeout = None
    handler = CliApprovalHandler(timeout=approval_timeout)
    resolved_acl, acl_source = (None, None)
    if config is not None:
        resolved_acl, acl_source = _resolve_cli_acl(config, acl, executor_injected=executor_injected)
        set_cli_acl(None)

    if not executor_injected:
        authorizer = AllowAllAuthorizer()
        if resolved_acl is not None:
            from apcore_kit.config import ACLAuthorizer

            authorizer = ACLAuthorizer(resolved_acl)
        try:
            audit_sink = audit_logger.governed_sink() if audit_logger is not None else None
            if not host_config:
                audit_sink = NoopAuditSink()
            executor = Executor(
                registry,
                governed=True,
                authorizer=authorizer,
                governed_approval_handler=handler,
                audit_sink=audit_sink,
            )
        except Exception as e:
            click.echo(f"Error: Failed to initialize governed executor: {e}", err=True)
            exit_with(EXIT_CONFIG_NOT_FOUND)
        if host_config:
            set_cli_acl(resolved_acl)
            bind_sandbox_acl(executor, resolved_acl)
    elif getattr(executor, "is_governed", None) is True:
        if resolved_acl is not None:
            # Governance is already installed on the supplied executor. The
            # resolved ACL is retained for `acl` subcommands and the sandbox
            # parent-side gate; it is never re-attached.
            set_cli_acl(resolved_acl)
            bind_sandbox_acl(executor, resolved_acl)
    elif host_config:
        # Preserve the bridge for explicitly supplied legacy executors.
        if hasattr(executor, "set_approval_handler"):
            try:
                executor.set_approval_handler(handler)
            except Exception as e:
                logger.warning("Failed to wire CliApprovalHandler: %s", e)
        if resolved_acl is not None:
            raise ValueError("Configure the Authorizer on the supplied Executor")

    # Build exposure filter (FE-12)
    if isinstance(expose, ExposureFilter):
        exposure_filter = expose
    elif isinstance(expose, dict):
        exposure_filter = ExposureFilter.from_config({"expose": expose})
    elif config is None:
        exposure_filter = ExposureFilter()
    else:
        expose_mode = config.resolve("expose.mode", env_var="APCORE_CLI_EXPOSE_MODE")
        expose_include = config.resolve("expose.include")
        expose_exclude = config.resolve("expose.exclude")
        if expose_mode and expose_mode != "all":
            exposure_filter = ExposureFilter.from_config(
                {
                    "expose": {
                        "mode": expose_mode,
                        "include": expose_include or [],
                        "exclude": expose_exclude or [],
                    }
                }
            )
        else:
            exposure_filter = ExposureFilter()

    # Build ApcliGroup (FE-13 §4.8) via 3-source dispatch:
    #   1) pre-built ApcliGroup instance (pass-through),
    #   2) CliConfig bool/dict (Tier 1 — wins over env + yaml),
    #   3) apcore.yaml via ConfigResolver.resolve_object (Tier 3).
    try:
        if isinstance(apcli, ApcliGroup):
            # Caller supplied a pre-built ApcliGroup. Honour its name verbatim;
            # if `builtin_group_name` was also passed and disagrees, surface the
            # conflict rather than silently picking a winner — both came from
            # the same caller and the kwarg is redundant in this branch.
            if apcli.name != builtin_group_name and builtin_group_name != "apcli":
                raise TypeError(
                    f"builtin_group_name={builtin_group_name!r} conflicts with the "
                    f"name on the supplied ApcliGroup ({apcli.name!r}). Pass only one."
                )
            apcli_cfg = apcli
        elif isinstance(apcli, bool | dict):
            apcli_cfg = ApcliGroup.from_cli_config(
                apcli,
                registry_injected=registry_injected,
                name=builtin_group_name,
            )
        elif apcli is None and config is None:
            apcli_cfg = ApcliGroup.from_cli_config(
                {"disable_env": True},
                registry_injected=registry_injected,
                name=builtin_group_name,
            )
        elif apcli is None:
            yaml_val = config.resolve_object("apcli")
            apcli_cfg = ApcliGroup.from_yaml(
                yaml_val,
                registry_injected=registry_injected,
                name=builtin_group_name,
            )
        else:
            raise TypeError(f"apcli: expected bool, dict, ApcliGroup, or None; got {type(apcli).__name__}")
    except TypeError as e:
        click.echo(f"Error: {e}", err=True)
        exit_with(2)
    except ValueError as e:
        # ApcliGroup name validation rejected `builtin_group_name`.
        click.echo(f"Error: {e}", err=True)
        exit_with(2)

    # Issue #19: when used as a library, do not leak "apcore" framing into
    # the host CLI's --help. Default to a neutral, prog_name-derived string.
    _resolved_help = description if description is not None else f"{prog_name} CLI"

    @click.group(
        cls=GroupedModuleGroup,
        registry=registry,
        executor=executor,
        help_text_max_length=help_text_max_length,
        exposure_filter=exposure_filter,
        extensions_root=ext_dir,
        print_result=print_result,
        on_result=on_result,
        on_error=on_error,
        exit_codes=exit_codes,
        exit=exit,
        error_stream=error_stream,
        extra_input=extra_input,
        host_config=host_config,
        name=prog_name,
        help=_resolved_help,
    )
    @click.option(
        "--log-level",
        default=None,
        type=click.Choice(["DEBUG", "INFO", "WARNING", "ERROR"], case_sensitive=False),
        help="Log verbosity. Overrides APCORE_CLI_LOGGING_LEVEL and APCORE_LOGGING_LEVEL env vars.",
    )
    @click.option(
        "--all-options",
        "all_options_help",
        is_flag=True,
        default=False,
        help="Show all options in help output (including built-in options).",
    )
    # FE-14 §4.3 — identity flags. These are unauthenticated caller assertions:
    # they are useful for *evaluating* a rule set locally and are not a
    # deployment's only control. `Context.caller_id` is never settable from
    # argv (§7 rule 2) — a real invocation is always the caller `@external`.
    #
    # The four root ACL flags' `help=` strings and metavars are pinned
    # NORMATIVELY by spec §4.3 and MUST NOT be reworded per-SDK: the
    # `apcli-visibility` conformance fixtures byte-match root `--help` across
    # Python, TypeScript and Rust, so this text is a cross-SDK contract rather
    # than a stylistic choice. Metavars are set explicitly because click would
    # otherwise default all four to `TEXT`.
    @click.option(
        "--identity-id",
        "identity_id",
        default=None,
        metavar="ID",
        help="Assert Identity.id for ACL conditions. Unauthenticated assertion, not authentication.",
    )
    @click.option(
        "--identity-type",
        "identity_type",
        default=None,
        metavar="TYPE",
        help=(
            "Assert Identity.type for ACL conditions (default: user). Unauthenticated assertion, not authentication."
        ),
    )
    @click.option(
        "--role",
        "roles",
        multiple=True,
        metavar="ROLE",
        help=("Assert an Identity role for ACL conditions. Repeatable. Unauthenticated assertion, not authentication."),
    )
    @click.pass_context
    def cli(
        ctx: click.Context,
        log_level: str | None = None,
        all_options_help: bool = False,
        identity_id: str | None = None,
        identity_type: str | None = None,
        roles: tuple[str, ...] = (),
        **_discovery_opts: Any,  # --extensions-dir/--commands-dir/--binding/--acl when standalone
    ) -> None:
        if log_level is not None:
            level = getattr(logging, log_level.upper(), logging.WARNING)
            logging.getLogger().setLevel(level)
            apcore_level = level if level <= logging.INFO else logging.ERROR
            logging.getLogger("apcore").setLevel(apcore_level)
        set_cli_identity(build_identity(identity_id, identity_type, roles))
        ctx.ensure_object(dict)
        ctx.obj["extensions_dir"] = ext_dir
        ctx.obj["all_options_help"] = all_options_help
        ctx.obj["exposure_filter"] = exposure_filter

    # FE-13 §4.1 / FR-13-13: --extensions-dir, --commands-dir, --binding are
    # registered only in standalone mode. When a registry is injected they
    # are inert (the discovery path doesn't run) so omitting them removes
    # help-text noise AND surfaces a clear "unknown option" error for the
    # rare caller who still tries them.
    if not registry_injected:
        cli.params.extend(
            [
                click.Option(
                    ["--extensions-dir", "extensions_dir_opt"],
                    default=None,
                    help="Path to extensions directory.",
                ),
                click.Option(
                    ["--commands-dir", "commands_dir_opt"],
                    default=None,
                    help="Path to convention-based commands directory.",
                    expose_value=False,
                ),
                click.Option(
                    ["--binding", "binding_opt"],
                    default=None,
                    help="Path to binding.yaml file or directory for display resolution.",
                    expose_value=False,
                ),
                click.Option(
                    ["--allowed-prefix", "allowed_prefix_opt"],
                    multiple=True,
                    default=None,
                    help=(
                        "Allowlist of module-path prefixes for binding/convention "
                        "``target:`` resolution (repeatable). Forwarded to "
                        "RegistryWriter.write(allowed_prefixes=...). Mitigates "
                        "code-exec via forged binding YAML."
                    ),
                    expose_value=False,
                ),
                # FE-14 §4.1 tier 1. Registered here purely so Click accepts
                # it; the value is pre-scraped from argv in ``__main__`` and
                # handed to ``create_cli(acl=...)`` before Click runs, exactly
                # as ``--extensions-dir`` / ``--binding`` are. Help text and
                # metavar are pinned normatively by §4.3 — see the note on the
                # identity flags above.
                click.Option(
                    ["--acl", "acl_opt"],
                    default=None,
                    metavar="PATH",
                    help="Path to the ACL file or directory (default: ./acl)",
                    expose_value=False,
                ),
            ]
        )

    # Issue #18: only register --version when the host application opts in by
    # passing `version=`. Embedded CLIs that do not supply a version no longer
    # leak the SDK's own version through `-V/--version`.
    if version is not None:
        cli = click.version_option(version=version, prog_name=prog_name)(cli)

    # Build the apcli sub-group. `hidden` controls root --help rendering only
    # (spec §4.1 / §4.11): the group and its subcommands remain reachable via
    # `<cli> <builtin-group-name> ...` regardless. Group name resolves from
    # `apcli_cfg.name` so downstream branded CLIs that overrode
    # `builtin_group_name` see their custom namespace.
    apcli_group = click.Group(
        name=apcli_cfg.name,
        help="Built-in commands.",
        hidden=not apcli_cfg.is_group_visible(),
    )
    cli.add_command(apcli_group)
    # Tell GroupedModuleGroup which name(s) are reserved for collision checks.
    # When the caller renames the built-in group, business modules must not be
    # allowed to claim the new name either.
    cli._reserved_group_names = frozenset({apcli_cfg.name})  # type: ignore[attr-defined]

    # Dispatch the subcommand registrar table (FE-13 §4.9).
    _register_apcli_subcommands(
        apcli_group,
        apcli_cfg,
        registry,
        executor,
        exposure_filter,
        prog_name,
        acl=resolved_acl,
        acl_source=acl_source,
        print_result=print_result,
        on_result=on_result,
        on_error=on_error,
        exit_codes=exit_codes,
        exit=exit,
        error_stream=error_stream,
        extra_input=extra_input,
        host_config=host_config,
    )

    # Root-level --help --man support (stays at root per spec §4.1).
    configure_man_help(cli, prog_name, __version__)

    # FE-13 §11.2: deprecation shims were retired in v0.8. All built-ins now
    # live exclusively under the ``apcli`` group; root-level legacy paths
    # (``apcli list`` etc. without the group) no longer exist.

    # Extra commands from downstream projects (FE-11 §3.11). Reserved-name
    # (`apcli`) collisions are hard-rejected. Other name collisions also
    # raise — there is no shim layer to override.
    if extra_commands:
        # Reserved-name set follows the resolved built-in-group name, not the
        # static default. When a downstream branded CLI renames the group via
        # ``builtin_group_name``, an extra_commands entry that shadows the
        # renamed group is the same kind of collision and is rejected here.
        _reserved_for_extra: frozenset[str] = frozenset({apcli_cfg.name})
        for cmd in extra_commands:
            cmd_name = getattr(cmd, "name", None)
            if cmd_name and cmd_name in _reserved_for_extra:
                msg = f"Extra command '{cmd_name}' is reserved."
                raise ValueError(msg)
            if cmd_name and cmd_name in cli.commands:
                msg = f"Extra command '{cmd_name}' conflicts with an existing command."
                raise ValueError(msg)
            cli.add_command(cmd)

    return cli


# ---------------------------------------------------------------------------
# apcore-toolkit integration (ConventionScanner + BindingLoader + DisplayResolver)
# ---------------------------------------------------------------------------


def _apply_toolkit_integration(
    registry: Any,
    *,
    commands_dir: str | None,
    binding_path: str | None,
    allowed_prefixes: list[str] | None,
) -> None:
    """Load convention-scanner and/or binding-loader modules into the registry.

    Mirrors the TypeScript ``applyToolkitIntegration`` +
    ``loadBindingDisplayOverlay`` pair
    (``../apcore-cli-typescript/src/main.ts:706-781``). Both sources of
    module metadata (Python ``ConventionScanner`` for in-code modules,
    ``BindingLoader`` for ``.binding.yaml`` files) are parsed into
    ``ScannedModule`` lists, enriched with display overlay via
    ``DisplayResolver``, then written through ``RegistryWriter`` — the
    single registration path ensures ``--allowed-prefix`` protection
    applies to both sources consistently.

    Toolkit symbols are imported statically at module top — the package
    is a required runtime dep (``pyproject.toml`` pins
    ``apcore-toolkit>=0.7.0``). Scan and load errors are logged. Any reported
    registration failure aborts CLI startup after the writer has processed the batch.
    """
    if commands_dir is None and binding_path is None:
        return

    from apcore_kit.toolkit import BindingLoader, DisplayResolver, RegistryWriter
    from apcore_kit.toolkit.convention_scanner import ConventionScanner

    scanned: list[Any] = []

    if commands_dir is not None:
        try:
            scanner = ConventionScanner()
            scanned.extend(scanner.scan(commands_dir))
        except Exception as e:
            logger.warning("Convention scanner failed on '%s': %s", commands_dir, e)

    if binding_path is not None:
        try:
            loader = BindingLoader()
            loaded = loader.load(binding_path)
            scanned.extend(loaded)
            logger.info(
                "BindingLoader: parsed %d module(s) from %s",
                len(loaded),
                binding_path,
            )
        except Exception as e:
            logger.warning("BindingLoader failed on '%s': %s", binding_path, e)

    if not scanned:
        return

    if binding_path is not None:
        try:
            resolver = DisplayResolver()
            scanned = resolver.resolve(scanned, binding_path=binding_path)
            logger.debug("DisplayResolver: applied binding overlay from %s", binding_path)
        except Exception as e:
            logger.warning("DisplayResolver failed: %s", e)

    results = RegistryWriter().write(scanned, registry, allowed_prefixes=allowed_prefixes)
    failures = [result for result in results if not result.verified]
    if failures:
        details = "\n".join(
            f"  {result.module_id} — {result.verification_error or 'Registration failed'}" for result in failures
        )
        raise RuntimeError(f"Toolkit could not register the following modules\n{details}")
    logger.info("RegistryWriter: registered %d toolkit-sourced module(s)", len(results))


# ---------------------------------------------------------------------------
# FE-13 apcli subcommand dispatcher (§4.9)
# ---------------------------------------------------------------------------


_ALWAYS_REGISTERED: frozenset[str] = frozenset({"exec"})


def _resolve_cli_acl(
    config: ConfigResolver,
    acl: str | Any | None,
    *,
    executor_injected: bool,
) -> tuple[Any | None, str | None]:
    """Resolve and load the CLI's ACL (FE-14 §4.1 / §4.2).

    Returns ``(acl, source_path)``. Both are ``None`` when nothing is
    configured — a missing root is "no enforcement", never a synthesized
    default-deny ACL.

    Exits ``47`` when a configured ACL file cannot be read or is structurally
    invalid: the ACL could not be *read*, which is a configuration fault, not
    a denial, so ``77`` stays reserved for an actual access decision.
    """
    from apcore_kit.config.errors import ConfigNotFoundError
    from apcore_kit.config.errors import ACLRuleError

    # A pre-built ACL instance is an instruction: attach it verbatim. This is
    # ahead of the §4.8 audit wiring on purpose — an embedder-supplied ACL is
    # **never** rebuilt, whatever `acl.audit.enabled` says, so it keeps its own
    # audit_logger (or its deliberate absence) and its `reload()`.
    if acl is not None and not isinstance(acl, str):
        return acl, getattr(acl, "_yaml_path", None)

    cli_flag = acl if isinstance(acl, str) and acl else None

    # An embedded host that constructed its own Executor owns its own
    # governance; silently attaching a CLI-discovered ACL over the host's
    # configuration would change enforcement behind the host's back.
    if cli_flag is None and executor_injected:
        return None, None

    root = resolve_acl_root(config, cli_flag)
    if root is None:
        return None, None

    source = acl_file_for_root(root)
    audit_enabled, include_denied = resolve_audit_settings(config)
    try:
        loaded = load_cli_acl(root, audit_enabled=audit_enabled, include_denied=include_denied)
    except ConfigNotFoundError as e:
        click.echo(f"Error: ACL file not found: {getattr(e, 'config_path', None) or source or root}", err=True)
        exit_with(EXIT_CONFIG_NOT_FOUND)
    except ACLRuleError as e:
        click.echo(f"Error: Invalid ACL configuration in {source or root}: {e}", err=True)
        exit_with(EXIT_CONFIG_NOT_FOUND)
    if loaded is None:
        return None, None
    return loaded, source


def _register_apcli_subcommands(
    apcli_group: click.Group,
    apcli_cfg: ApcliGroup,
    registry: Any,
    executor: Any,
    exposure_filter: ExposureFilter,
    prog_name: str,
    acl: Any | None = None,
    acl_source: str | None = None,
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
    """Register the canonical apcli subcommands, filtered by visibility.

    Mirrors ``_registerApcliSubcommands`` in
    ``../apcore-cli-typescript/src/main.ts``. Each entry declares whether it
    ``requires_executor``; when the executor is missing, the entry is skipped
    silently (unless it's in :data:`_ALWAYS_REGISTERED` — in that case a WARN
    is emitted since spec §4.9 guarantees registration).
    """

    # Build system-subcommand registrars only when the executor's registry
    # carries `system.*` modules. Outside standalone+system-modules deploys,
    # invoking the subcommands would error at runtime with an opaque message;
    # probing here keeps `<cli> apcli --help` lean in the common case.
    if not host_config:
        system_available = False
    elif getattr(executor, "is_governed", None) is True:
        system_available = registry.has("system.health.summary")
    else:
        system_available = executor is not None and _system_modules_available(executor)

    register_exec = partial(
        register_exec_command,
        apcli_group,
        registry,
        executor,
        print_result=print_result,
        on_result=on_result,
        on_error=on_error,
        exit_codes=exit_codes,
        exit=exit,
        error_stream=error_stream,
        extra_input=extra_input,
        host_config=host_config,
    )

    # Each entry: (name, requires_executor, callable that registers the
    # subcommand on apcli_group). The apcli_group is captured per entry.
    registrars: list[tuple[str, bool, Any]] = [
        ("list", False, lambda: register_list_command(apcli_group, registry, exposure_filter)),
        ("describe", False, lambda: register_describe_command(apcli_group, registry)),
        ("exec", True, register_exec),
        ("validate", True, lambda: register_validate_command(apcli_group, registry, executor, host_config=host_config)),
        ("init", False, lambda: register_init_command(apcli_group) if host_config else None),
        ("health", True, lambda: register_health_command(apcli_group, executor) if system_available else None),
        ("usage", True, lambda: register_usage_command(apcli_group, executor) if system_available else None),
        ("enable", True, lambda: register_enable_command(apcli_group, executor) if system_available else None),
        ("disable", True, lambda: register_disable_command(apcli_group, executor) if system_available else None),
        ("reload", True, lambda: register_reload_command(apcli_group, executor) if system_available else None),
        ("config", True, lambda: register_config_command(apcli_group, executor) if system_available else None),
        ("completion", False, lambda: register_completion_command(apcli_group, prog_name=prog_name)),
        ("describe-pipeline", True, lambda: register_pipeline_command(apcli_group, executor)),
        # FE-14: `acl status` renders Executor.governance_state(), so the
        # group requires an executor even though `list` / `check` / `validate`
        # only read the ACL itself.
        ("acl", True, lambda: register_acl_command(apcli_group, executor, acl, acl_source)),
    ]
    if host_config:
        from apcore_kit.cli.openapi_cmd import register_openapi_command
        from apcore_kit.cli.security.device_login import register_login_command

        registrars.extend([
            ("openapi", False, lambda: register_openapi_command(apcli_group)),
            ("login", False, lambda: register_login_command(apcli_group)),
        ])

    mode = apcli_cfg.resolve_visibility()
    for name, requires_executor, registrar in registrars:
        # Decide whether this entry registers. Compute BEFORE the
        # missing-executor skip so _ALWAYS_REGISTERED is honored even when
        # its requires_executor flag is True — missing executor then warns
        # rather than silently drops (spec §4.9).
        if mode in ("all", "none"):
            should_register = True
        else:
            should_register = name in _ALWAYS_REGISTERED or apcli_cfg.is_subcommand_included(name)
        if not should_register:
            continue

        if requires_executor and executor is None:
            if name in _ALWAYS_REGISTERED:
                logger.warning(
                    "apcli.%s is always-registered but no executor is wired — "
                    "subcommand unavailable. Pass executor to create_cli().",
                    name,
                )
            continue

        registrar()
