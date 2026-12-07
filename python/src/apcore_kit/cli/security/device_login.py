"""CLI configuration, credential storage, and terminal UI for device login."""

from __future__ import annotations

import hashlib
import json
import webbrowser
from contextlib import suppress
from threading import Thread
from urllib.parse import urlsplit

import click
import keyring
from apcore_kit.toolkit.auth import (
    AuthError,
    ConfigurationError,
    CredentialPermissionError,
    DeviceAuthClient,
    DeviceAuthConfig,
    DeviceCodeGrant,
    DeviceCodeResponse,
    FileTokenStore,
    HttpxTransport,
    TokenSet,
)

from apcore_kit.cli.config import ConfigResolver
from apcore_kit.cli.exit import exit_with
from apcore_kit.cli.exit_codes import EXIT_ACL_DENIED, EXIT_CONFIG_INVALID


class _KeyringTokenStore:
    _SERVICE = "apcore-cli-device-auth"

    @staticmethod
    def _account(key: str) -> str:
        return hashlib.sha256(key.encode("utf-8")).hexdigest()

    def load(self, key: str) -> TokenSet | None:
        try:
            record = keyring.get_password(self._SERVICE, self._account(key))
            return TokenSet.from_dict(json.loads(record)) if record is not None else None
        except (keyring.errors.KeyringError, ValueError, TypeError, KeyError) as exc:
            raise CredentialPermissionError("Could not read the device credential from the OS keyring.") from exc

    def save(self, key: str, tokens: TokenSet) -> None:
        try:
            keyring.set_password(self._SERVICE, self._account(key), json.dumps(tokens.to_dict()))
        except keyring.errors.KeyringError as exc:
            raise CredentialPermissionError("Could not save the device credential to the OS keyring.") from exc

    def clear(self, key: str) -> None:
        account = self._account(key)
        try:
            if keyring.get_password(self._SERVICE, account) is not None:
                keyring.delete_password(self._SERVICE, account)
        except keyring.errors.KeyringError as exc:
            raise CredentialPermissionError("Could not remove the device credential from the OS keyring.") from exc


class _InteractiveDeviceCodeGrant(DeviceCodeGrant):
    def request_device_code(self) -> DeviceCodeResponse:
        code = super().request_device_code()
        if (
            not _safe_verification_url(code.verification_uri)
            or not code.user_code.strip()
            or not code.user_code.isprintable()
        ):
            raise ConfigurationError("The provider returned unsafe device login instructions.")
        return code


def create_device_auth_client(config: ConfigResolver) -> DeviceAuthClient | None:
    """Build the configured public OAuth client for this CLI, if enabled."""
    settings = config.resolve_object("auth.device")
    if settings is None:
        return None
    if not isinstance(settings, dict):
        raise ConfigurationError("auth.device must be a mapping.")

    def read_text(key: str) -> str | None:
        value = settings.get(key)
        if value is not None and (not isinstance(value, str) or not value.strip()):
            raise ConfigurationError(f"auth.device.{key} must be a non-empty string.")
        return value

    def read_url(key: str) -> str | None:
        value = read_text(key)
        if value is not None and not _safe_verification_url(value):
            raise ConfigurationError(f"auth.device.{key} must be an HTTPS URL (or HTTP on loopback).")
        return value

    client_id = read_text("client_id")
    if not client_id:
        raise ConfigurationError("auth.device.client_id is required.")
    scope = settings.get("scope", [])
    if not isinstance(scope, list) or any(not isinstance(value, str) for value in scope):
        raise ConfigurationError("auth.device.scope must be a list of strings.")
    storage = read_text("token_storage") or "keyring"
    if storage not in {"keyring", "file"}:
        raise ConfigurationError("auth.device.token_storage must be 'keyring' or 'file'.")

    device_config = DeviceAuthConfig(
        client_id=client_id,
        issuer=read_url("issuer"),
        device_authorization_endpoint=read_url("device_authorization_endpoint"),
        token_endpoint=read_url("token_endpoint"),
        scope=scope,
        http_timeout=30,
    )
    if not (device_config.device_authorization_endpoint and device_config.token_endpoint):
        device_config = device_config.discover()
        if not all(
            endpoint and _safe_verification_url(endpoint)
            for endpoint in (device_config.device_authorization_endpoint, device_config.token_endpoint)
        ):
            raise ConfigurationError("Discovery did not return usable device authorization and token endpoints.")
    transport = HttpxTransport(timeout=device_config.http_timeout)
    return DeviceAuthClient(
        device_config,
        store=FileTokenStore() if storage == "file" else _KeyringTokenStore(),
        transport=transport,
        grant=_InteractiveDeviceCodeGrant(device_config, transport),
    )


def _safe_verification_url(value: str) -> bool:
    if "\\" in value or any(ord(char) <= 32 or ord(char) == 127 for char in value):
        return False
    try:
        url = urlsplit(value)
        _ = url.port  # urllib checks the port while reading this property.
        return bool(
            url.hostname
            and url.username is None
            and (
                url.scheme == "https"
                or (url.scheme == "http" and url.hostname in {"localhost", "127.0.0.1", "::1"})
            )
        )
    except ValueError:
        return False


def _open_browser(url: str) -> None:
    with suppress(webbrowser.Error, OSError):
        webbrowser.open(url)


def register_login_command(apcli: click.Group) -> None:
    @apcli.command("login")
    @click.option("--no-browser", is_flag=True, help="Print the verification address without opening a browser.")
    def login(no_browser: bool) -> None:
        """Sign in using the configured device authorization provider."""

        def show_code(
            verification_uri: str,
            user_code: str,
            verification_uri_complete: str | None,
            expires_in: int,
        ) -> None:
            click.echo(f"Open {verification_uri} and enter code {user_code} (expires in {expires_in}s).", err=True)
            if not no_browser and urlsplit(verification_uri).scheme == "https":
                url = verification_uri
                if verification_uri_complete and _safe_verification_url(verification_uri_complete):
                    complete = urlsplit(verification_uri_complete)
                    if complete.scheme == "https" and complete.netloc == urlsplit(verification_uri).netloc:
                        url = verification_uri_complete
                Thread(target=_open_browser, args=(url,), daemon=True).start()

        def show_poll(attempt: int, interval: int, elapsed: float) -> None:
            if attempt == 1:
                click.echo("Waiting for approval in your browser…", err=True)

        try:
            client = create_device_auth_client(ConfigResolver())
            if client is None:
                raise ConfigurationError("Set auth.device in apcore.yaml before running apcli login.")
            client.login(on_user_code=show_code, on_poll=show_poll, timeout_seconds=900)
        except ConfigurationError:
            click.echo("Device login configuration error. Check auth.device in apcore.yaml.", err=True)
            exit_with(EXIT_CONFIG_INVALID)
        except (AuthError, OSError):
            click.echo("Device login failed. Check the provider and credential store.", err=True)
            exit_with(EXIT_ACL_DENIED)
        else:
            click.echo("Signed in.", err=True)
