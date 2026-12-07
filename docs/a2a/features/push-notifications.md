---
description: "A2A 1.0 webhook configuration, delivery, and destination policy."
---

# Feature: Push Notification Manager

| Field | Value |
|-------|-------|
| Feature ID | F-05 |
| Name | push-notifications |
| Priority | P1 |
| SRS Refs | FR-PSH-001, FR-PSH-002, FR-PSH-003, FR-PSH-004 |
| Tech Design | §4.4.6 PushNotificationManager |
| Depends On | F-02 (storage), F-03 (server-core — TaskManager) |

## Purpose

Use a webhook to receive asynchronous task updates. The Agent Card's `capabilities.pushNotifications` indicates whether the server accepts A2A 1.0 push configurations.

## Component: `PushNotificationManager` — `server/push.py`

Python and TypeScript delegate delivery to their A2A SDKs. On Rust, `PushConfigStore` holds configurations separately from tasks, and the adapter applies an operator-supplied destination policy before delivery. The Rust 1.0 feature is enabled when the policy is configured.

=== "Rust library"

    ```rust
    use apcore_kit::a2a::{APCoreA2AConfig, PushNotificationPolicy};

    let config = APCoreA2AConfig {
        push_notifications: Some(PushNotificationPolicy::new(["https://webhooks.example.org"])?),
        ..Default::default()
    };
    ```

    Pass `config` to `serve`, `async_serve`, or `build_app`. `APCoreA2A::builder()` accepts `.push_notifications(policy)`. `CreateOptions::with_push_notifications(policy)` also supports a custom `PushConfigStore` supplied with `.with_push_config_store(store)`.

=== "Rust CLI"

    ```bash
    apcore-a2a --extensions-dir ./extensions \
      --push-notification-origin https://webhooks.example.org
    ```

    Repeat `--push-notification-origin` for multiple trusted origins.

## `set_config()` — Register Webhook

Send A2A 1.0 JSON-RPC calls with `A2A-Version: 1.0`. `CreateTaskPushNotificationConfig` takes flat parameters containing the existing task ID, URL and optional authentication and token. Omit `id` to have the server generate a configuration ID.

```json
{
  "jsonrpc": "2.0",
  "id": "req-1",
  "method": "CreateTaskPushNotificationConfig",
  "params": {
    "taskId": "task-uuid",
    "url": "https://webhooks.example.org/a2a",
    "token": "receiver-verification-token",
    "authentication": {"scheme": "Bearer", "credentials": "receiver-credential"}
  }
}
```

The result contains the persisted configuration, including `id` and `taskId`. To subscribe at submission, pass the same object as `configuration.taskPushNotificationConfig` on `SendMessage` or `SendStreamingMessage` and leave `taskId` unset. The agent assigns the new task ID and registers the configuration before execution. `SendMessage` also accepts `configuration.returnImmediately: true` to return while work continues.

## `get_config()` — Retrieve Webhook Config

`GetTaskPushNotificationConfig` accepts `{"taskId":"task-uuid","id":"config-uuid"}` and returns the matching configuration. A missing config or a missing or inaccessible task returns `-32001`. A server with A2A 1.0 push disabled returns `-32003`.

## List Webhook Configs

`ListTaskPushNotificationConfigs` accepts `taskId` and optional `pageSize` and `pageToken`. Rust defaults to 50 configurations per page and limits the page size to 100. Pass the returned `nextPageToken` to fetch the next page.

## `delete_config()` — Remove Webhook Config

`DeleteTaskPushNotificationConfig` accepts `{"taskId":"task-uuid","id":"config-uuid"}` and returns `{}`. Repeating the deletion for a visible task succeeds. An inaccessible or missing task returns `-32001`.

## `notify()` — Deliver Event via Webhook

Rust delivers the initial task, status changes, and output artifacts over HTTP. A `2xx` response acknowledges the delivery. A connection failure, HTTP `429`, or `5xx` triggers up to two retries after one and two seconds, with a ten-second limit per HTTP attempt. The adapter checks the configuration again before each attempt. Removing a configuration suppresses queued attempts. A request already in flight may arrive. Deliveries are asynchronous and receivers should process events idempotently and allow for reordering.

## Delivery Payload Format

An HTTP POST with `Content-Type: application/a2a+json` carries a single A2A `StreamResponse` object. The payload contains a `task`, `statusUpdate`, or `artifactUpdate` field. JSON-RPC request and response envelopes are used only on the JSON-RPC endpoint.

```json
{
  "statusUpdate": {
    "taskId": "task-uuid",
    "contextId": "context-uuid",
    "status": {"state": "TASK_STATE_COMPLETED", "timestamp": "2026-03-03T10:00:05.000Z"}
  }
}
```

When configured, `Authorization` carries the specified HTTP auth scheme and credentials. `X-A2A-Notification-Token` carries the separate receiver-validation token. The agent’s inbound credentials are never forwarded as the webhook credentials.

## Integration with TaskManager

Rust uses the same task ownership checks for push configuration as for `GetTask`. Legacy `tasks/pushNotificationConfig/{set,get,delete}` retains its single-config request format. The default in-memory stores can be replaced for persistent task and configuration data. A custom `PushConfigStore` shared between server instances must implement atomic `compare_exchange`. The store should protect credentials in its backing storage. Webhook attempts live in the running process, so clients can use `GetTask` after a restart to recover the latest persisted task state.

## Security

Configure only trusted receiver origins, including scheme, host, and port. Paths and queries come from the client. Origin matching is exact, URL credentials and fragments are rejected, and Rust disables redirects and proxies on the 1.0 delivery client. HTTP can be explicitly configured for a trusted local listener. Use HTTPS for remote receivers. Use authentication when clients need separate task ownership scopes.

## File Structure

Rust dispatch and delivery live in `rust/src/a2a/server/push.rs`. Persistence lives in `rust/src/a2a/storage/mod.rs`.

## Key Invariants

- Push configuration follows the task store’s ownership and authorization boundaries.
- The delivery client includes only the credentials configured for that webhook.
- Push failures do not change the task’s saved outcome.

## Test Module

`rust/tests/a2a/integration.rs` exercises A2A 1.0 configuration and decodes real webhook requests with the A2A SDK.

[Official A2A 1.0 webhook specification](https://a2a-protocol.org/latest/specification/#43-push-notification-objects)
