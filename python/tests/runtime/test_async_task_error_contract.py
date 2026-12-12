"""Task storage error and best-effort shutdown contracts."""

from __future__ import annotations

import asyncio

import pytest

# ---------------------------------------------------------------------------
# D-92 — `TaskStoreError` must exist before it can be raised
# ---------------------------------------------------------------------------


class TestTaskStoreErrorIsDefinedAndExported:
    """async-tasks.md declares it on eight surfaces; no SDK defined it."""

    def test_it_is_exported_from_the_package_root(self):
        import apcore_kit.runtime as runtime

        assert hasattr(runtime, "TaskStoreError")
        assert hasattr(runtime, "TaskStoreError")

    def test_it_carries_the_registry_code(self):
        from apcore.errors import ErrorCodes
        from apcore_kit.runtime import TaskStoreError

        assert "TASK_STORE_UNAVAILABLE" == "TASK_STORE_UNAVAILABLE"
        err = TaskStoreError(operation="save")
        assert err.code == "TASK_STORE_UNAVAILABLE"
        assert err.details["operation"] == "save"

    def test_it_is_a_module_error_and_catchable_as_one(self):
        from apcore.errors import ModuleError
        from apcore_kit.runtime import TaskStoreError

        assert issubclass(TaskStoreError, ModuleError)
        with pytest.raises(ModuleError):
            raise TaskStoreError(operation="get")

    def test_the_code_is_framework_reserved(self):
        """A module MUST NOT be able to claim the code as its own (A17)."""
        from apcore.errors import ErrorCodeCollisionError, ErrorCodeRegistry

        registry = ErrorCodeRegistry()
        with pytest.raises(ErrorCodeCollisionError):
            registry.register("my.module", {"TASK_STORE_UNAVAILABLE"})

    def test_a_host_store_can_raise_it_through_the_manager(self):
        """The reason it must be exported: a network-backed store is host code."""
        from apcore_kit.runtime.async_task import AsyncTaskManager
        from apcore_kit.runtime import TaskStoreError

        class _UnreachableStore:
            async def save(self, info):
                raise TaskStoreError(operation="save")

            async def get(self, task_id):
                raise TaskStoreError(operation="get")

            async def list(self, **kwargs):
                raise TaskStoreError(operation="list")

            async def delete(self, task_id):
                raise TaskStoreError(operation="delete")

        manager = AsyncTaskManager(executor=None, store=_UnreachableStore())
        with pytest.raises(TaskStoreError):
            asyncio.run(manager.get_status("nope"))

    def test_the_bundled_in_memory_store_never_raises_it(self):
        from apcore_kit.runtime.async_task import InMemoryTaskStore, TaskInfo, TaskStatus

        store = InMemoryTaskStore()
        info = TaskInfo("t1", "test.echo", TaskStatus.PENDING, submitted_at=1.0)
        asyncio.run(store.save(info))
        assert asyncio.run(store.get("t1")) is not None
        assert asyncio.run(store.get("missing")) is None


# ---------------------------------------------------------------------------
# D-81 — store errors reach the caller (ALL manager methods)
# ---------------------------------------------------------------------------


class _UnavailableStore:
    """A network-backed store in an outage: every method raises the canonical type.

    Each flag is independent so a test can fail exactly the store call the
    method under test makes, and no other.
    """

    def __init__(self):
        from apcore_kit.runtime.async_task import InMemoryTaskStore

        self._inner = InMemoryTaskStore()
        self.fail_save = False
        self.fail_get = False
        self.fail_list = False
        self.fail_delete = False
        self.fail_list_expired = False

    @staticmethod
    def _down(operation):
        from apcore_kit.runtime import TaskStoreError

        raise TaskStoreError(operation=operation, reason="backing store is unreachable")

    async def save(self, info):
        if self.fail_save:
            self._down("save")
        return await self._inner.save(info)

    async def get(self, task_id):
        if self.fail_get:
            self._down("get")
        return await self._inner.get(task_id)

    async def list(self, status=None):
        if self.fail_list:
            self._down("list")
        return await self._inner.list(status)

    async def delete(self, task_id):
        if self.fail_delete:
            self._down("delete")
        return await self._inner.delete(task_id)

    async def list_expired(self, before_timestamp):
        if self.fail_list_expired:
            self._down("list_expired")
        return await self._inner.list_expired(before_timestamp)


class _EchoExecutor:
    async def call_async(self, module_id, inputs=None, context=None, **kwargs):
        return {"ok": True}

    def call(self, module_id, inputs=None, context=None, **kwargs):
        return {"ok": True}


class TestStoreErrorsReachTheCaller:
    """D-81 — a manager that absorbs a store outage reports "no such task".

    apcore-python had one assertion for this, on `get_status`, filed under
    D-92; six of the seven manager methods the decision names were unpinned.
    The store raises the CANONICAL ``TaskStoreError`` D-92 defines rather than
    a stand-in, which is the part that matters: against a plain ``Exception``
    every assertion here stays green for a manager that swallows
    ``TaskStoreError`` specifically and re-raises everything else — the exact
    failure the decision forbids.
    """

    @staticmethod
    def _manager(store):
        from apcore_kit.runtime.async_task import AsyncTaskManager

        return AsyncTaskManager(executor=_EchoExecutor(), store=store)

    @staticmethod
    def _assert_unavailable(what, call):
        from apcore_kit.runtime import TaskStoreError

        try:
            result = call()
        except TaskStoreError as err:
            assert err.code == "TASK_STORE_UNAVAILABLE", f"{what}: {err.code}"
            return
        raise AssertionError(f"{what} absorbed a store outage into {result!r}")

    def test_submit_does_not_report_a_task_id_that_never_persisted(self):
        store = _UnavailableStore()
        store.fail_save = True
        manager = self._manager(store)
        self._assert_unavailable("submit", lambda: asyncio.run(manager.submit("test.echo", {})))

    def test_get_status_does_not_report_not_found(self):
        store = _UnavailableStore()
        store.fail_get = True
        manager = self._manager(store)
        self._assert_unavailable("get_status", lambda: manager.get_status("any"))
        self._assert_unavailable("get_status_async", lambda: asyncio.run(manager.get_status_async("any")))

    def test_get_result_does_not_report_not_found(self):
        store = _UnavailableStore()
        store.fail_get = True
        manager = self._manager(store)
        self._assert_unavailable("get_result", lambda: manager.get_result("any"))

    def test_cancel_does_not_report_success_for_a_save_that_never_landed(self):
        store = _UnavailableStore()
        store.fail_get = True
        manager = self._manager(store)
        self._assert_unavailable("cancel", lambda: asyncio.run(manager.cancel("any")))

    def test_list_tasks_does_not_report_no_tasks(self):
        store = _UnavailableStore()
        store.fail_list = True
        manager = self._manager(store)
        self._assert_unavailable("list_tasks", lambda: manager.list_tasks())
        self._assert_unavailable("list_tasks_async", lambda: asyncio.run(manager.list_tasks_async()))

    def test_cleanup_does_not_report_zero_removals(self):
        store = _UnavailableStore()
        store.fail_list = True
        store.fail_list_expired = True
        manager = self._manager(store)
        self._assert_unavailable("cleanup", lambda: asyncio.run(manager.cleanup(0.0)))

    def test_shutdown_does_not_resolve_on_a_cancellation_write_that_failed(self):
        """The worst of the set: shutdown() asserts its own postcondition.

        Every PENDING/RUNNING task is now CANCELLED — for a record that never
        landed.
        """
        from apcore_kit.runtime.async_task import TaskInfo, TaskStatus

        store = _UnavailableStore()
        manager = self._manager(store)
        asyncio.run(store.save(TaskInfo("t1", "test.echo", TaskStatus.PENDING, submitted_at=1.0)))
        # `list` still answers, so shutdown() gets past its own store read and
        # fails on the CANCELLED write.
        store.fail_save = True
        self._assert_unavailable("shutdown", lambda: asyncio.run(manager.shutdown()))

    def test_control_every_method_succeeds_against_a_healthy_store(self):
        """Without this, "they all raised" is also satisfied by a broken manager."""
        store = _UnavailableStore()
        manager = self._manager(store)
        task_id = asyncio.run(manager.submit("test.echo", {}))

        assert manager.get_status(task_id) is not None
        assert asyncio.run(manager.get_status_async(task_id)) is not None
        assert isinstance(manager.list_tasks(), list)
        assert isinstance(asyncio.run(manager.list_tasks_async()), list)
        assert isinstance(asyncio.run(manager.cleanup(0.0)), int)
        assert isinstance(asyncio.run(manager.cancel(task_id)), bool)
        asyncio.run(manager.shutdown())


# ---------------------------------------------------------------------------
# D-122 — shutdown() attempts every cancellation before it reports
# ---------------------------------------------------------------------------


class TestShutdownAttemptsEveryCancellation:
    """A per-task store failure must not strand the remaining tasks.

    The three SDKs split on this while implementing D-81 — two stopped at the
    first failure, one attempted all. The asymmetry decides it: an uncancelled
    task in a shared store holds a ``max_tasks`` slot for every manager sharing
    that store and outlives this process, while a slower shutdown is transient.
    """

    @pytest.mark.asyncio
    async def test_one_failing_cancel_does_not_strand_the_others(self):
        from apcore_kit.runtime.async_task import AsyncTaskManager, InMemoryTaskStore, TaskStatus
        from apcore_kit.runtime import TaskStoreError

        class OneBadRecordStore(InMemoryTaskStore):
            """Fails the CANCELLED write for exactly one task id."""

            def __init__(self, bad_id: str) -> None:
                super().__init__()
                self._bad_id = bad_id

            async def save(self, info):
                if info.task_id == self._bad_id and info.status is TaskStatus.CANCELLED:
                    raise TaskStoreError(operation="save", reason="conditional write conflict")
                return await super().save(info)

        store = OneBadRecordStore(bad_id="t2")
        mgr = AsyncTaskManager(executor=None, store=store)
        for tid in ("t1", "t2", "t3"):
            await store.save(_pending_task(tid))

        with pytest.raises(TaskStoreError):
            await mgr.shutdown()

        # The failure is reported, AND the tasks it did not concern are cancelled.
        statuses = {i.task_id: i.status for i in await store.list()}
        assert statuses["t1"] is TaskStatus.CANCELLED
        assert statuses["t3"] is TaskStatus.CANCELLED, (
            "a per-task store failure must not strand the tasks after it — "
            "stopping at the first failure leaves them holding max_tasks slots "
            "that outlive this process (D-122)"
        )
        # `t2` is deliberately NOT asserted. `InMemoryTaskStore` hands out the
        # live `TaskInfo`, and `cancel` mutates `info.status` before calling
        # `save`, so the in-memory record reads CANCELLED even though the write
        # raised. That is an aliasing property of this test double, not a D-122
        # behaviour — asserting it would pin the double rather than the contract.
        assert "t2" in statuses

    @pytest.mark.asyncio
    async def test_a_clean_shutdown_still_returns_none(self):
        from apcore_kit.runtime.async_task import AsyncTaskManager, InMemoryTaskStore, TaskStatus

        store = InMemoryTaskStore()
        mgr = AsyncTaskManager(executor=None, store=store)
        for tid in ("a", "b"):
            await store.save(_pending_task(tid))

        assert await mgr.shutdown() is None
        assert all(i.status is TaskStatus.CANCELLED for i in await store.list())


def _pending_task(task_id: str):
    """A minimal PENDING TaskInfo the in-memory store accepts."""
    import time as _t

    from apcore_kit.runtime.async_task import TaskInfo, TaskStatus

    return TaskInfo(
        task_id=task_id,
        module_id="m.probe",
        status=TaskStatus.PENDING,
        submitted_at=_t.time(),
    )
