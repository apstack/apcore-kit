---
description: "APCore Kit device authorization: RFC 8628 DeviceAuthClient and DeviceAuthConfig, explicit discovery, polling/token lifecycle, TokenStore, extension hooks, and Rust device-auth feature gating."
---

# Device Authorization

The Toolkit ships the protocol half of the RFC 8628 Device Authorization Flow:
`DeviceAuthConfig`, `DeviceAuthClient`, `DeviceCodeGrant`, `TokenSet`, and portable
`TokenStore` implementations. It produces **tokens, not identities**, and never
writes to a terminal; callers supply presentation callbacks (user code display,
browser opening, polling UI) in their own host or CLI.

- Python: `from apcore_kit.toolkit import DeviceAuthClient, DeviceAuthConfig, FileTokenStore`
- TypeScript: `import { DeviceAuthClient, DeviceAuthConfig, FileTokenStore } from "apcore-kit/toolkit"`
- Rust: `apcore_kit::toolkit::auth::{DeviceAuthClient, DeviceAuthConfig, FileTokenStore}` (enable the `device-auth` Cargo feature)

## Basic flow

=== "Python"

    ```python
    from apcore_kit.toolkit import (
        DeviceAuthClient,
        DeviceAuthConfig,
        FileTokenStore,
    )

    config = DeviceAuthConfig(
        issuer="https://auth.example.com",
        client_id="apcore-cli",
        scope=["openid", "api.read"],
    )

    # Explicit network/metadata step; never implicit during client construction.
    config = config.discover()

    client = DeviceAuthClient(config, store=FileTokenStore())
    tokens = client.login(on_user_code=lambda **event: print(event["user_code"]))

    # Reuse a valid stored token or refresh when near expiry.
    tokens = client.ensure_valid()
    headers = client.as_auth_header_factory()
    ```

=== "TypeScript"

    ```typescript
    import {
      DeviceAuthClient,
      DeviceAuthConfig,
      FileTokenStore,
    } from "apcore-kit/toolkit";

    const initialConfig = new DeviceAuthConfig({
      issuer: "https://auth.example.com",
      clientId: "apcore-cli",
      scope: ["openid", "api.read"],
    });
    const config = await initialConfig.discover(); // explicit network step
    const client = new DeviceAuthClient(config, { store: new FileTokenStore() });
    const tokens = await client.login({
      onUserCode: (event) => console.log(event.userCode),
    });
    const headers = client.asAuthHeaderFactory();
    ```

=== "Rust"

    ```rust
    use std::sync::Arc;

    use apcore_kit::toolkit::auth::{
        DeviceAuthClient, DeviceAuthConfig, FileTokenStore, LoginCallbacks,
    };

    let mut config = DeviceAuthConfig::new("apcore-cli");
    config.issuer = Some("https://auth.example.com".into());
    config.scope = vec!["openid".into(), "api.read".into()];
    let config = config.discover().await?;

    let client = DeviceAuthClient::new(config, Arc::new(FileTokenStore::default()))?;
    let callbacks = LoginCallbacks::default();
    let tokens = client.login(&callbacks).await?;
    let headers = client.as_auth_header_factory();
    ```

## Behavior and lifecycle

- **Explicit discovery**: `DeviceAuthConfig.discover()` performs the OAuth
  authorization-server metadata request. It is a separate network step, never
  triggered implicitly by constructing a client.
- **Polling state machine**: `login()` runs the device authorization grant with
  server-provided polling interval, `slow_down` backoff, deadline handling, and
  caller-provided `on_user_code` / `on_poll` callbacks; a hard caller timeout may be
  supplied independently.
- **Token lifecycle**: `TokenSet` tracks access/refresh tokens, expiry, and token
  type. `ensure_valid()` is network-free while the stored token is valid and
  refreshes near expiry; `refresh()` performs an explicit refresh; `logout()` clears
  stored credentials and optionally revokes.
- **Token storage**: `TokenStore` is a small protocol; built-ins include
  `FileTokenStore` (permissions-restricted file) and an in-memory store. The Toolkit
  does not bundle OS keychain integration; hosts can provide their own `TokenStore`.
- **Auth headers**: `as_auth_header_factory()` returns a callable/function that
  injects the current bearer header into HTTP requests.
- **Provider compatibility hooks**: `transform_request`, `parse_response`,
  `classify_error`, and an injected HTTP transport/client allow providers with
  non-standard discovery or response shapes to be adapted without subclassing. Each
  hook has a documented fallback when omitted.
- **Security**: HTTPS is required for issuer endpoints (HTTP is permitted only for
  localhost development). Tokens are opaque credentials; the Toolkit never decodes
  them into `Identity` claims and leaves verification/identity to the host and Core.
- **No terminal I/O**: the Toolkit prints nothing, shows no spinner, and opens no
  browser. Terminal presentation belongs to the CLI or host application.

## Related pages

- [Packages and imports](../reference/packages.md) — Python `[auth]` / Rust
  `device-auth` feature details.
- [CLI surface](../cli/index.md) — `apcli login` and terminal integration.
- [Host Layers overview](index.md)
