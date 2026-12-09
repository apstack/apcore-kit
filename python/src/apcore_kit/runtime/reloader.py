"""Refactored ManagedReloader operating strictly through public Core Registry hooks.

Zero `toolkit` imports, zero OS file-watcher imports, and zero private `Registry`
field access (0.3-layer-architecture.md §4.3).
"""

from __future__ import annotations

import inspect
import logging
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from enum import Enum
from typing import Any, Literal, Protocol, runtime_checkable

from apcore.cancel import CancelReason
from apcore.clock import Clock
from apcore.registry.registry import GenerationHandle, Registry, ReloadReservation

__all__ = [
    "CandidateLoader",
    "ModuleReloader",
    "ReloadTimeoutPolicy",
    "ReloadOutcome",
    "ReloadResult",
    "ManagedReloader",
]

logger = logging.getLogger(__name__)

CandidateLoader = Callable[[str, str | None], Any | Awaitable[Any]]
OnDrainAborted = Callable[[GenerationHandle, int], None]


class ReloadTimeoutPolicy(str, Enum):
    """Behavior when `wait_for_drain` expires with active leases remaining."""

    ABORT = "abort"
    CANCEL_AND_DRAIN = "cancel_and_drain"


ReloadOutcome = Literal["reloaded", "aborted"]


@dataclass(frozen=True)
class ReloadResult:
    """Structured result returned by `ManagedReloader.reload`."""

    module_id: str
    version_slot: str
    outcome: ReloadOutcome
    previous_generation: int
    new_generation: int
    cancelled_leases: int = 0
    reason: str | None = None


@runtime_checkable
class ModuleReloader(Protocol):
    """Minimal reloader protocol consumed by host control planes (`ops`, `app`)."""

    async def reload(
        self,
        module_id: str,
        *,
        version_slot: str | None = None,
        timeout_ms: int | None = None,
    ) -> ReloadResult: ...


class ManagedReloader:
    """Drain-safe hot reloader driven strictly by Core `Registry`'s public hooks.

    Lifecycle:
      1. `begin_reload(module_id, version_slot)` — reserves slot-qualified generation.
      2. Load & prepare candidate via injected `candidate_loader(module_id, version_slot)`.
         If loading raises, `abort_reload(reservation)` leaves the old generation active.
      3. `close_admissions(handle)` — stops new dispatches without interrupting active leases.
      4. `wait_for_drain(handle, timeout_ms, clock=clock)` — waits for active leases to reach 0.
      5. On timeout:
         - `ABORT`: invokes `on_drain_aborted(handle, remaining)` and calls `abort_reload(reservation)`.
         - `CANCEL_AND_DRAIN`: calls `cancel_generation(handle, reason=cancel_reason)` and waits
           for clean lease release (`post_cancel_timeout_ms`), aborting cleanly if leases still do
           not release rather than unloading code out from under active executions.
      6. `commit_replace(reservation, candidate)` — atomically validates and publishes the new
         generation. If validation fails, `abort_reload(reservation)` preserves the old generation.
    """

    def __init__(
        self,
        registry: Registry,
        candidate_loader: CandidateLoader,
        *,
        drain_timeout_ms: int = 5_000,
        timeout_policy: ReloadTimeoutPolicy | str = ReloadTimeoutPolicy.ABORT,
        cancel_reason: CancelReason = "host_shutdown",
        post_cancel_timeout_ms: int | None = None,
        on_drain_aborted: OnDrainAborted | None = None,
        clock: Clock | None = None,
    ) -> None:
        if not callable(candidate_loader):
            raise TypeError("candidate_loader must be callable")
        if drain_timeout_ms < 0:
            raise ValueError("drain_timeout_ms must be >= 0")
        policy = (
            timeout_policy
            if isinstance(timeout_policy, ReloadTimeoutPolicy)
            else ReloadTimeoutPolicy(timeout_policy)
        )
        self._registry = registry
        self._candidate_loader = candidate_loader
        self._drain_timeout_ms = drain_timeout_ms
        self._timeout_policy = policy
        self._cancel_reason: CancelReason = cancel_reason
        self._post_cancel_timeout_ms = (
            post_cancel_timeout_ms if post_cancel_timeout_ms is not None else max(drain_timeout_ms, 1_000)
        )
        self._on_drain_aborted = on_drain_aborted
        self._clock = clock

    async def reload(
        self,
        module_id: str,
        *,
        version_slot: str | None = None,
        timeout_ms: int | None = None,
    ) -> ReloadResult:
        """Reload *module_id* (optionally scoped to *version_slot*) safely."""
        reservation: ReloadReservation = self._registry.begin_reload(module_id, version_slot=version_slot)
        handle = reservation.handle
        effective_timeout = self._drain_timeout_ms if timeout_ms is None else timeout_ms
        cancelled_count = 0
        reservation_active = True

        def _abort_if_active() -> None:
            nonlocal reservation_active
            if reservation_active:
                reservation_active = False
                self._registry.abort_reload(reservation)

        # Resolve the retiring module reference only when no explicit non-default slot was requested.
        old_module = self._registry.get(handle.module_id) if version_slot is None else None
        try:
            # 1. Load replacement candidate BEFORE closing admissions when possible.
            try:
                loaded = self._candidate_loader(handle.module_id, handle.version_slot)
                candidate = await loaded if inspect.isawaitable(loaded) else loaded
            except Exception as exc:
                _abort_if_active()
                return ReloadResult(
                    module_id=handle.module_id,
                    version_slot=handle.version_slot,
                    outcome="aborted",
                    previous_generation=handle.generation,
                    new_generation=handle.generation,
                    reason=f"candidate_load_failed: {exc}",
                )

            # 2. Close new admissions and wait for active leases to drain.
            try:
                self._registry.close_admissions(handle)
                await self._invoke_hook(old_module, "on_drain", handle)
                drained = await self._registry.wait_for_drain(
                    handle,
                    timeout_ms=effective_timeout,
                    clock=self._clock,
                )

                if not drained:
                    remaining = self._registry.active_leases(handle)
                    if self._timeout_policy == ReloadTimeoutPolicy.ABORT:
                        _abort_if_active()
                        await self._invoke_hook(old_module, "on_drain_aborted", handle)
                        if self._on_drain_aborted is not None:
                            try:
                                self._on_drain_aborted(handle, remaining)
                            except Exception:
                                logger.warning("on_drain_aborted callback raised for %s", handle, exc_info=True)
                        return ReloadResult(
                            module_id=handle.module_id,
                            version_slot=handle.version_slot,
                            outcome="aborted",
                            previous_generation=handle.generation,
                            new_generation=handle.generation,
                            reason=f"drain_timeout_aborted ({remaining} active leases)",
                        )

                    # ReloadTimeoutPolicy.CANCEL_AND_DRAIN
                    cancelled_count = self._registry.cancel_generation(handle, reason=self._cancel_reason)
                    drained_after_cancel = await self._registry.wait_for_drain(
                        handle,
                        timeout_ms=self._post_cancel_timeout_ms,
                        clock=self._clock,
                    )
                    if not drained_after_cancel:
                        remaining = self._registry.active_leases(handle)
                        _abort_if_active()
                        await self._invoke_hook(old_module, "on_drain_aborted", handle)
                        if self._on_drain_aborted is not None:
                            try:
                                self._on_drain_aborted(handle, remaining)
                            except Exception:
                                logger.warning("on_drain_aborted callback raised for %s", handle, exc_info=True)
                        return ReloadResult(
                            module_id=handle.module_id,
                            version_slot=handle.version_slot,
                            outcome="aborted",
                            previous_generation=handle.generation,
                            new_generation=handle.generation,
                            cancelled_leases=cancelled_count,
                            reason=f"post_cancel_drain_timeout ({remaining} active leases)",
                        )

                # 3. Prepare candidate (`on_load`), atomically publish new generation, and ONLY THEN
                #    tear down the retired generation (`on_unload`) so failures never leave an
                #    unloaded generation reopened for service.
                await self._invoke_hook(candidate, "on_load", handle)
                new_handle = self._registry.commit_replace(reservation, candidate)
                reservation_active = False
                await self._invoke_hook(old_module, "on_unload", handle)
                await self._invoke_hook(candidate, "on_resume", new_handle)
                return ReloadResult(
                    module_id=new_handle.module_id,
                    version_slot=new_handle.version_slot,
                    outcome="reloaded",
                    previous_generation=handle.generation,
                    new_generation=new_handle.generation,
                    cancelled_leases=cancelled_count,
                )
            except Exception as exc:
                _abort_if_active()
                await self._invoke_hook(old_module, "on_drain_aborted", handle)
                return ReloadResult(
                    module_id=handle.module_id,
                    version_slot=handle.version_slot,
                    outcome="aborted",
                    previous_generation=handle.generation,
                    new_generation=handle.generation,
                    cancelled_leases=cancelled_count,
                    reason=f"commit_failed: {exc}",
                )
        finally:
            _abort_if_active()

    @staticmethod
    async def _invoke_hook(module: Any, hook_name: str, handle: GenerationHandle) -> None:
        if module is None:
            return
        hook = getattr(module, hook_name, None)
        if not callable(hook):
            return
        try:
            sig = inspect.signature(hook)
            params = [
                p
                for p in sig.parameters.values()
                if p.kind in (inspect.Parameter.POSITIONAL_ONLY, inspect.Parameter.POSITIONAL_OR_KEYWORD)
            ]
            result = hook(handle) if params else hook()
            if inspect.isawaitable(result):
                await result
        except Exception:
            if hook_name in ("on_load", "on_drain"):
                raise
            logger.warning("Lifecycle hook %s raised for %s", hook_name, handle, exc_info=True)
