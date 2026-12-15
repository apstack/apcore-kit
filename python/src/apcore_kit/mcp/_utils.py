"""Internal utility functions for apcore-mcp."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from apcore import APCore
from apcore import Executor as CoreExecutor
from apcore.approval import ApprovalHandler
from apcore.audit import AuditSink
from apcore.authorizer import Authorizer


@dataclass(frozen=True)
class RegistryGovernance:
    """Authorizer and fail-closed audit sink for a registry-backed server."""

    authorizer: Authorizer
    audit_sink: AuditSink | None = None


def governance_from_acl(acl: Any, audit_sink: Any = None) -> RegistryGovernance:
    """Assemble governed execution around a Kit ACL rule engine.

    Kit no longer attaches ACLs through the legacy ``Executor.set_acl``
    bridge. A supplied ACL is wrapped in the official ``ACLAuthorizer`` and
    paired with an audit sink so the surface keeps Core's unbypassable PEP
    while the rule engine itself stays in ``apcore-kit/config``.
    """
    from apcore_kit.config import ACLAuthorizer

    return RegistryGovernance(
        authorizer=ACLAuthorizer(acl),
        audit_sink=audit_sink,
    )


def has_governed_executor(backend: Any) -> bool:
    from apcore_kit._internal.surface_executor import resolve_core_executor

    executor = resolve_core_executor(backend)
    if executor is None:
        executor = backend.executor if isinstance(backend, APCore) else backend
    return isinstance(executor, CoreExecutor) and executor.is_governed


def resolve_registry(registry_or_executor: Any) -> Any:
    """Extract Registry from either a Registry or Executor instance."""
    if hasattr(registry_or_executor, "registry"):
        # It's an Executor — get its registry
        return registry_or_executor.registry
    # Assume it's a Registry
    return registry_or_executor


def resolve_executor(
    registry_or_executor: Any,
    *,
    approval_handler: Any = None,
    middleware: list[Any] | None = None,
    acl: Any = None,
    governance: RegistryGovernance | None = None,
) -> Any:
    """Get or create an Executor from either a Registry or Executor instance.

    Args:
        registry_or_executor: An apcore Registry or Executor instance.
        approval_handler: Optional approval handler to pass to new Executor instances.
        middleware: Optional list of Step 11 OutcomeObserver instances registered
            on the executor via ``add_outcome_observer``. Applied to both newly
            created and pre-existing Executor instances in the order given.
        acl: Optional Kit ACL. It is wrapped in the official
            ``ACLAuthorizer`` and executed through Governed Assembly Mode.
        governance: Authorizer and audit sink for a governed registry backend.
    """
    if approval_handler is not None and not isinstance(approval_handler, ApprovalHandler):
        raise TypeError("approval_handler must implement ApprovalHandler")
    if acl is not None and has_governed_executor(registry_or_executor):
        raise ValueError("Configure the authorizer on the prebuilt governed executor")
    if acl is not None and governance is None:
        governance = governance_from_acl(acl)
        acl = None

    if hasattr(registry_or_executor, "call_async"):
        if governance is not None:
            raise ValueError("Configure governance on the supplied executor")
        executor = registry_or_executor
        if approval_handler is not None:
            from apcore_kit._internal.surface_executor import resolve_core_executor

            core_executor = resolve_core_executor(executor)
            if not isinstance(core_executor, CoreExecutor):
                raise ValueError("Configure approval on the supplied executor")
            core_executor.bind_approval_handler(approval_handler)
    else:
        if governance is not None:
            executor = CoreExecutor(
                registry_or_executor,
                authorizer=governance.authorizer,
                audit_sink=governance.audit_sink,
                audit_disabled=governance.audit_sink is None,
                approval_handler=approval_handler,
            )
        else:
            executor = CoreExecutor(
                registry_or_executor,
                local_zero_config=True,
                audit_disabled=True,
                approval_handler=approval_handler,
            )

    if middleware:
        for obs in middleware:
            if callable(getattr(obs, "observe", None)) and hasattr(executor, "add_outcome_observer"):
                executor.add_outcome_observer(obs)
            else:
                raise RuntimeError("Legacy Middleware is retired in APCore 0.35; supply Step 11 OutcomeObserver instances instead")

    return executor
