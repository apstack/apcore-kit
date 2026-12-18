"""Async-task behaviour that only a shared / persistent ``TaskStore`` exposes.

Three contracts, all of which the in-process-only happy path hides:

1. ``cancel()`` returns ``False`` for a missing task or a determined terminal
   outcome, including one still awaiting persistence.
   A missing local ``asyncio.Task`` handle is not a third one; a record left
   PENDING/RUNNING by a previous process must still be cancellable, or it
   consumes the ``max_tasks`` active budget forever.
2. The runner's terminal writes — a status written by another process (or by a
   concurrent ``cancel``) must not be clobbered by the runner's stale
   in-memory snapshot. protocol-spec.md §5.8 forbids transitions out of a
   terminal state, and the retry path must not resurrect one as PENDING.
3. The reaper — it sweeps through ``TaskStore.list_expired`` so a store whose
   ``list_expired`` is the only efficient expiry query is actually used, and
   so the expiry predicate matches the TypeScript and Rust SDKs.
"""

from __future__ import annotations

import asyncio
import time
from copy import copy
from typing import Any

import pytest

from apcore.context import Context
from apcore.errors import ModuleError
from apcore.executor import Executor
from apcore.registry import Registry

from apcore_kit.runtime.async_task import (
    AsyncTaskManager,
    InMemoryTaskStore,
    RetryConfig,
    TaskInfo,
    TaskStatus,
)
from apcore_kit.runtime import TaskStoreError


class _StubExecutor:
    """Executor that returns immediately."""

    async def call_async(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any = None,
        version_hint: str | None = None,
    ) -> dict[str, Any]:
        return {"ok": True}


class _CancellingExecutor:
    """Executor that flips the stored record to CANCELLED, then raises.

    Stands in for "another process cancelled task T while this process was
    running attempt N" without needing a second process.
    """

    def __init__(self, store: Any, task_id: str) -> None:
        self._store = store
        self._task_id = task_id
        self.calls = 0

    async def call_async(
        self,
        module_id: str,
        inputs: dict[str, Any] | None = None,
        context: Any = None,
        version_hint: str | None = None,
    ) -> dict[str, Any]:
        self.calls += 1
        info = await self._store.get(self._task_id)
        assert info is not None
        info.status = TaskStatus.CANCELLED
        info.completed_at = time.time()
        await self._store.save(info)
        raise ModuleError(
            "MODULE_UNAVAILABLE", "cancelled before dispatch",
            details={"execution_state": "not_executed"}, retryable=True,
        )


class _RecordingStore(InMemoryTaskStore):
    """In-memory store that records which query the reaper actually used."""

    def __init__(self) -> None:
        super().__init__()
        self.list_expired_calls: list[float] = []
        self.list_calls = 0

    async def list_expired(self, before_timestamp: float) -> list[TaskInfo]:
        self.list_expired_calls.append(before_timestamp)
        return await super().list_expired(before_timestamp)

    async def list(self, status: TaskStatus | None = None) -> list[TaskInfo]:
        self.list_calls += 1
        return await super().list(status)


def _record(task_id: str, status: TaskStatus, **kwargs: Any) -> TaskInfo:
    return TaskInfo(
        task_id=task_id,
        module_id="mod.probe",
        status=status,
        submitted_at=kwargs.pop("submitted_at", time.time()),
        **kwargs,
    )


# ---------------------------------------------------------------------------
# 1. cancel() without a local handle
# ---------------------------------------------------------------------------


class TestCancelWithoutLocalHandle:
    @pytest.mark.asyncio
    @pytest.mark.parametrize("status", [TaskStatus.PENDING, TaskStatus.RUNNING])
    async def test_cancel_returns_true_and_writes_cancelled(self, status: TaskStatus) -> None:
        """An active store record with no in-process handle is still cancellable."""
        store = InMemoryTaskStore()
        await store.save(_record("orphan", status))
        mgr = AsyncTaskManager(_StubExecutor(), store=store)

        assert await mgr.cancel("orphan") is True

        info = await store.get("orphan")
        assert info is not None
        assert info.status is TaskStatus.CANCELLED
        assert info.completed_at is not None

    @pytest.mark.asyncio
    async def test_cancel_frees_the_max_tasks_budget(self) -> None:
        """The uncancellable record used to pin the active-task budget forever."""
        store = InMemoryTaskStore()
        await store.save(_record("orphan", TaskStatus.RUNNING))
        mgr = AsyncTaskManager(_StubExecutor(), store=store, max_tasks=1)

        from apcore_kit.runtime.errors import TaskLimitExceededError

        with pytest.raises(TaskLimitExceededError):
            await mgr.submit("mod.probe", {})

        assert await mgr.cancel("orphan") is True
        task_id = await mgr.submit("mod.probe", {})
        assert task_id
        await mgr.shutdown()

    @pytest.mark.asyncio
    async def test_cancel_still_returns_false_for_the_two_spec_cases(self) -> None:
        """False keeps meaning "no such task" or "already terminal" — nothing else."""
        store = InMemoryTaskStore()
        await store.save(_record("done", TaskStatus.COMPLETED, completed_at=time.time()))
        mgr = AsyncTaskManager(_StubExecutor(), store=store)

        assert await mgr.cancel("no-such-task") is False
        assert await mgr.cancel("done") is False

    @pytest.mark.asyncio
    async def test_shutdown_cancels_store_only_active_records(self) -> None:
        store = InMemoryTaskStore()
        await store.save(_record("orphan-a", TaskStatus.RUNNING))
        await store.save(_record("orphan-b", TaskStatus.PENDING))
        mgr = AsyncTaskManager(_StubExecutor(), store=store)

        await mgr.shutdown()

        for task_id in ("orphan-a", "orphan-b"):
            info = await store.get(task_id)
            assert info is not None
            assert info.status is TaskStatus.CANCELLED


# ---------------------------------------------------------------------------
# 2. The runner must not clobber an out-of-band terminal status
# ---------------------------------------------------------------------------


class TestRunnerDoesNotClobberTerminalStatus:
    """The runner is driven directly here.

    ``submit()`` would spawn a second, concurrent runner for the same task id
    and the assertions would race it; the contract under test is the runner's
    own write discipline, so the store record is seeded by hand instead.
    """

    @pytest.mark.asyncio
    async def test_failed_write_is_abandoned_when_the_record_is_cancelled(self) -> None:
        """FAILED must not overwrite a CANCELLED written while the attempt ran."""
        store = InMemoryTaskStore()
        await store.save(_record("t1", TaskStatus.PENDING))
        executor = _CancellingExecutor(store, "t1")
        mgr = AsyncTaskManager(executor, store=store)

        await mgr._run("t1", "mod.probe", {}, None, None)

        info = await store.get("t1")
        assert info is not None
        assert info.status is TaskStatus.CANCELLED
        assert info.error is None

    @pytest.mark.asyncio
    async def test_retry_does_not_resurrect_a_cancelled_record_as_pending(self) -> None:
        """The backoff write is a transition out of a terminal state (§5.8)."""
        store = InMemoryTaskStore()
        await store.save(_record("t1", TaskStatus.PENDING))
        executor = _CancellingExecutor(store, "t1")
        mgr = AsyncTaskManager(executor, store=store)

        await mgr._run(
            "t1",
            "mod.probe",
            {},
            None,
            RetryConfig(max_retries=3, retry_delay_ms=0),
        )

        info = await store.get("t1")
        assert info is not None
        assert info.status is TaskStatus.CANCELLED
        # The attempt that observed the cancel is the last one executed —
        # the retry must not re-enter the loop against a terminal record.
        assert executor.calls == 1

    @pytest.mark.asyncio
    async def test_running_write_is_abandoned_when_the_record_is_already_terminal(self) -> None:
        """A record cancelled before the attempt starts is never re-opened."""
        store = InMemoryTaskStore()
        await store.save(_record("done", TaskStatus.CANCELLED, completed_at=time.time()))
        executor = _StubExecutor()
        mgr = AsyncTaskManager(executor, store=store)

        await mgr._run("done", "mod.probe", {}, None, None)

        info = await store.get("done")
        assert info is not None
        assert info.status is TaskStatus.CANCELLED
        assert info.started_at is None

    @pytest.mark.asyncio
    async def test_completed_write_is_abandoned_when_the_record_is_cancelled(self) -> None:
        store = InMemoryTaskStore()
        await store.save(_record("t1", TaskStatus.PENDING))

        class _CancelThenSucceed:
            async def call_async(
                self,
                module_id: str,
                inputs: dict[str, Any] | None = None,
                context: Any = None,
                version_hint: str | None = None,
            ) -> dict[str, Any]:
                info = await store.get("t1")
                assert info is not None
                info.status = TaskStatus.CANCELLED
                info.completed_at = time.time()
                await store.save(info)
                return {"ok": True}

        mgr = AsyncTaskManager(_CancelThenSucceed(), store=store)
        await mgr._run("t1", "mod.probe", {}, None, None)

        info = await store.get("t1")
        assert info is not None
        assert info.status is TaskStatus.CANCELLED
        assert info.result is None

    @pytest.mark.asyncio
    async def test_a_normal_failure_still_records_failed(self) -> None:
        """The guard must not swallow the ordinary FAILED write."""

        class _BoomExecutor:
            async def call_async(
                self,
                module_id: str,
                inputs: dict[str, Any] | None = None,
                context: Any = None,
                version_hint: str | None = None,
            ) -> dict[str, Any]:
                raise RuntimeError("boom")

        store = InMemoryTaskStore()
        await store.save(_record("t1", TaskStatus.PENDING))
        mgr = AsyncTaskManager(_BoomExecutor(), store=store)

        await mgr._run("t1", "mod.probe", {}, None, None)

        info = await store.get("t1")
        assert info is not None
        assert info.status is TaskStatus.FAILED
        assert info.error == "boom"

    @pytest.mark.asyncio
    async def test_a_normal_retry_still_reaches_completed(self) -> None:
        """Retry/backoff still works when nothing cancels the record."""

        class _FailOnceExecutor:
            def __init__(self) -> None:
                self.calls = 0

            async def call_async(
                self,
                module_id: str,
                inputs: dict[str, Any] | None = None,
                context: Any = None,
                version_hint: str | None = None,
            ) -> dict[str, Any]:
                self.calls += 1
                if self.calls == 1:
                    raise ModuleError(
                        "MODULE_UNAVAILABLE", "attempt refused",
                        details={"execution_state": "not_executed"}, retryable=True,
                    )
                return {"ok": True}

        store = InMemoryTaskStore()
        await store.save(_record("t1", TaskStatus.PENDING))
        executor = _FailOnceExecutor()
        mgr = AsyncTaskManager(executor, store=store)

        await mgr._run("t1", "mod.probe", {}, None, RetryConfig(max_retries=2, retry_delay_ms=0))

        info = await store.get("t1")
        assert info is not None
        assert info.status is TaskStatus.COMPLETED
        assert info.result == {"ok": True}
        assert info.retry_count == 1
        assert executor.calls == 2


@pytest.mark.asyncio
@pytest.mark.parametrize(("failures", "retryable"), [(1, True), (3, True), (1, False)])
async def test_completion_write_retries_without_reexecuting_the_module(failures: int, retryable: bool) -> None:
    persisted = asyncio.Event()

    class TransientWriteStore(InMemoryTaskStore):
        completion_attempts = 0

        async def get(self, task_id: str) -> TaskInfo | None:
            return copy(await super().get(task_id))

        async def save(self, task: TaskInfo) -> None:
            if task.status is TaskStatus.COMPLETED:
                self.completion_attempts += 1
                if self.completion_attempts <= failures:
                    raise TaskStoreError(operation="save", reason="test storage failure", retryable=retryable)
            await super().save(copy(task))
            if task.status in {TaskStatus.COMPLETED, TaskStatus.FAILED}:
                persisted.set()

    class CountingExecutor(_StubExecutor):
        calls = 0

        async def call_async(
            self,
            module_id: str,
            inputs: dict[str, Any] | None = None,
            context: Any = None,
            version_hint: str | None = None,
        ) -> dict[str, Any]:
            self.calls += 1
            return {"calls": self.calls}

    store, executor = TransientWriteStore(), CountingExecutor()
    manager = AsyncTaskManager(executor, store=store)
    task_id = await manager.submit("mod.probe", {}, retry_policy=RetryConfig(max_retries=1, retry_delay_ms=0))
    try:
        await asyncio.wait_for(persisted.wait(), 1)
        info = await manager.get_status_async(task_id)
        assert info is not None
        assert info.status is (TaskStatus.COMPLETED if retryable else TaskStatus.FAILED)
        assert info.retry_count == 0
        assert info.result == ({"calls": 1} if retryable else None)
        assert executor.calls == 1
        assert store.completion_attempts == failures + int(retryable)
    finally:
        await manager.shutdown()


# ---------------------------------------------------------------------------
# 3. The reaper sweeps through TaskStore.list_expired
# ---------------------------------------------------------------------------


class TestReaperUsesListExpired:
    @pytest.mark.asyncio
    async def test_reaper_invokes_the_store_list_expired_query(self) -> None:
        """A custom store's ``list_expired`` is the query the reaper runs."""
        store = _RecordingStore()
        await store.save(_record("old", TaskStatus.COMPLETED, completed_at=time.time() - 500.0))
        mgr = AsyncTaskManager(_StubExecutor(), store=store)

        handle = mgr.start_reaper(ttl_seconds=1.0, sweep_interval_ms=10)
        try:
            for _ in range(200):
                if store.list_expired_calls:
                    break
                await asyncio.sleep(0.01)
        finally:
            await handle.stop()

        assert store.list_expired_calls, "reaper never called TaskStore.list_expired"
        # The threshold is now - ttl_seconds, as in the TS and Rust SDKs.
        assert store.list_expired_calls[0] == pytest.approx(time.time() - 1.0, abs=5.0)
        assert store.list_calls == 0
        assert await store.get("old") is None

    @pytest.mark.asyncio
    async def test_reaper_leaves_a_terminal_record_without_completed_at(self) -> None:
        """``list_expired`` deliberately has no ``submitted_at`` fallback.

        ``cleanup()`` keeps that fallback as its own documented behaviour, so
        the two predicates differ and the reaper must use the store's.
        """
        store = _RecordingStore()
        await store.save(
            _record(
                "no-completed-at",
                TaskStatus.FAILED,
                submitted_at=time.time() - 5000.0,
                completed_at=None,
            )
        )
        mgr = AsyncTaskManager(_StubExecutor(), store=store)

        handle = mgr.start_reaper(ttl_seconds=1.0, sweep_interval_ms=10)
        try:
            for _ in range(200):
                if store.list_expired_calls:
                    break
                await asyncio.sleep(0.01)
        finally:
            await handle.stop()

        assert await store.get("no-completed-at") is not None
        # ...while the public cleanup() surface still reaps it.
        assert await mgr.cleanup(1.0) == 1
        assert await store.get("no-completed-at") is None

    @pytest.mark.asyncio
    async def test_reaper_survives_a_failing_store(self) -> None:
        """A raising ``list_expired`` warns and retries; it must not kill the loop."""

        class _BrokenStore(InMemoryTaskStore):
            def __init__(self) -> None:
                super().__init__()
                self.attempts = 0

            async def list_expired(self, before_timestamp: float) -> list[TaskInfo]:
                self.attempts += 1
                raise RuntimeError("backend unavailable")

        store = _BrokenStore()
        mgr = AsyncTaskManager(_StubExecutor(), store=store)

        handle = mgr.start_reaper(ttl_seconds=1.0, sweep_interval_ms=10)
        try:
            for _ in range(200):
                if store.attempts >= 2:
                    break
                await asyncio.sleep(0.01)
        finally:
            await handle.stop()

        assert store.attempts >= 2, "reaper loop stopped after the first failure"


# ---------------------------------------------------------------------------
# 4. Determined terminal outcomes survive cancellation races and snapshots
# ---------------------------------------------------------------------------


class TestPendingTerminalPreservation:
    @pytest.mark.asyncio
    async def test_nonretryable_acknowledgment_error_keeps_committed_result(self) -> None:
        class Store(InMemoryTaskStore):
            def __init__(self) -> None:
                super().__init__()
                self.committed = asyncio.Event()

            async def save(self, info: TaskInfo) -> None:
                await super().save(copy(info))
                if info.status is TaskStatus.COMPLETED:
                    self.committed.set()
                    raise TaskStoreError("save", "acknowledgment lost", retryable=False)

        store = Store()
        manager = AsyncTaskManager(_StubExecutor(), store=store)
        task_id = await manager.submit("demo.receipt", {})
        await asyncio.wait_for(store.committed.wait(), 1)

        await manager.shutdown()

        assert await manager.get_result_async(task_id) == {"ok": True}

    @pytest.mark.asyncio
    async def test_shutdown_waits_for_late_cancel_to_finish_its_terminal_write(self) -> None:
        class Store(InMemoryTaskStore):
            def __init__(self) -> None:
                super().__init__()
                self.initial_failure = asyncio.Event()
                self.cancel_is_writing = asyncio.Event()
                self.release_write = asyncio.Event()
                self.shutdown_listing = asyncio.Event()
                self.canceller: asyncio.Task[bool] | None = None

            async def save(self, info: TaskInfo) -> None:
                if info.status is TaskStatus.COMPLETED:
                    if asyncio.current_task() is not self.canceller:
                        self.initial_failure.set()
                        raise TaskStoreError("save", "result refused")
                    self.cancel_is_writing.set()
                    await self.release_write.wait()
                await super().save(copy(info))

            async def list(self, status: TaskStatus | None = None) -> list[TaskInfo]:
                if self.cancel_is_writing.is_set():
                    self.shutdown_listing.set()
                return await super().list(status)

        store = Store()
        manager = AsyncTaskManager(_StubExecutor(), store=store)
        task_id = await manager.submit("demo.receipt", {})
        await asyncio.wait_for(store.initial_failure.wait(), 1)
        store.canceller = asyncio.create_task(manager.cancel(task_id))
        await asyncio.wait_for(store.cancel_is_writing.wait(), 1)
        shutdown = asyncio.create_task(manager.shutdown())
        try:
            await asyncio.wait_for(store.shutdown_listing.wait(), 1)
            assert not shutdown.done()
        finally:
            store.release_write.set()
            cancelled = await asyncio.wait_for(store.canceller, 1)
            await asyncio.wait_for(shutdown, 1)

        assert cancelled is False
        assert await manager.get_result_async(task_id) == {"ok": True}

    @pytest.mark.asyncio
    async def test_shutdown_retries_a_transient_read_before_saving_result(self) -> None:
        class Store(InMemoryTaskStore):
            def __init__(self) -> None:
                super().__init__()
                self.initial_failure = asyncio.Event()
                self.recovering = False
                self.read_failed = False

            async def get(self, task_id: str) -> TaskInfo | None:
                if self.recovering and not self.read_failed:
                    self.read_failed = True
                    raise TaskStoreError("get", "temporary read failure")
                return await super().get(task_id)

            async def save(self, info: TaskInfo) -> None:
                if info.status is TaskStatus.COMPLETED and not self.recovering:
                    self.initial_failure.set()
                    raise TaskStoreError("save", "temporary write failure")
                await super().save(copy(info))

        store = Store()
        manager = AsyncTaskManager(_StubExecutor(), store=store)
        task_id = await manager.submit("demo.receipt", {})
        await asyncio.wait_for(store.initial_failure.wait(), 1)

        store.recovering = True
        await manager.shutdown()

        assert store.read_failed
        assert await manager.get_result_async(task_id) == {"ok": True}

    @pytest.mark.asyncio
    async def test_rejected_shutdown_fallback_stops_worker_and_remains_recoverable(self) -> None:
        class Store(InMemoryTaskStore):
            def __init__(self) -> None:
                super().__init__()
                self.initial_failure = asyncio.Event()
                self.allow_fallback = False

            async def save(self, info: TaskInfo) -> None:
                if info.status is TaskStatus.COMPLETED:
                    self.initial_failure.set()
                    raise TaskStoreError("save", "result refused")
                if info.status is TaskStatus.FAILED and not self.allow_fallback:
                    raise TaskStoreError("save", "fallback refused", retryable=False)
                await super().save(copy(info))

        store = Store()
        manager = AsyncTaskManager(_StubExecutor(), store=store)
        task_id = await manager.submit("demo.receipt", {})
        worker = manager._async_tasks[task_id]
        await asyncio.wait_for(store.initial_failure.wait(), 1)

        with pytest.raises(TaskStoreError, match="fallback refused"):
            await manager.shutdown()

        assert worker.done()
        active = await store.get(task_id)
        assert active is not None and active.status is TaskStatus.RUNNING
        store.allow_fallback = True
        await manager.shutdown()
        terminal = await store.get(task_id)
        assert terminal is not None and terminal.status is TaskStatus.FAILED

    @pytest.mark.asyncio
    async def test_cooperative_cancel_waits_for_execution_without_joining_store_retries(self) -> None:
        started = asyncio.Event()

        class DispatchExecutor(Executor):
            async def call_async(
                self,
                module_id: str,
                inputs: dict[str, Any] | None = None,
                context: Context | None = None,
                version_hint: str | None = None,
            ) -> dict[str, Any]:
                assert context is not None
                assert context.cancel_token is not None
                started.set()
                while not context.cancel_token.is_cancelled:
                    await asyncio.sleep(0)
                return {"ok": True}

        class Store(InMemoryTaskStore):
            online = False

            async def save(self, info: TaskInfo) -> None:
                if info.status is TaskStatus.COMPLETED and not self.online:
                    raise TaskStoreError("save", "temporary write failure")
                await super().save(copy(info))

        store = Store()
        manager = AsyncTaskManager(DispatchExecutor(Registry()), store=store)
        task_id = await manager.submit("demo.receipt", {}, Context.create())
        await asyncio.wait_for(started.wait(), 1)
        cancel = asyncio.create_task(manager.cancel(task_id))
        try:
            assert await asyncio.wait_for(asyncio.shield(cancel), 1) is False
        finally:
            store.online = True
            await asyncio.wait_for(cancel, 1)
            await manager.shutdown()

        assert await manager.get_result_async(task_id) == {"ok": True}

    @pytest.mark.asyncio
    async def test_late_cancel_does_not_overwrite_completed_result(self) -> None:
        from apcore_kit.runtime.errors import TaskStoreError

        class TransientCompletionStore(InMemoryTaskStore):
            def __init__(self) -> None:
                super().__init__()
                self.failed = asyncio.Event()

            async def save(self, info: TaskInfo) -> None:
                if info.status is TaskStatus.COMPLETED and not self.failed.is_set():
                    self.failed.set()
                    raise TaskStoreError("save", "transient")
                await super().save(copy(info))

        class ReceiptExecutor:
            writes = 0

            async def call_async(self, module_id: str, inputs: Any = None, context: Any = None, **kwargs: Any) -> Any:
                self.writes += 1
                return {"receipt": {"id": self.writes}}

        store = TransientCompletionStore()
        executor = ReceiptExecutor()
        mgr = AsyncTaskManager(executor, store=store)
        task_id = await mgr.submit("demo.receipt", {})
        await asyncio.wait_for(store.failed.wait(), 2)

        assert await mgr.cancel(task_id) is False
        info = await mgr.get_status_async(task_id)
        assert info is not None
        assert info.status is TaskStatus.COMPLETED
        assert info.result == {"receipt": {"id": 1}}
        assert executor.writes == 1
        await mgr.shutdown()

    @pytest.mark.asyncio
    async def test_nested_snapshot_mutation_does_not_change_store(self) -> None:
        class NestedExecutor:
            async def call_async(self, module_id: str, inputs: Any = None, context: Any = None, **kwargs: Any) -> Any:
                return {"receipt": {"id": 2}}

        store = InMemoryTaskStore()
        mgr = AsyncTaskManager(NestedExecutor(), store=store)
        task_id = await mgr.submit("demo.receipt", {})
        for _ in range(200):
            info = await mgr.get_status_async(task_id)
            if info is not None and info.status is TaskStatus.COMPLETED:
                break
            await asyncio.sleep(0.005)
        assert info is not None and info.status is TaskStatus.COMPLETED
        info.result["receipt"]["id"] = 99
        fresh = await mgr.get_status_async(task_id)
        assert fresh is not None and fresh.result == {"receipt": {"id": 2}}
        await mgr.shutdown()

    @pytest.mark.asyncio
    async def test_shutdown_degrades_unpersistable_result_to_terminal_record(self) -> None:
        from apcore_kit.runtime.errors import TaskStoreError

        class RejectCompletedStore(InMemoryTaskStore):
            async def save(self, info: TaskInfo) -> None:
                if info.status is TaskStatus.COMPLETED and info.result == {"value": 77}:
                    raise TaskStoreError("save", "result refused", retryable=True)
                await super().save(copy(info))

        class ValueExecutor:
            async def call_async(self, module_id: str, inputs: Any = None, context: Any = None, **kwargs: Any) -> Any:
                return {"value": 77}

        store = RejectCompletedStore()
        mgr = AsyncTaskManager(ValueExecutor(), store=store)
        task_id = await mgr.submit("demo.value", {})
        for _ in range(200):
            if task_id in mgr._pending_terminals:
                break
            await asyncio.sleep(0.005)
        assert task_id in mgr._pending_terminals
        await mgr.shutdown()
        info = await store.get(task_id)
        assert info is not None
        assert info.status is TaskStatus.FAILED
        assert info.result is None
        assert task_id not in mgr._pending_terminals


class TestShutdownPreservesInFlightTerminalWrites:
    @pytest.mark.asyncio
    async def test_shutdown_does_not_cancel_an_in_progress_terminal_save(self) -> None:
        class Store(InMemoryTaskStore):
            def __init__(self) -> None:
                super().__init__()
                self.writing = asyncio.Event()
                self.release = asyncio.Event()
                self.write_cancelled = False
                self.completed_once = False

            async def save(self, info: TaskInfo) -> None:
                if info.status is TaskStatus.COMPLETED and not self.completed_once:
                    self.completed_once = True
                    self.writing.set()
                    try:
                        await self.release.wait()
                    except asyncio.CancelledError:
                        self.write_cancelled = True
                        raise
                await super().save(copy(info))

        store = Store()
        manager = AsyncTaskManager(_StubExecutor(), store=store)
        task_id = await manager.submit("demo.receipt", {})
        await asyncio.wait_for(store.writing.wait(), 1)

        shutdown = asyncio.create_task(manager.shutdown())
        try:
            await asyncio.sleep(0)
            assert not shutdown.done()
            assert store.write_cancelled is False
        finally:
            store.release.set()
            await asyncio.wait_for(shutdown, 1)

        assert store.write_cancelled is False
        assert await manager.get_result_async(task_id) == {"ok": True}


class TestGetResultSnapshotIsolation:
    @pytest.mark.asyncio
    async def test_mutating_get_result_snapshot_does_not_change_store(self) -> None:
        class NestedExecutor:
            async def call_async(
                self, module_id: str, inputs: Any = None, context: Any = None, **kwargs: Any
            ) -> Any:
                return {"receipt": {"id": 3}}

        manager = AsyncTaskManager(NestedExecutor())
        task_id = await manager.submit("demo.receipt", {})
        for _ in range(200):
            info = await manager.get_status_async(task_id)
            if info is not None and info.status is TaskStatus.COMPLETED:
                break
            await asyncio.sleep(0.005)
        result = manager.get_result(task_id)
        result["receipt"]["id"] = 99
        fresh = await manager.get_status_async(task_id)
        assert fresh is not None and fresh.result == {"receipt": {"id": 3}}
        await manager.shutdown()
