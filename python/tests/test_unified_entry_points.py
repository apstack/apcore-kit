import sys

import pytest

from apcore_kit import _commands


@pytest.mark.parametrize("component", ["mcp", "a2a", "cli"])
def test_missing_extra_preserves_command_help_and_version(monkeypatch, capsys, component):
    command = getattr(_commands, component)
    monkeypatch.setattr(_commands, "find_spec", lambda _: None)

    monkeypatch.setattr(sys, "argv", [f"apcore-{component}", "--help"])
    assert command() == 0
    assert f"apcore-kit[{component}]" in capsys.readouterr().out

    monkeypatch.setattr(sys, "argv", [f"apcore-{component}", "--version"])
    assert command() == 0
    assert capsys.readouterr().out == f"apcore-{component} {_commands.__version__}\n"

    monkeypatch.setattr(sys, "argv", [f"apcore-{component}", "--extensions-dir", "extensions"])
    assert command() == 2
    assert f"apcore-kit[{component}]" in capsys.readouterr().err


def test_present_extra_does_not_hide_unexpected_module_error(monkeypatch):
    monkeypatch.setattr(_commands, "find_spec", lambda _: object())

    def import_broken_module(_):
        raise ModuleNotFoundError("broken import", name="unexpected_dependency")

    monkeypatch.setattr(_commands, "import_module", import_broken_module)
    monkeypatch.setattr(sys, "argv", ["apcore-a2a", "serve"])
    with pytest.raises(ModuleNotFoundError, match="broken import"):
        _commands.a2a()


def test_missing_optional_http_client_names_the_matching_extra(monkeypatch):
    from apcore_kit.toolkit import load_spec
    from apcore_kit.toolkit.auth.transport import HttpxTransport, PreparedRequest

    monkeypatch.setitem(sys.modules, "httpx", None)
    with pytest.raises(ModuleNotFoundError, match=r"apcore-kit\[openapi\]"):
        load_spec("https://example.invalid/spec.json")
    request = PreparedRequest(kind="device", url="https://example.invalid")
    with pytest.raises(ModuleNotFoundError, match=r"apcore-kit\[auth\]"):
        HttpxTransport().send(request)
