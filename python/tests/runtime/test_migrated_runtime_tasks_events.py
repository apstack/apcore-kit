"""Kit-home drivers for async-task, event-delivery, and circuit-breaker fixtures."""

from __future__ import annotations

import asyncio
import time
from datetime import datetime, timezone
from typing import Any

import pytest

from apcore.errors import ModuleError
from apcore_kit.runtime.errors import TaskLimitExceededError
from apcore_kit.runtime import (
    ApCoreEvent,
    AsyncRetryConfig,
    AsyncTaskManager,
    EventEmitter,
    EventRetryConfig,
    InMemoryTaskStore,
    TaskInfo,
    TaskStatus,
)
from tests._kit_fixtures import load_fixture

_CANCELLATION = {c["id"]: c for c in load_fixture("async_task_cancellation.json")["test_cases"]}
_EVOLUTION = {c["id"]: c for c in load_fixture("async_task_evolution.json")["test_cases"]}
_DELIVERY = {c["id"]: c for c in load_fixture("event_delivery_semantics.json")["test_cases"]}


class _BlockingExecutor:
    async def call_async(self, module_id: str, inputs=None, context=None, version_hint=None):
        await asyncio.sleep(5)
        return {}


def _task_info(spec: dict[str, Any]) -> TaskInfo:
    return TaskInfo(
        task_id=spec["task_id"],
        module_id=spec["module_id"],
        status=TaskStatus(spec["status"]),
        submitted_at=spec["submitted_at"],
        started_at=spec.get("started_at"),
        completed_at=spec.get("completed_at"),
        result=spec.get("result"),
        error=spec.get("error"),
        retry_count=spec.get("retry_count", 0),
        max_retries=spec.get("max_retries", 0),
    )


@pytest.mark.asyncio
async def test_async_task_cancellation_fixture() -> None:
    case = _CANCELLATION["submit_over_capacity_raises_task_limit_exceeded"]
    manager = AsyncTaskManager(
        _BlockingExecutor(),
        max_concurrent=case["max_concurrent"],
        max_tasks=case["max_tasks"],
    )
    first = await manager.submit("demo.blocking", {})
    try:
        with pytest.raises(TaskLimitExceededError) as caught:
            await manager.submit("demo.blocking", {})
        assert caught.value.code == case["expected_error"]
    finally:
        await manager.cancel(first)
        await manager.shutdown()


@pytest.mark.asyncio
async def test_async_task_cancel_during_backoff_stops_retries() -> None:
    case = _CANCELLATION["cancel_during_backoff_stops_further_retries"]
    attempts = [0]

    class _AlwaysFail:
        async def call_async(self, module_id: str, inputs=None, context=None, version_hint=None):
            attempts[0] += 1
            raise ModuleError(
                "MODULE_EXECUTE_ERROR",
                "boom",
                details={"execution_state": "not_executed"},
                retryable=True,
            )

    manager = AsyncTaskManager(_AlwaysFail())
    task_id = await manager.submit(
        "demo.fail",
        {},
        retry_policy=AsyncRetryConfig(
            max_retries=case["max_retries"],
            retry_delay_ms=case["retry_delay_ms"],
            backoff_multiplier=case["backoff_multiplier"],
        ),
    )
    for _ in range(100):
        if attempts[0] >= 1:
            break
        await asyncio.sleep(0.01)
    await asyncio.sleep(0.02)
    assert await manager.cancel(task_id) is True
    before = attempts[0]
    await asyncio.sleep(0.05)
    assert attempts[0] == before
    assert manager.get_status(task_id).status == TaskStatus.CANCELLED
    await manager.shutdown()


@pytest.mark.asyncio
async def test_async_task_evolution_store_retry_and_reaper(monkeypatch) -> None:
    default_manager = AsyncTaskManager(_BlockingExecutor())
    assert isinstance(default_manager._store, InMemoryTaskStore)
    assert _EVOLUTION["in_memory_store_default"]["expected"]["store_type"] == "InMemoryTaskStore"
    await default_manager.shutdown()

    class RedisTaskStore(InMemoryTaskStore):
        pass

    custom = RedisTaskStore()
    manager = AsyncTaskManager(_BlockingExecutor(), store=custom)
    assert manager._store is custom
    assert _EVOLUTION["custom_store_injected"]["expected"]["store_type"] == "RedisTaskStore"

    save = _EVOLUTION["task_store_save_and_get"]
    await custom.save(_task_info(save["task_info"]))
    found = await custom.get(save["lookup_id"])
    assert found is not None
    assert found.task_id == save["expected"]["task_id"]
    assert found.status.value == save["expected"]["status"]
    assert found.result == save["expected"]["result"]

    listing = _EVOLUTION["task_store_list_by_status"]
    store = InMemoryTaskStore()
    for spec in listing["stored_tasks"]:
        await store.save(_task_info(spec))
    completed = await store.list(TaskStatus(listing["status_filter"]))
    assert [item.task_id for item in completed] == listing["expected"]["task_ids"]

    backoff = _EVOLUTION["backoff_multiplier_applied"]
    retry = AsyncRetryConfig(**backoff["retry_config"])
    for attempt in range(6):
        assert int(retry.compute_delay_ms(attempt)) == backoff["expected"][f"attempt_{attempt}_delay_ms"]

    exhausted = _EVOLUTION["max_retries_exhausted_becomes_failed"]
    attempts = [0]

    class _AlwaysFail:
        async def call_async(self, module_id: str, inputs=None, context=None, version_hint=None):
            attempts[0] += 1
            raise ModuleError(
                "MODULE_EXECUTE_ERROR",
                "persistent",
                details={"execution_state": "not_executed"},
                retryable=True,
            )

    failing = AsyncTaskManager(_AlwaysFail())
    task_id = await failing.submit(
        "worker.always_fails",
        {},
        retry_policy=AsyncRetryConfig(max_retries=exhausted["retry_config"]["max_retries"], retry_delay_ms=15),
    )
    for _ in range(200):
        status = failing.get_status(task_id)
        if status and status.status == TaskStatus.FAILED:
            break
        await asyncio.sleep(0.01)
    status = failing.get_status(task_id)
    assert status.status == TaskStatus.FAILED
    assert status.retry_count == exhausted["expected"]["retry_count"]
    assert status.error
    await failing.shutdown()

    expired = _EVOLUTION["reaper_deletes_expired_tasks"]
    store = InMemoryTaskStore()
    for spec in expired["stored_tasks"]:
        await store.save(_task_info(spec))
    reaper = AsyncTaskManager(_BlockingExecutor(), store=store)
    monkeypatch.setattr(time, "time", lambda: expired["now_timestamp"])
    assert await reaper.cleanup(max_age_seconds=3600) == len(expired["expected"]["deleted_task_ids"])
    assert sorted(item.task_id for item in await store.list()) == sorted(expired["expected"]["remaining_task_ids"])

    running = _EVOLUTION["reaper_skips_running_tasks"]
    store = InMemoryTaskStore()
    for spec in running["stored_tasks"]:
        await store.save(_task_info(spec))
    reaper = AsyncTaskManager(_BlockingExecutor(), store=store)
    monkeypatch.setattr(time, "time", lambda: running["now_timestamp"])
    assert await reaper.cleanup(max_age_seconds=3600) == 0
    assert sorted(item.task_id for item in await store.list()) == sorted(running["expected"]["remaining_task_ids"])
    await manager.shutdown()


def test_event_delivery_retry_and_dlq_fixture() -> None:
    transient = _DELIVERY["retry_succeeds_before_exhaustion"]
    attempts = [0]
    received: list[ApCoreEvent] = []
    dlq: list[ApCoreEvent] = []

    class _Transient:
        event_pattern = "apcore.test.*"
        retry = EventRetryConfig(
            max_attempts=transient["setup"]["subscriber"]["retry"]["max_attempts"],
            initial_backoff_ms=transient["setup"]["subscriber"]["retry"]["initial_backoff_ms"],
            max_backoff_ms=transient["setup"]["subscriber"]["retry"]["max_backoff_ms"],
            backoff_multiplier=transient["setup"]["subscriber"]["retry"]["backoff_multiplier"],
        )

        async def on_event(self, event: ApCoreEvent) -> None:
            attempts[0] += 1
            if attempts[0] <= 2:
                raise RuntimeError("transient")
            received.append(event)

    class _Dlq:
        event_pattern = "apcore.event.delivery_failed"

        async def on_event(self, event: ApCoreEvent) -> None:
            dlq.append(event)

    emitter = EventEmitter()
    emitter.subscribe(_Transient())
    emitter.subscribe(_Dlq())
    emitter.emit(
        ApCoreEvent(
            event_type=transient["trigger"]["event"]["name"],
            module_id=None,
            timestamp=datetime.now(timezone.utc).isoformat(),
            severity="info",
            data=transient["trigger"]["event"]["payload"],
        )
    )
    emitter.flush(timeout=5)
    emitter.shutdown(timeout=5)
    assert attempts[0] == transient["expected"]["attempt_count"]
    assert len(received) == 1
    assert not dlq

    permanent = _DELIVERY["permanent_failure_emits_dlq_event"]
    attempts = [0]
    dlq = []

    class _AlwaysFail:
        event_pattern = "apcore.health.*"
        subscriber_id = permanent["setup"]["subscriber"]["id"]
        retry = EventRetryConfig(
            max_attempts=permanent["setup"]["subscriber"]["retry"]["max_attempts"],
            initial_backoff_ms=permanent["setup"]["subscriber"]["retry"]["initial_backoff_ms"],
        )

        async def on_event(self, event: ApCoreEvent) -> None:
            attempts[0] += 1
            raise RuntimeError("permanent")

    class _Dlq2:
        event_pattern = "apcore.event.delivery_failed"

        async def on_event(self, event: ApCoreEvent) -> None:
            dlq.append(event)

    emitter = EventEmitter()
    emitter.subscribe(_AlwaysFail())
    emitter.subscribe(_Dlq2())
    emitter.emit(
        ApCoreEvent(
            event_type=permanent["trigger"]["event"]["name"],
            module_id=None,
            timestamp=datetime.now(timezone.utc).isoformat(),
            severity="warning",
            data=permanent["trigger"]["event"]["payload"],
        )
    )
    emitter.flush(timeout=5)
    emitter.shutdown(timeout=5)
    assert attempts[0] == permanent["expected"]["attempt_count"]
    assert len(dlq) == 1
    for key in permanent["expected"]["dlq_event"]["data_required_keys"]:
        assert key in dlq[0].data
    assert dlq[0].data["subscriber_id"] == permanent["setup"]["subscriber"]["id"]
    assert dlq[0].data["attempt_count"] == permanent["expected"]["attempt_count"]
