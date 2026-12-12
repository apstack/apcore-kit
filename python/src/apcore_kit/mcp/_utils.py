"""Internal utility functions for apcore-mcp."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from apcore import APCore, Executor as CoreExecutor
from apcore.audit import AuditSink
from apcore.authorizer import Authorizer


@dataclass(frozen=True)
class RegistryGovernance:
    """Authorizer and fail-closed audit sink for a registry-backed server."""

    authorizer: Authorizer
    audit_sink: AuditSink


def governance_from_acl(acl: Any, audit_sink: Any = None) -> RegistryGovernance:
    """Assemble governed execution around a Kit ACL rule engine.

    Kit no longer attaches ACLs through the legacy ``Executor.set_acl``
    bridge. A supplied ACL is wrapped in the official ``ACLAuthorizer`` and
    paired with an audit sink so the surface keeps Core's unbypassable PEP
    while the rule engine itself stays in ``apcore-kit/config``.
    """
    from apcore.audit import NoopAuditSink
    from apcore_kit.config import ACLAuthorizer

    return RegistryGovernance(
        authorizer=ACLAuthorizer(acl),
        audit_sink=audit_sink if audit_sink is not None else NoopAuditSink(),
    )


def has_governed_executor(backend: Any) -> bool:
    executor = backend.executor if isinstance(backend, APCore) else backend
    return isinstance(executor, CoreExecutor) and executor.is_governed


def resolve_registry(registry_or_executor: Any) -> Any:
    """Extract Registry from either a Registry or Executor instance."""
    if hasattr(registry_or_executor, "registry"):
        # It's an Executor — get its registry
        return registry_or_executor.registry
    # Assume it's a Registry
    return registry_or_executor


_VALID_STRATEGIES = {"standard", "internal", "testing", "performance", "minimal"}


def resolve_executor(
    registry_or_executor: Any,
    *,
    approval_handler: Any = None,
    strategy: Any = None,
    middleware: list[Any] | None = None,
    acl: Any = None,
    governance: RegistryGovernance | None = None,
) -> Any:
    """Get or create an Executor from either a Registry or Executor instance.

    Args:
        registry_or_executor: An apcore Registry or Executor instance.
        approval_handler: Optional approval handler to pass to new Executor instances.
        strategy: Pipeline execution strategy. Valid values: "standard",
            "internal", "testing", "performance", "minimal".
        middleware: Optional list of apcore Middleware instances to register via
            ``executor.use()``. Applied to both newly created and pre-existing
            Executor instances in the order given.
        acl: Optional Kit ACL. It is wrapped in the official
            ``ACLAuthorizer`` and executed through Governed Assembly Mode.
        governance: Authorizer and audit sink for a governed registry backend.
    """
    if acl is not None and has_governed_executor(registry_or_executor):
        raise ValueError("Configure the authorizer on the prebuilt governed executor")
    if acl is not None and governance is None:
        governance = governance_from_acl(acl)
        acl = None

    if hasattr(registry_or_executor, "call_async"):
        if governance is not None:
            raise ValueError("Configure governance on the supplied executor")
        executor = registry_or_executor
    else:
        from apcore.executor import Executor

        if isinstance(strategy, str) and strategy not in _VALID_STRATEGIES:
            raise ValueError(f"Unknown strategy: {strategy!r}. Valid: {sorted(_VALID_STRATEGIES)}")

        kwargs: dict[str, Any]
        if governance is not None:
            if any(value is not None for value in (strategy, acl)):
                raise ValueError("Registry governance requires the fixed pipeline and its configured authorizer")
            kwargs = {
                "governed": True,
                "authorizer": governance.authorizer,
                "audit_sink": governance.audit_sink,
            }
            if approval_handler is not None:
                kwargs["governed_approval_handler"] = approval_handler
        else:
            kwargs = {"approval_handler": approval_handler}
            if strategy is not None:
                kwargs["strategy"] = strategy
        executor = Executor(registry_or_executor, **kwargs)

    if middleware:
        if not hasattr(executor, "use"):
            raise RuntimeError("Executor does not support .use() — middleware parameter requires apcore>=0.18")
        for mw in middleware:
            executor.use(mw)

    return executor
