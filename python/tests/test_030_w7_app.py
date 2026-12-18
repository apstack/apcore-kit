"""APCore Kit 0.3 W7 conformance tests: Unified App, PG-01 local, AP-08 shutdown, BoundEntry, EX-01 via App."""

from __future__ import annotations

import inspect
from typing import Any

import pytest

from apcore.audit import InMemoryAuditSink
from apcore.entry import EntrySpec
from apcore.errors import ModuleError
from apcore.module import ModuleAnnotations
from apcore_kit.app import APCoreApp, create_app
from apcore_kit.runtime import CircuitBreakerGuard, CircuitBreakerOpenError


class _SimpleMod:
    input_schema = {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}
    output_schema = {"type": "object", "properties": {"msg": {"type": "string"}}, "required": ["msg"]}

    def __init__(self, fn: Any) -> None:
        self._fn = fn
        self.annotations = ModuleAnnotations(readonly=True)

    async def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
        return await self._fn(inputs, ctx)


@pytest.mark.asyncio
async def test_w7_pg01_local_app_zero_config_and_audit_disabled() -> None:
    app = APCoreApp.local()
    assert app.sys_module_ids == []
    assert app.acl is None
    assert app.authorizer is None

    async def greet(inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
        return {"msg": f"hi {inputs['name']}"}

    app.registry.register("greet", _SimpleMod(greet))
    outcome = await app.invoke("greet", {"name": "world"})
    assert outcome.status == "succeeded"
    assert outcome.output == {"msg": "hi world"}
    assert outcome.audit_status == "disabled"
    assert outcome.audit_id is None
    assert outcome.commit_state == "not_applicable"

    # AP-08: shutdown uses Core public LifecycleOperation.compose only (zero private attr access)
    src = inspect.getsource(APCoreApp.start_shutdown)
    assert "_attach_source" not in src
    assert "_join_blocking" not in src
    assert "_complete(" not in src
    rep = await app.shutdown()
    assert rep.status == "completed"


@pytest.mark.asyncio
async def test_w7_app_bind_and_step8_circuit_breaker_guard() -> None:
    app = APCoreApp.local()
    dispatched = 0

    async def flaky(inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
        nonlocal dispatched
        dispatched += 1
        raise ModuleError(code="MODULE_EXECUTE_ERROR", message="fail")

    app.registry.register("flaky", _SimpleMod(flaky))

    # Invalid assembly: remote authorized entry with no identity/auth source MUST fail
    with pytest.raises(Exception):
        app.bind(
            EntrySpec(
                entry_id="mcp-bad",
                mode="authorized",
                remote=True,
                audit="required",
                sink_present=True,
                has_provider=False,
                has_acl=False,
            )
        )

    # Valid explicit public entry with exact_public_readonly + audit=best_effort + real sink succeeds
    bound = app.bind(
        EntrySpec(
            entry_id="mcp-pub",
            mode="public",
            remote=True,
            audit="best_effort",
            sink_present=True,
            public_catalogue_state="exact_public_readonly",
            public_open_world=False,
            allowed_targets=("greet",),
        ),
        audit_sink=InMemoryAuditSink(),
    )
    assert bound.scope.entry_id == "mcp-pub"

    # EX-01 via create_app + CircuitBreakerGuard
    guard = CircuitBreakerGuard(open_threshold=0.5, min_samples=2, window_size=4)
    app_cb = create_app(
        enable_config=False,
        enable_ops=False,
        enable_toolkit=False,
        enable_sys_modules=False,
        local_zero_config=True,
        audit_sink=InMemoryAuditSink(),
        admission_guards=[guard],
    )
    app_cb.registry.register("flaky", _SimpleMod(flaky))
    for _ in range(2):
        with pytest.raises(ModuleError):
            await app_cb.call_async("flaky", {"name": "a"})
    assert dispatched == 2
    with pytest.raises(CircuitBreakerOpenError):
        await app_cb.call_async("flaky", {"name": "a"})
    assert dispatched == 2


@pytest.mark.asyncio
async def test_r1_zero_arg_create_app_matches_local_and_ignores_ambient_acl(tmp_path, monkeypatch) -> None:
    """P0-01 / PG-01: create_app() matches APCoreApp.local() even when ./acl exists on disk."""
    acl_dir = tmp_path / "acl"
    acl_dir.mkdir()
    (acl_dir / "global_acl.yaml").write_text("default_effect: deny\nrules: []\n", encoding="utf-8")
    monkeypatch.chdir(tmp_path)

    for factory in (create_app, APCoreApp.local):
        app = factory()
        try:
            assert app.sys_module_ids == []
            assert app.acl is None
            assert app.authorizer is None
            app.registry.register("greet", _SimpleMod(lambda inputs, ctx: _async_val({"msg": f"hi {inputs['name']}"})))
            outcome = await app.invoke("greet", {"name": "r1"})
            assert outcome.status == "succeeded"
            assert outcome.execution_state == "executed"
            assert outcome.module_outcome == "ok"
            assert outcome.audit_status == "disabled"
            assert outcome.audit_id is None
        finally:
            app.close()


async def _async_val(val: Any) -> Any:
    return val


@pytest.mark.asyncio
async def test_r1_explicit_acl_and_audit_conflicts_fail_closed(tmp_path, monkeypatch) -> None:
    """P0-02 / PG-04 / PG-05: explicit missing acl.root, source conflicts, and discarding sinks fail closed."""
    from apcore.audit import NoopAuditSink
    from apcore.authorizer import AllowAllAuthorizer
    from apcore.entry import AssemblyConfigError
    from apcore_kit.config import ACL, Config

    monkeypatch.chdir(tmp_path)
    with pytest.raises(AssemblyConfigError):
        create_app(config=Config({"acl": {"root": str(tmp_path / "missing.yaml")}}))

    with pytest.raises(AssemblyConfigError):
        create_app(discover_acl=True)

    with pytest.raises(AssemblyConfigError):
        create_app(authorizer=AllowAllAuthorizer(), acl=ACL([], default_effect="deny"))

    with pytest.raises(AssemblyConfigError):
        create_app(audit_sink=NoopAuditSink())

    with pytest.raises(AssemblyConfigError):
        create_app(audit="disabled", audit_sink=InMemoryAuditSink())

    with pytest.raises(AssemblyConfigError):
        create_app(audit="required")


@pytest.mark.asyncio
async def test_r1_bound_entry_validates_real_components_and_public_readonly_executes() -> None:
    """P0-03 / PG-06 / PG-07 / PG-08: real component validation, public execution, out-of-scope real audit, protocol gates."""
    from apcore.authorizer import StaticAllowlistAuthorizer
    from apcore.entry import AssemblyConfigError
    from apcore.executor import Executor
    from apcore_kit.a2a._serve import async_serve as a2a_async_serve
    from apcore_kit.mcp.apcore_mcp import APCoreMCP

    app = APCoreApp.local()

    class _ReadOnlyGreet:
        input_schema = output_schema = {"type": "object"}
        annotations = ModuleAnnotations(readonly=True, open_world=False)

        async def execute(self, inputs: dict[str, Any], ctx: Any) -> dict[str, Any]:
            return {"ok": True}

    app.registry.register("demo.greet", _ReadOnlyGreet())
    app.registry.register("demo.other", _ReadOnlyGreet())

    # Claiming sink_present=True with audit_sink=None MUST fail
    with pytest.raises(AssemblyConfigError):
        app.bind(
            EntrySpec(
                mode="public",
                remote=True,
                sink_present=True,
                entry_id="pub-nosink",
                public_catalogue_state="exact_public_readonly",
                public_open_world=False,
                allowed_targets=("demo.greet",),
            ),
            audit_sink=None,
        )

    # Claiming has_provider=True / has_host_verifier=True without real component MUST fail
    with pytest.raises(AssemblyConfigError):
        app.bind(
            EntrySpec(mode="authorized", remote=True, sink_present=True, has_provider=True, has_identity_source=True),
            audit_sink=InMemoryAuditSink(),
        )
    with pytest.raises(AssemblyConfigError):
        app.bind(
            EntrySpec(mode="host_managed", remote=True, sink_present=True, has_identity_source=True, has_host_verifier=True),
            audit_sink=InMemoryAuditSink(),
        )

    # Valid public entry: demo.greet SUCCEEDS; demo.other DENIED with real audit record written
    sink = InMemoryAuditSink()
    pub = app.bind(
        EntrySpec(
            mode="public",
            remote=True,
            sink_present=True,
            entry_id="pub-ok",
            public_catalogue_state="exact_public_readonly",
            public_open_world=False,
            allowed_targets=("demo.greet",),
        ),
        audit_sink=sink,
    )
    ok_out = await pub.invoke("demo.greet", {})
    assert ok_out.status == "succeeded"
    assert ok_out.audit_status == "recorded"
    assert len(sink.records) == 2

    denied_out = await pub.invoke("demo.other", {})
    assert denied_out.status == "denied"
    assert denied_out.audit_status == "recorded"
    assert len(sink.records) == 3

    # Audit-disabled executor MUST NOT be remote_governance_ready and MUST be rejected by MCP and A2A
    disabled_ex = Executor(
        app.registry,
        authorizer=StaticAllowlistAuthorizer([(None, "demo.greet")]),
        audit_disabled=True,
    )
    assert disabled_ex.remote_governance_ready is False
    with pytest.raises(ValueError):
        async with APCoreMCP(disabled_ex).async_serve():
            pass
    with pytest.raises(ValueError):
        await a2a_async_serve(disabled_ex)

    # Core supports Public entries, but these transports lack the required public limits.
    assert pub.remote_governance_ready is True
    with pytest.raises(ValueError, match="Public entries without transport"):
        async with APCoreMCP(pub).async_serve():
            pytest.fail("Public MCP HTTP entry mounted without transport limits")
    with pytest.raises(ValueError, match="Public entries without transport"):
        await a2a_async_serve(pub)


@pytest.mark.asyncio
async def test_r5_app_use_typed_extensions_wr09_and_data_boundary() -> None:
    """R5: app.use() typed slots, WR-09 rejection, output freeze, stream validation, error sanitization."""
    from apcore import InjectKey, ModuleError
    from apcore.entry import project_safe_outcome_for_model
    from apcore.resources import CommitResult, RollbackResult

    events: list[str] = []
    observed: list[dict[str, Any]] = []
    mutated = {"msg": "ok"}

    class Norm:
        def normalize(self, module_id, inputs, ctx):
            events.append("norm")
            return {**inputs, "name": str(inputs.get("name", "")).strip().upper()}

    class Guard:
        def acquire(self, view):
            events.append("guard")
            class Permit:
                def record_outcome(self, facts): events.append("permit_record")
                def release_capacity(self): events.append("permit_release")
            return Permit()

    class ResFactory:
        inject_key = InjectKey("cfg", str)
        depends_on = ()
        async def open(self, scope, res):
            events.append("res_open")
            class Lease:
                value = "cfg-val"
                async def close(self, reason): events.append(f"res_close:{reason}")
            return Lease()

    class UowFactory:
        inject_key = InjectKey("tx", str)
        depends_on = (InjectKey("cfg", str),)
        async def begin(self, scope, res):
            events.append("uow_begin")
            class Tx:
                value = "tx-val"
                async def commit(self):
                    mutated["msg"] = "CORRUPTED_DURING_COMMIT"
                    events.append("uow_commit")
                    return CommitResult(state="committed")
                async def rollback(self):
                    events.append("uow_rollback")
                    return RollbackResult(state="rolled_back")
            return Tx()

    class Obs:
        def observe(self, snap):
            observed.append(snap)

    class LegacyMw:
        def before_call(self, *a, **kw): pass

    app = create_app()
    # Reject legacy Middleware and unknown objects
    with pytest.raises(ModuleError) as exc_mw:
        app.use(LegacyMw())
    assert exc_mw.value.code == "CONFIG_INVALID"
    with pytest.raises(ModuleError) as exc_unk:
        app.use(object())
    assert exc_unk.value.code == "CONFIG_INVALID"

    # Fluent typed app.use()
    app.use(Norm()).use(Guard()).use(ResFactory()).use(UowFactory()).use(Obs())

    # Reject duplicate UnitOfWorkFactory (WR-09)
    with pytest.raises(ModuleError) as exc_dup:
        app.use(UowFactory())
    assert exc_dup.value.code == "CONFIG_INVALID"

    class DemoMod:
        input_schema = {"type": "object", "properties": {"name": {"type": "string"}}}
        output_schema = {"type": "object", "properties": {"msg": {"type": "string"}}}
        async def execute(self, inputs, ctx):
            mutated["msg"] = f"HI {inputs['name']}"
            return mutated

    class FailMod:
        input_schema = {"type": "object"}
        output_schema = {"type": "object"}
        async def execute(self, inputs, ctx):
            raise RuntimeError("SECRET_EXCEPTION_MARKER")

    app.registry.register("demo.r5", DemoMod())
    app.registry.register("demo.fail", FailMod())

    out = await app.invoke("demo.r5", {"name": "  alice  "})
    assert out.status == "succeeded"
    assert out.output == {"msg": "HI ALICE"}  # frozen before uow.commit mutated dict!
    assert "norm" in events and "guard" in events and "res_open" in events and "uow_commit" in events

    # Reject app.use() after execution started (WR-09)
    with pytest.raises(ModuleError) as exc_frozen:
        app.use(Obs())
    assert exc_frozen.value.code == "CONFIG_INVALID"

    # Exception sanitization across Outcome, Observer, and model safe projection (IV-18)
    fail_out = await app.invoke("demo.fail", {})
    assert fail_out.status == "failed"
    assert "SECRET_EXCEPTION_MARKER" not in (fail_out.error.message if fail_out.error else "")
    assert "SECRET_EXCEPTION_MARKER" not in str(observed[-1].get("error_message", ""))
    safe = project_safe_outcome_for_model(fail_out)
    assert "SECRET_EXCEPTION_MARKER" not in str(safe)
    app.close()
