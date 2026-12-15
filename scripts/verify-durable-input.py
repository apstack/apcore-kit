"""Exercise durable input recovery through Core and a real local MCP client.

Run with matching local APCore and MCP candidate sources or distributions.
SQLite contains the entire synthetic delivery effect and its completion record.
"""

import asyncio
import json
import os
import sqlite3
import subprocess
import sys
import time
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Literal
from uuid import uuid4

import httpx
from apcore import (
    APCore,
    APCoreOptions,
    Identity,
    InputRequiredError,
    ModuleError,
    prepare_input_resume,
)
from apcore.audit import InMemoryAuditSink
from apcore.authorizer import AccessDecision, AuthorizationRequest
from apcore.policy import PolicyEvaluationRequest
from apcore_kit._internal.surface_executor import compile_authenticated_entry
from apcore_kit.config import ACL, ACLAuthorizer, ACLRule
from apcore_kit.mcp import APCoreMCP, InMemoryApprovalStore
from mcp.client.session import ClientSession
from mcp.client.streamable_http import streamable_http_client
from pydantic import BaseModel

MODULE = "delivery.confirm"
VERSION = "1.2.3"
CRASH_EXIT = 73


def now_ms() -> int:
    return time.time_ns() // 1_000_000


@contextmanager
def transaction(path: Path) -> Iterator[sqlite3.Connection]:
    with closing(sqlite3.connect(path, timeout=15)) as db, db:
        db.execute("PRAGMA foreign_keys = ON")
        db.execute("BEGIN IMMEDIATE")
        yield db


def issue(path: Path) -> None:
    request_id = uuid4().hex
    expiry = now_ms() + 120_000
    record = {
        "request_id": request_id,
        "expires_at_ms": expiry,
        "module_id": MODULE,
        "module_version": VERSION,
        "caller_id": None,
        "owner": {"issuer": "delivery-test", "type": "user", "id": "alice"},
        "arguments": {"job": "job-7"},
    }
    owner_key = json.dumps(record["owner"], sort_keys=True)
    job = record["arguments"]["job"]
    with transaction(path) as db:
        db.execute(
            """CREATE TABLE IF NOT EXISTS requests (
                id TEXT PRIMARY KEY, owner TEXT NOT NULL, job TEXT NOT NULL, record TEXT NOT NULL,
                UNIQUE(owner, job)
            )"""
        )
        db.execute(
            "CREATE TABLE IF NOT EXISTS deliveries (id TEXT PRIMARY KEY REFERENCES requests(id), result TEXT NOT NULL)"
        )
        db.execute(
            "INSERT INTO requests VALUES (?, ?, ?, ?) ON CONFLICT(owner, job) DO NOTHING",
            (request_id, owner_key, job, json.dumps(record)),
        )
        stored = db.execute(
            "SELECT record FROM requests WHERE owner = ? AND job = ?", (owner_key, job)
        ).fetchone()
        assert stored is not None
        request = json.loads(stored[0])
    raise InputRequiredError(request["request_id"], request["expires_at_ms"])


class Delivery(BaseModel):
    job: str
    answer: Literal["north", "south"]


async def resume(path: Path, request_id: str, answer: str, mode: str) -> dict:
    with closing(sqlite3.connect(path, timeout=15)) as db:
        row = db.execute(
            "SELECT record FROM requests WHERE id = ?", (request_id,)
        ).fetchone()
    record = json.loads(row[0]) if row else None
    identity = Identity(
        "alice",
        "user",
        () if mode == "revoked" else ("dispatcher",),
        issuer="other" if mode == "foreign" else "delivery-test",
    )
    try:
        binding = prepare_input_resume(record, answer, identity, None, now_ms())
    except ModuleError as error:
        return {"code": error.code}

    after_approval = False
    saw_answer_conflict = False
    saw_expiry_at_write = False

    def clock() -> int:
        return (
            int(record["expires_at_ms"])
            if mode == "expired" and after_approval
            else now_ms()
        )

    class Authenticator:
        def authenticate(self, headers: dict[str, str]) -> Identity | None:
            return (
                identity if headers.get("authorization") == "Bearer fixture" else None
            )

    class ResumeAuthorizer(ACLAuthorizer):
        async def authorize(self, request: AuthorizationRequest) -> AccessDecision:
            decision = await super().authorize(request)
            if request.phase != "post_validation" or decision.verdict == "deny":
                return decision
            if request.inputs is None:
                return AccessDecision("deny")
            snapshot = PolicyEvaluationRequest(
                module_id=request.module_id,
                module_version=request.module_version,
                caller_id=request.caller_id,
                identity=request.context.identity,
                arguments=request.inputs,
                sensitive_fields=(),
            )
            return (
                decision
                if binding.matches(snapshot, clock())
                else AccessDecision("deny")
            )

    acl = ACL(
        [
            ACLRule(
                callers=["@external"],
                targets=[MODULE],
                effect="allow",
                conditions={"roles": ["dispatcher"]},
            ),
        ],
        default_effect="deny",
    )
    audit = InMemoryAuditSink()
    authorizer = ResumeAuthorizer(acl)
    core = APCore(options=APCoreOptions(authorizer=authorizer, audit_sink=audit))

    @core.module(
        MODULE,
        version="2.0.0" if mode == "wrong-version" else VERSION,
        description="Apply a confirmed delivery destination",
        requires_approval=True,
    )
    def apply(
        job: str, answer: Literal["north", "south"], input_request_id: str
    ) -> Delivery:
        nonlocal saw_answer_conflict, saw_expiry_at_write
        with transaction(path) as db:
            current = db.execute(
                "SELECT record FROM requests WHERE id = ?", (input_request_id,)
            ).fetchone()
            write_time = (
                record["expires_at_ms"] if mode == "expired-at-write" else clock()
            )
            saw_expiry_at_write = write_time >= record["expires_at_ms"]
            if not current or json.loads(current[0]) != record or saw_expiry_at_write:
                raise ModuleError(
                    "INPUT_RESUME_UNAVAILABLE", "Input request unavailable"
                )
            finished = db.execute(
                "SELECT result FROM deliveries WHERE id = ?", (input_request_id,)
            ).fetchone()
            if finished:
                result = Delivery.model_validate_json(finished[0])
                if result.answer != answer:
                    saw_answer_conflict = True
                    raise ModuleError(
                        "INPUT_ANSWER_CONFLICT",
                        "The completed request has a different answer",
                    )
                return result
            result = Delivery(job=job, answer=answer)
            db.execute(
                "INSERT INTO deliveries VALUES (?, ?)",
                (input_request_id, result.model_dump_json()),
            )
            if mode == "crash":
                os._exit(CRASH_EXIT)
            return result

    reviews = InMemoryApprovalStore()
    authenticator = Authenticator()
    bound = compile_authenticated_entry(
        core.registry, authorizer=authorizer, audit_sink=audit, authenticator=authenticator
    )
    mcp = APCoreMCP(
        bound,
        authenticator=authenticator,
        approval_store=reviews,
        async_tasks=False,
    )
    try:
        async with (
            mcp.async_serve() as app,
            httpx.AsyncClient(
                transport=httpx.ASGITransport(app=app),
                headers={"Authorization": "Bearer fixture"},
            ) as client,
            streamable_http_client(
                "http://localhost/mcp/", http_client=client, terminate_on_close=False
            ) as (read, write),
            ClientSession(read, write) as session,
        ):
            await session.initialize()
            arguments = binding.arguments
            pending = await session.call_tool(MODULE, arguments)
            assert pending.is_error
            if mode == "invalid-answer":
                assert not (pending.meta or {}).get("apcore", {}).get("approval")
                assert "validation" in pending.content[0].text.lower()
                return {"mode": mode}
            if mode == "wrong-version":
                assert not (pending.meta or {}).get("apcore", {}).get("approval")
                assert pending.content[0].text == "Access denied"
                (entry,) = audit.records
                assert entry.auth_phase == "post_validation"
                assert entry.error_code == "ACL_DENIED"
                assert entry.execution_state == "not_executed"
                return {"mode": mode}
            if mode == "revoked":
                assert pending.meta is None or "approval" not in pending.meta.get(
                    "apcore", {}
                )
                assert "denied" in pending.content[0].text.lower()
                return {"mode": mode}
            approval = pending.meta["apcore"]["approval"]
            correlation_id, credential = approval["approvalId"], approval["resumeToken"]
            assert len({request_id, correlation_id, credential}) == 3
            assert credential not in repr(pending.content)
            assert await reviews.resolve(correlation_id, approved=mode != "denied")
            after_approval = True
            if mode == "tampered":
                arguments["answer"] = "south"
            resumed = await session.call_tool(
                MODULE, arguments, meta={"approvalId": credential}
            )
            assert credential not in repr(audit.records)
            if mode == "competing" and resumed.is_error:
                assert saw_answer_conflict
                return {"mode": "conflicting"}
            if mode in {
                "denied",
                "tampered",
                "expired",
                "expired-at-write",
                "conflicting",
            }:
                assert resumed.is_error, resumed
                if mode == "conflicting":
                    assert saw_answer_conflict
                if mode == "expired-at-write":
                    assert saw_expiry_at_write
                return {"mode": mode}
            assert not resumed.is_error, resumed
            assert any(
                entry.phase == "intent"
                and entry.approval_correlation_id == correlation_id
                for entry in audit.records
            )
            return resumed.structured_content
    finally:
        await bound.close()
        await core.shutdown()


def child(*args: object, expected_exit: int = 0) -> dict:
    result = subprocess.run(
        [sys.executable, __file__, *map(str, args)],
        check=False,
        capture_output=True,
        text=True,
        timeout=45,
    )
    assert result.returncode == expected_exit, (result.stdout, result.stderr)
    if expected_exit:
        return {}
    return json.loads(result.stdout.splitlines()[-1])


def count_effects(path: Path) -> int:
    with closing(sqlite3.connect(path, timeout=15)) as db:
        return db.execute("SELECT count(*) FROM deliveries").fetchone()[0]


def verify() -> None:
    with TemporaryDirectory(prefix="atlas-durable-input-") as tmp:
        path = Path(tmp) / "delivery.sqlite3"
        pending = child("issue", path)
        assert pending["code"] == "INPUT_REQUIRED"
        assert set(pending["details"]) == {"request_id", "expires_at_ms"}
        assert child("issue", path)["details"] == pending["details"]
        request_id = pending["details"]["request_id"]
        # Another host can persist the same JSON integer with a decimal point.
        # Resume it through a fresh process without converting it in the host.
        with transaction(path) as db:
            (stored,) = db.execute(
                "SELECT record FROM requests WHERE id = ?", (request_id,)
            ).fetchone()
            record = json.loads(stored)
            record["expires_at_ms"] = float(record["expires_at_ms"])
            db.execute(
                "UPDATE requests SET record = ? WHERE id = ?",
                (json.dumps(record), request_id),
            )
        for mode in (
            "denied",
            "revoked",
            "tampered",
            "expired",
            "expired-at-write",
            "wrong-version",
        ):
            assert child("resume", path, request_id, "north", mode) == {"mode": mode}
            assert count_effects(path) == 0
        assert child("resume", path, request_id, "north", "foreign") == {
            "code": "INPUT_RESUME_UNAVAILABLE"
        }
        assert child("resume", path, request_id, "unknown", "invalid-answer") == {
            "mode": "invalid-answer"
        }
        child("resume", path, request_id, "north", "crash", expected_exit=CRASH_EXIT)
        assert count_effects(path) == 0
        with ThreadPoolExecutor(max_workers=2) as pool:
            outcomes = [
                pool.submit(child, "resume", path, request_id, "north", "approved")
                for _ in range(2)
            ]
            for outcome in outcomes:
                assert outcome.result() == {"job": "job-7", "answer": "north"}
        assert count_effects(path) == 1
        assert child("resume", path, request_id, "north", "denied") == {
            "mode": "denied"
        }
        assert child("resume", path, request_id, "north", "revoked") == {
            "mode": "revoked"
        }
        assert child("resume", path, request_id, "south", "conflicting") == {
            "mode": "conflicting"
        }
        assert count_effects(path) == 1
        competing_path = Path(tmp) / "competing.sqlite3"
        competing_id = child("issue", competing_path)["details"]["request_id"]
        with ThreadPoolExecutor(max_workers=2) as pool:
            futures = [
                pool.submit(
                    child, "resume", competing_path, competing_id, answer, "competing"
                )
                for answer in ("north", "south")
            ]
            outcomes = [future.result() for future in futures]
        assert outcomes.count({"mode": "conflicting"}) == 1
        assert count_effects(competing_path) == 1
    print(
        "Durable MCP input passed process restart, fresh approval, rollback and concurrent deduplication."
    )


if __name__ == "__main__":
    arguments = sys.argv[1:]
    if not arguments:
        verify()
    elif arguments[0] == "issue":
        try:
            issue(Path(arguments[1]))
        except InputRequiredError as error:
            print(json.dumps(error.to_dict()))
    elif arguments[0] == "resume":
        print(json.dumps(asyncio.run(resume(Path(arguments[1]), *arguments[2:]))))
    else:
        raise SystemExit("Unknown fixture operation")
