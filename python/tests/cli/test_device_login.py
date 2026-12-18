import json
import sys
import time
from threading import Event

import pytest
from apcore_kit.toolkit.auth import ConfigurationError, FileTokenStore, HttpResponse, TokenSet

from apcore_kit.cli.__main__ import main
from apcore_kit.cli.config import ConfigResolver
from apcore_kit.cli.security.auth import AuthProvider


@pytest.fixture
def device_config(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setenv("XDG_CONFIG_HOME", str(tmp_path))
    monkeypatch.delenv("APCORE_AUTH_API_KEY", raising=False)
    config = tmp_path / "apcore.yaml"
    config.write_text(
        "auth:\n  device:\n    client_id: test-cli\n"
        "    issuer: https://auth.example.test\n"
        "    device_authorization_endpoint: https://auth.example.test/device\n"
        "    token_endpoint: https://auth.example.test/token\n"
        "    token_storage: file\n",
        encoding="utf-8",
    )
    return config


@pytest.mark.parametrize("root_options", [[], ["--log-level", "WARNING", "--extensions-dir=missing"]])
def test_login_displays_instructions_without_printing_tokens(device_config, monkeypatch, capsys, root_options):
    from apcore_kit.cli.security import device_login

    opened = []
    monkeypatch.setattr(device_login.webbrowser, "open", opened.append)
    store = FileTokenStore(device_config.parent / "credentials.json")
    monkeypatch.setattr(device_login, "FileTokenStore", lambda: store)

    def login(client, *, on_user_code, on_poll, timeout_seconds):
        assert timeout_seconds == 900
        on_user_code(
            verification_uri="https://auth.example.test/verify",
            verification_uri_complete=None,
            user_code="TEST-CODE",
            expires_in=60,
        )
        on_poll(attempt=1, interval=1, elapsed=0)
        tokens = TokenSet("test-access-secret", refresh_token="test-refresh-secret")
        client.store.save(client.store_key, tokens)
        return tokens

    monkeypatch.setattr(device_login.DeviceAuthClient, "login", login)
    monkeypatch.setattr(sys, "argv", ["apcore-cli", *root_options, "apcli", "login", "--no-browser"])
    with pytest.raises(SystemExit) as result:
        main()
    assert result.value.code == 0
    output = capsys.readouterr()
    assert "TEST-CODE" in output.err
    assert "https://auth.example.test/verify" in output.err
    assert "test-access-secret" not in output.out + output.err
    assert "test-refresh-secret" not in output.out + output.err
    assert not opened
    assert store.load("https://auth.example.test|test-cli").access_token == "test-access-secret"


def test_auth_provider_uses_refreshed_token(device_config, monkeypatch, tmp_path):
    from apcore_kit.cli.security import device_login

    store = FileTokenStore(tmp_path / "credentials.json")
    monkeypatch.setattr(device_login, "FileTokenStore", lambda: store)
    key = "https://auth.example.test|test-cli"
    store.save(key, TokenSet("expired", expires_at=int(time.time()) - 1, refresh_token="refresh"))
    calls = []

    def send(_transport, request):
        calls.append(request.url)
        return HttpResponse(200, json.dumps({
            "access_token": "fresh", "expires_in": 3600, "refresh_token": "rotated",
        }), "application/json")

    monkeypatch.setattr("apcore_kit.toolkit.auth.transport.HttpxTransport.send", send)
    provider = AuthProvider(ConfigResolver(config_path=str(device_config)))
    assert provider.authenticate_request({}) == {"Authorization": "Bearer fresh"}
    assert provider.authenticate_request({}) == {"Authorization": "Bearer fresh"}
    assert calls == ["https://auth.example.test/token"]
    assert store.load(key).refresh_token == "rotated"


def test_unsafe_verification_address_fails_before_polling(device_config, monkeypatch):
    from apcore_kit.cli.security.device_login import create_device_auth_client

    requests = []

    def send(_transport, request):
        requests.append(request.url)
        return HttpResponse(
            200,
            json.dumps({"verification_uri": "file:///path", "user_code": "ABCD", "device_code": "opaque"}),
            "application/json",
        )

    monkeypatch.setattr("apcore_kit.toolkit.auth.transport.HttpxTransport.send", send)
    client = create_device_auth_client(ConfigResolver(config_path=str(device_config)))
    assert client is not None
    with pytest.raises(ConfigurationError, match="unsafe device login instructions"):
        client.login()
    assert requests == ["https://auth.example.test/device"]


def test_login_rejects_an_invalid_endpoint_port(device_config, monkeypatch, capsys):
    device_config.write_text(device_config.read_text(encoding="utf-8").replace("/device", ":wrong/device"), encoding="utf-8")
    monkeypatch.setattr(sys, "argv", ["apcore-cli", "apcli", "login", "--no-browser"])
    with pytest.raises(SystemExit) as result:
        main()
    assert result.value.code == 47
    assert "Device login configuration error" in capsys.readouterr().err


def test_browser_launcher_does_not_hold_up_polling(device_config, monkeypatch):
    from apcore_kit.cli.security import device_login

    opened, release, returned = Event(), Event(), Event()

    def open_browser(_url):
        opened.set()
        release.wait(timeout=2)
        returned.set()

    def login(_client, *, on_user_code, on_poll, timeout_seconds):
        on_user_code(
            verification_uri="https://auth.example.test/verify",
            verification_uri_complete=None,
            user_code="ABCD",
            expires_in=60,
        )
        assert opened.wait(timeout=1)
        assert not returned.is_set()
        return TokenSet("sample-token")

    monkeypatch.setattr(device_login.webbrowser, "open", open_browser)
    monkeypatch.setattr(device_login.DeviceAuthClient, "login", login)
    monkeypatch.setattr(sys, "argv", ["apcore-cli", "apcli", "login"])
    try:
        with pytest.raises(SystemExit) as result:
            main()
        assert result.value.code == 0
    finally:
        release.set()


def test_default_keyring_storage_isolated_by_client(device_config, monkeypatch):
    from apcore_kit.cli.security import device_login

    device_config.write_text(device_config.read_text(encoding="utf-8").replace("    token_storage: file\n", ""), encoding="utf-8")
    records: dict[tuple[str, str], str] = {}
    monkeypatch.setattr(device_login.keyring, "get_password", lambda service, account: records.get((service, account)))
    monkeypatch.setattr(
        device_login.keyring,
        "set_password",
        lambda service, account, value: records.__setitem__((service, account), value),
    )
    monkeypatch.setattr(
        device_login.keyring, "delete_password", lambda service, account: records.pop((service, account))
    )
    client = device_login.create_device_auth_client(ConfigResolver(config_path=str(device_config)))
    assert client is not None
    tokens = TokenSet("sample-token", refresh_token="sample-refresh")
    client.store.save(client.store_key, tokens)
    assert client.store.load(client.store_key) == tokens
    assert client.store.load("https://auth.example.test|other-cli") is None
    assert all(service == "apcore-cli-device-auth" and len(account) == 64 for service, account in records)
    client.store.clear(client.store_key)
    client.store.clear(client.store_key)
    assert records == {}
