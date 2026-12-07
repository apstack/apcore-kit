import importlib
import inspect
import time
from types import SimpleNamespace
from unittest.mock import Mock

import jwt
import pytest
from apcore import FunctionModule, Registry

from apcore_kit import toolkit

from apcore_kit._internal.openapi_registration import (
    collect_registration_failures,
    find_registry_collisions,
)


def test_openapi_collision_ids_are_unique_and_sorted():
    existing = ["name.two", "name.one", "name.unrelated"]
    assert find_registry_collisions(["name.two", "name.new", "name.one", "name.two"], existing) == [
        "name.one",
        "name.two",
    ]
    assert existing == ["name.two", "name.one", "name.unrelated"]


def test_registration_helper_reports_missing_and_unverified_modules_in_order():
    results = [
        SimpleNamespace(module_id="name.present", verified=True, verification_error=None),
        SimpleNamespace(module_id="name.lost", verified=True, verification_error=None),
        SimpleNamespace(module_id="name.error", verified=False, verification_error="bad binding"),
    ]
    registry = {"name.present": object(), "name.error": object()}
    assert collect_registration_failures(
        ["name.missing", "name.present", "name.lost", "name.error"], results, registry.get
    ) == [
        ("name.missing", "module not registered"),
        ("name.lost", "module not registered"),
        ("name.error", "bad binding"),
    ]


@pytest.mark.parametrize("component", ["mcp", "a2a"])
@pytest.mark.parametrize("scp", [["read"], ["write"], []])
async def test_shared_delegation_cases(component, scp):
    adapter = importlib.import_module(f"apcore_kit.{component}")
    key = "scope-enabled-test-verifier-32-bytes"
    authenticator = adapter.JWTAuthenticator(
        key,
        issuer="example-issuer",
        audience="example-audience",
        delegated_claims=adapter.DelegatedClaims(scp_claim="scp", actor_roles_claim="roles"),
    )
    claims = {
        "iss": "example-issuer",
        "aud": "example-audience",
        "sub": "subject",
        "exp": time.time() + 120,
        "scope": "read",
        "scp": scp,
        "roles": ["owner"],
        "act": {"sub": "actor", "roles": ["operator"], "act": {"sub": "past", "roles": ["admin"]}},
    }
    token = jwt.encode(claims, key, algorithm="HS256")
    authentication = authenticator.authenticate({"authorization": f"Bearer {token}"})
    identity = await authentication if inspect.isawaitable(authentication) else authentication
    if scp != ["read"]:
        assert identity is None
    else:
        assert identity is not None
        assert identity.delegation_depth == 1
        assert identity.id == "actor"
        assert identity.roles == ("operator",)
        assert identity.scopes == ("read",)
        assert identity.root_subject.id == "subject"
        assert identity.root_subject.roles == ("owner",)


_DOCUMENT = {
    "openapi": "3.1.0",
    "servers": [{"url": "https://example.invalid"}],
    "paths": {
        "/one": {"get": {"operationId": "first", "summary": "First"}},
        "/two": {"get": {"operationId": "second", "summary": "Second"}},
        "/three": {"get": {"operationId": "third", "summary": "Third"}},
    },
}


@pytest.fixture(params=["mcp", "a2a"])
def openapi_backend(request):
    return importlib.import_module(f"apcore_kit.{request.param}.openapi_backend").openapi_backend


def test_openapi_conflicts_leave_registry_untouched(openapi_backend, monkeypatch):
    registry = Registry()

    def handler() -> dict:
        return {}

    original = FunctionModule(handler, module_id="first", description="Original")
    registry.register("first", original)
    registry.register("second", FunctionModule(handler, module_id="second", description="Original"))
    writer = Mock()
    monkeypatch.setattr(toolkit, "HTTPProxyRegistryWriter", writer)

    with pytest.raises(ValueError, match=r"collide.*first, second"):
        openapi_backend(_DOCUMENT, registry=registry)

    writer.assert_not_called()
    assert sorted(registry.list()) == ["first", "second"]
    assert registry.get("first") is original


@pytest.mark.parametrize("failure", [OSError("registry offline"), TypeError("registry adapter fault")])
def test_unreadable_registry_rejects_before_any_writes(openapi_backend, monkeypatch, failure):
    registry = Registry()
    registry_list = Mock(side_effect=failure)
    monkeypatch.setattr(registry, "list", registry_list)
    writer = Mock()
    monkeypatch.setattr(toolkit, "HTTPProxyRegistryWriter", writer)

    with pytest.raises(type(failure), match=str(failure)):
        openapi_backend(_DOCUMENT, registry=registry)

    writer.assert_not_called()
    registry_list.assert_called_once()


def test_openapi_registration_results(openapi_backend, monkeypatch):
    writer_type = Mock()
    writer = writer_type.return_value
    writer.write.return_value = [
        SimpleNamespace(module_id="second", verified=True, verification_error=None),
        SimpleNamespace(module_id="third", verified=False, verification_error="not permitted"),
    ]
    monkeypatch.setattr(toolkit, "HTTPProxyRegistryWriter", writer_type)

    with pytest.raises(ValueError) as exc:
        openapi_backend(_DOCUMENT)

    assert str(exc.value) == (
        "OpenAPI registration incomplete: first: module not registered; second: module not registered; "
        "third: not permitted"
    )
    writer.write.assert_called_once()
