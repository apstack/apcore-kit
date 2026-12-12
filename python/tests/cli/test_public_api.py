"""Public-surface parity tests (audit D1-W1/W2/W3/W5).

These tests pin the package-root export surface so cross-SDK parity with
apcore-cli-typescript and apcore-cli-rust does not silently regress. Each
test corresponds to a finding from the 2026-05-08 audit.
"""

from __future__ import annotations

import apcore_kit.cli


def test_apcli_subcommand_names_reexported() -> None:
    """D1-W1: ``APCLI_SUBCOMMAND_NAMES`` is re-exported at the package root.

    Rust re-exports it via ``pub use builtin_group::{APCLI_SUBCOMMAND_NAMES,
    RESERVED_GROUP_NAMES}`` (lib.rs); Python must expose the same set.
    """
    from apcore_kit.cli import APCLI_SUBCOMMAND_NAMES

    assert isinstance(APCLI_SUBCOMMAND_NAMES, frozenset)
    assert "list" in APCLI_SUBCOMMAND_NAMES
    assert "describe" in APCLI_SUBCOMMAND_NAMES
    assert "APCLI_SUBCOMMAND_NAMES" in apcore_kit.cli.__all__


def test_apcli_config_typed_dict_reexported() -> None:
    """D1-W2: ``ApcliConfig`` TypedDict is re-exported (parity with TS/Rust)."""
    from apcore_kit.cli import ApcliConfig

    # TypedDict instances are dicts at runtime; verify the shape declaration.
    cfg: ApcliConfig = {"mode": "all", "include": ["health"]}
    assert cfg["mode"] == "all"
    assert "ApcliConfig" in apcore_kit.cli.__all__


def test_register_config_namespace_helper_reexported() -> None:
    """D1-W3: ``register_config_namespace`` and ``DEFAULTS`` are public helpers.

    Mirrors apcore-cli-typescript's ``registerConfigNamespace`` /
    ``DEFAULTS`` exports and apcore-cli-rust's ``DEFAULTS`` const.
    """
    from apcore_kit.cli import DEFAULTS, register_config_namespace

    assert callable(register_config_namespace)
    assert isinstance(DEFAULTS, dict)
    assert {"help_text_max_length", "approval_timeout", "group_depth"} <= set(DEFAULTS.keys())
    assert "register_config_namespace" in apcore_kit.cli.__all__
    assert "DEFAULTS" in apcore_kit.cli.__all__


def test_apcli_group_error_reexported() -> None:
    """D1-info-1: ``ApcliGroupError`` is re-exported at the package root.

    Cross-SDK parity with apcore-cli-rust which re-exports
    ``ApcliGroupError`` from ``lib.rs``. Embedders should be able to
    catch this typed error without reaching into ``apcore_kit.cli.builtin_group``.
    Must remain a ``ValueError`` subclass for back-compat.
    """
    from apcore_kit.cli import ApcliGroupError

    assert issubclass(ApcliGroupError, ValueError)
    assert "ApcliGroupError" in apcore_kit.cli.__all__


def test_dispatcher_symbols_reexported() -> None:
    """D1-W5: core dispatcher embedder API is re-exported (parity with TS/Rust).

    Rust's ``lib.rs`` re-exports ``build_module_command``, ``collect_input``,
    ``validate_module_id``, ``set_audit_logger``, ``set_verbose_help``,
    ``set_docs_url``. Python must expose the same set so embedders do not
    have to import from private submodules.
    """
    from apcore_kit.cli import (
        build_module_command,
        collect_input,
        set_audit_logger,
        set_docs_url,
        set_verbose_help,
        validate_module_id,
    )

    for name, obj in [
        ("build_module_command", build_module_command),
        ("collect_input", collect_input),
        ("validate_module_id", validate_module_id),
        ("set_audit_logger", set_audit_logger),
        ("set_verbose_help", set_verbose_help),
        ("set_docs_url", set_docs_url),
    ]:
        assert callable(obj), f"{name} should be callable"
        assert name in apcore_kit.cli.__all__, f"{name} should be in __all__"
def test_embedded_cli_projects_and_dispatches_without_host_layers(tmp_path):
    import os
    import subprocess
    import sys
    import textwrap

    (tmp_path / "apcore.yaml").write_text("cli:\n  stdin_buffer_limit: 1\n", encoding="utf-8")
    source = textwrap.dedent('''
        import json
        import sys

        def guard(event, args):
            if event == "open" and str(args[0]).endswith("apcore.yaml"):
                raise AssertionError("embedded CLI read host YAML")

        sys.addaudithook(guard)
        from apcore import AllowAllAuthorizer, Executor, Registry
        from apcore.audit import AuditAck
        from apcore_kit.cli import create_cli
        from click.testing import CliRunner

        class Echo:
            description = "Echo module input"
            input_schema = {"type": "object", "properties": {"value": {"type": "integer"}}}
            output_schema = {"type": "object"}

            def execute(self, inputs, context):
                return inputs

        class RejectOutcome:
            async def record(self, entry):
                return AuditAck(entry.phase == "intent")

        registry = Registry()
        registry.register("fixture.echo", Echo())
        executor = Executor(
            registry,
            governed=True,
            authorizer=AllowAllAuthorizer(),
            audit_sink=RejectOutcome(),
            audit_failure_policy="fail_open",
        )
        cli = create_cli(registry=registry, executor=executor, host_config=False, apcli=True)
        runner = CliRunner()
        for args in (["fixture", "echo"], ["apcli", "exec", "fixture.echo"]):
            result = runner.invoke(cli, [*args, "--input", "-", "--format", "json"], input='{"value":42}')
            assert result.exit_code == 0, (result.output, result.exception)
            assert json.loads(result.stdout) == {"value": 42}
            diagnostic = json.loads(result.stderr)["audit_diagnostic"]
            assert diagnostic["audit_status"] == "dropped_fail_open"
            assert diagnostic["executed"] is True and diagnostic["attempt_id"]
        for args in (["apcli", "list"], ["apcli", "describe", "fixture.echo"]):
            result = runner.invoke(cli, [*args, "--format", "markdown"])
            assert result.exit_code == 0 and "fixture.echo" in result.output, result.output
        forbidden = {"apcore_kit.config", "apcore_kit.toolkit", "apcore_kit.ops"}
        assert not forbidden.intersection(sys.modules), forbidden.intersection(sys.modules)
    ''')
    result = subprocess.run(
        [sys.executable, "-c", source],
        cwd=tmp_path,
        env={**os.environ, "APCORE_CLI_STDIN_BUFFER_LIMIT": "1"},
        capture_output=True,
        text=True,
    )
    assert result.returncode == 0, result.stderr
