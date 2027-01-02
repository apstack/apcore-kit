"""Refactored ManagedReloader operating strictly through public Core Registry hooks.

Zero `toolkit` imports, zero OS file-watcher imports, and zero private `Registry`
field access (0.3-layer-architecture.md §4.3).
"""

from __future__ import annotations

import asyncio
import inspect
import json
import logging
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from enum import Enum
from typing import Any, Literal, Protocol, runtime_checkable
from uuid import uuid4

from apcore.cancel import CancelReason, CancelToken
from apcore.clock import Clock, SystemClock
from apcore.errors import ErrorCodes, ModuleError
from apcore.lifecycle import (
    DrainAbortedContext,
    DrainContext,
    LifecycleError,
    LifecycleModuleReport,
    LifecycleReport,
    ModuleReloader as CoreModuleReloader,
    ReloadOptions,
)
from apcore.registry.registry import GenerationHandle, Registry, ReloadReservation

from apcore_kit._internal.exact_numbers import require_exact_runtime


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
    CONTINUE_WAITING = "continue_waiting"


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
    drain_timed_out: bool = False
    abort_reason: Literal["drain_timeout", "drain_error"] | None = None
    previous_ready: bool | None = None
    error_code: str | None = None
    error_phase: str | None = None


@runtime_checkable
class ModuleReloader(Protocol):
    """Minimal reloader protocol consumed by host control planes (`ops`, `app`)."""

    async def reload(
        self,
        module_id: str,
        *,
        version_slot: str | None = None,
        timeout_ms: int | None = None,
        timeout_policy: ReloadTimeoutPolicy | None = None,
        operation_id: str | None = None,
    ) -> ReloadResult: ...


class ManagedReloader:
    """Drain-safe hot reloader driven strictly by Core `Registry`'s public hooks.

    Lifecycle:
      1. `begin_reload(module_id, version_slot)` — reserves slot-qualified generation.
      2. Load & prepare candidate via injected `candidate_loader(module_id, version_slot)`.
         If loading raises, `abort_reload(reservation)` leaves the old generation active.
      3. `close_admissions(reservation)` — stops new dispatches without interrupting active leases.
      4. `wait_for_drain(handle, timeout_ms, clock=clock)` — waits for active leases to reach 0.
      5. On timeout:
         - `ABORT`: invokes `on_drain_aborted(handle, remaining)` and calls `abort_reload(reservation)`.
         - `CANCEL_AND_DRAIN`: calls `cancel_generation(handle, reason=cancel_reason)` and waits
           for clean lease release (`post_cancel_timeout_ms`), aborting cleanly if leases still do
           not release rather than unloading code out from under active executions.
      6. Snapshot the drained module and prepare the candidate through its load and resume hooks.
         Publish only after successful preparation, then unload the retired generation.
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
        timeout_policy: ReloadTimeoutPolicy | None = None,
        operation_id: str | None = None,
    ) -> ReloadResult:
        """Reload *module_id* (optionally scoped to *version_slot*) safely."""
        with self._registry.own_reload(module_id, version_slot) as reservation:
            return await self._reload_reserved(reservation, timeout_ms, timeout_policy, operation_id)

    def as_module_reloader(self) -> CoreModuleReloader:
        """Expose Core's lifecycle report contract for this managed reloader."""
        return _LifecycleReloader(self)

    async def _reload_reserved(
        self,
        reservation: ReloadReservation,
        timeout_ms: int | None,
        timeout_policy: ReloadTimeoutPolicy | None,
        operation_id: str | None,
    ) -> ReloadResult:
        handle = reservation.handle
        module_id = handle.module_id
        effective_timeout = self._drain_timeout_ms if timeout_ms is None else timeout_ms
        policy = self._timeout_policy if timeout_policy is None else timeout_policy
        operation_id = operation_id or reservation.reservation_id
        timeout_context = DrainAbortedContext(operation_id, module_id, "drain_timeout", CancelToken())
        failure_context = DrainAbortedContext(operation_id, module_id, "drain_error", CancelToken())
        cancelled_count = 0
        reservation_active = True
        admissions_closed = False
        admissions_were_open = self._registry.admissions_open(handle)

        def _abort_if_active(*, reopen_admissions: bool) -> None:
            nonlocal reservation_active
            if reservation_active:
                reservation_active = False
                self._registry.abort_reload(reservation, reopen_admissions=reopen_admissions)

        async def _recover(module: Any, context: DrainAbortedContext) -> bool:
            recovered = await self._invoke_hook(module, "on_drain_aborted", context)
            _abort_if_active(reopen_admissions=recovered)
            return recovered and self._registry.admissions_open(handle)

        try:
            # 1. Load replacement candidate BEFORE closing admissions when possible.
            try:
                old_module, _, current_handle = self._registry.resolve_slot_snapshot(handle.module_id, handle.version_slot)
                if current_handle != handle:
                    raise RuntimeError("The retiring slot changed before candidate loading")
                loaded = self._candidate_loader(handle.module_id, handle.version_slot)
                candidate = await loaded if inspect.isawaitable(loaded) else loaded
                require_exact_runtime(candidate)
            except Exception as exc:
                _abort_if_active(reopen_admissions=admissions_were_open)
                return ReloadResult(
                    module_id=handle.module_id,
                    version_slot=handle.version_slot,
                    outcome="aborted",
                    previous_generation=handle.generation,
                    new_generation=handle.generation,
                    reason=f"candidate_load_failed: {exc}",
                    previous_ready=self._registry.admissions_open(handle),
                    error_code=exc.code if isinstance(exc, ModuleError) else ErrorCodes.GENERAL_INTERNAL_ERROR,
                    error_phase="loading",
                )

            candidate_started = False
            phase = "draining"
            drain_timed_out = False
            # 2. Close new admissions and wait for active leases to drain.
            clock = self._clock or SystemClock()
            drain_context = DrainContext.for_reload(operation_id, module_id, CancelToken(), effective_timeout, clock=clock)
            try:
                self._registry.close_admissions(reservation)
                admissions_closed = True
                hook_timed_out = await self._run_drain_hook(old_module, drain_context, clock, policy)
                drained = not hook_timed_out and await self._registry.wait_for_drain(
                    handle,
                    timeout_ms=drain_context.remaining_ms(),
                    clock=clock,
                )

                if not drained:
                    drain_timed_out = True
                    if policy == ReloadTimeoutPolicy.CONTINUE_WAITING:
                        await self._registry.wait_for_drain(handle, clock=clock)
                        drained = True

                if not drained:
                    drain_context.cancel_token.cancel(self._cancel_reason)
                    remaining = self._registry.active_leases(handle)
                    if policy == ReloadTimeoutPolicy.ABORT:
                        recovered = await _recover(old_module, timeout_context)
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
                            drain_timed_out=True,
                            abort_reason="drain_timeout",
                            previous_ready=recovered,
                        )

                    # ReloadTimeoutPolicy.CANCEL_AND_DRAIN
                    cancelled_count = self._registry.cancel_generation(handle, reason=self._cancel_reason)
                    drained_after_cancel = await self._registry.wait_for_drain(
                        handle,
                        timeout_ms=self._post_cancel_timeout_ms,
                        clock=clock,
                    )
                    if not drained_after_cancel:
                        remaining = self._registry.active_leases(handle)
                        recovered = await _recover(old_module, timeout_context)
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
                            drain_timed_out=True,
                            abort_reason="drain_timeout",
                            previous_ready=recovered,
                        )

                phase = "suspending"
                snapshot = await self._call_hook(old_module, "on_suspend")
                if snapshot is not None:
                    if not isinstance(snapshot, dict):
                        raise TypeError("on_suspend must return a JSON object or None")
                    snapshot = json.loads(json.dumps(snapshot, allow_nan=False))

                candidate_started = True
                phase = "loading"
                await self._call_hook(candidate, "on_load")
                if snapshot is not None:
                    phase = "resuming"
                    await self._call_hook(candidate, "on_resume", snapshot)
                phase = "committing"
                require_exact_runtime(candidate)
                new_handle = self._registry.commit_replace(reservation, candidate)
                reservation_active = False
                await self._invoke_hook(old_module, "on_unload", handle)
                return ReloadResult(
                    module_id=new_handle.module_id,
                    version_slot=new_handle.version_slot,
                    outcome="reloaded",
                    previous_generation=handle.generation,
                    new_generation=new_handle.generation,
                    cancelled_leases=cancelled_count,
                    drain_timed_out=drain_timed_out,
                )
            except Exception as exc:
                if candidate_started and reservation_active:
                    candidate_started = False
                    await self._invoke_hook(candidate, "on_unload", handle)
                recovered = (
                    await _recover(old_module, failure_context)
                    if admissions_closed else self._registry.admissions_open(handle)
                )
                return ReloadResult(
                    module_id=handle.module_id,
                    version_slot=handle.version_slot,
                    outcome="aborted",
                    previous_generation=handle.generation,
                    new_generation=handle.generation,
                    cancelled_leases=cancelled_count,
                    reason=f"commit_failed: {exc}",
                    drain_timed_out=drain_timed_out,
                    abort_reason="drain_error" if phase == "draining" else None,
                    previous_ready=recovered,
                    error_code=exc.code if isinstance(exc, ModuleError) else ErrorCodes.GENERAL_INTERNAL_ERROR,
                    error_phase=phase,
                )
            finally:
                if candidate_started and reservation_active:
                    await self._invoke_hook(candidate, "on_unload", handle)
                if admissions_closed and reservation_active:
                    await _recover(old_module, failure_context)
        finally:
            _abort_if_active(reopen_admissions=admissions_were_open and not admissions_closed)

    async def _run_drain_hook(
        self, module: Any, context: DrainContext, clock: Clock, policy: ReloadTimeoutPolicy,
    ) -> bool:
        if not callable(getattr(module, "on_drain", None)):
            return False
        deadline_ms = clock.monotonic_ms() + context.remaining_ms()
        hook = asyncio.create_task(self._invoke_hook(module, "on_drain", context))
        timer = asyncio.create_task(clock.sleep_until_ms(deadline_ms))
        try:
            completed, _ = await asyncio.wait((hook, timer), return_when=asyncio.FIRST_COMPLETED)
            if hook in completed:
                await hook
                return False
            context.cancel_token.cancel(self._cancel_reason)
            if policy == ReloadTimeoutPolicy.CONTINUE_WAITING:
                await asyncio.shield(hook)
            else:
                # On timeout the hook must settle before recovering the retiring module.
                await asyncio.gather(asyncio.shield(hook), return_exceptions=True)
            return True
        except asyncio.CancelledError:
            context.cancel_token.cancel(self._cancel_reason)
            await asyncio.gather(hook, return_exceptions=True)
            raise
        finally:
            timer.cancel()
            await asyncio.gather(timer, return_exceptions=True)

    @staticmethod
    async def _call_hook(module: Any, name: str, *args: Any) -> Any:
        hook = getattr(module, name, None)
        if not callable(hook):
            return None
        result = hook(*args)
        return await result if inspect.isawaitable(result) else result

    @staticmethod
    async def _invoke_hook(module: Any, hook_name: str, context: DrainContext | DrainAbortedContext | GenerationHandle) -> bool:
        if module is None:
            return True
        hook = getattr(module, hook_name, None)
        if not callable(hook):
            return True
        try:
            sig = inspect.signature(hook)
            params = [
                p
                for p in sig.parameters.values()
                if p.kind in (inspect.Parameter.POSITIONAL_ONLY, inspect.Parameter.POSITIONAL_OR_KEYWORD)
            ]
            result = hook(context) if params else hook()
            if inspect.isawaitable(result):
                await result
            return True
        except Exception:
            if hook_name in ("on_load", "on_drain"):
                raise
            logger.warning("Lifecycle hook %s raised for %s", hook_name, context.module_id, exc_info=True)
            return False


class _LifecycleReloader:
    def __init__(self, managed: ManagedReloader) -> None:
        self._managed = managed

    async def reload(self, module_id: str, options: ReloadOptions | None = None) -> LifecycleReport:
        options = options or ReloadOptions()
        timeout_policy = None
        if options.on_drain_timeout is not None:
            timeout_policy = (
                ReloadTimeoutPolicy.CONTINUE_WAITING
                if options.on_drain_timeout == "continue_waiting"
                else ReloadTimeoutPolicy.ABORT
            )
        operation_id = str(uuid4())
        result = await self._managed.reload(
            module_id, timeout_ms=options.drain_timeout_ms,
            timeout_policy=timeout_policy, operation_id=operation_id,
        )
        outcome: Literal["reloaded", "retained_ready", "retained_unavailable"]
        if result.outcome == "reloaded":
            outcome = "reloaded"
        else:
            outcome = "retained_ready" if result.previous_ready else "retained_unavailable"
        failure = (
            LifecycleError(result.error_code, result.error_phase or "draining")
            if result.error_code is not None else None
        )
        return LifecycleReport(
            operation_id=operation_id,
            kind="reload",
            status="failed" if result.outcome == "aborted" else "completed",
            modules=(LifecycleModuleReport(
                module_id=module_id,
                phase="done",
                outcome=outcome,
                drain_timed_out=result.drain_timed_out,
                abort_reason=result.abort_reason,
                error=failure,
            ),),
            stop_reason=None,
            event_flush="not_applicable",
            error=None,
        )
