# APCore Kit for Rust

`apcore-kit` provides the Toolkit, MCP, A2A, and CLI integrations for the APCore runtime, and re-exports Core as `apcore_kit::core`. The base crate exposes `apcore_kit::toolkit` and `apcore_kit::core`. Enable `mcp`, `a2a`, or `cli` for their APIs and binaries, and `openapi` for the A2A OpenAPI backend. The `all` feature enables all three integrations and optional Toolkit services. Core capabilities are enabled through `core-config`, `core-discovery`, `core-events`, `core-events-file`, `core-macros`, `core-observability`, `core-sys-modules`, or `core-full`.

The re-exported Core is the same crate, so `apcore_kit::core::APCore` is `apcore::APCore`. `#[apcore_kit::core::module]` still expands to `::apcore::…`, so pass `crate = ::apcore_kit::core` unless the crate also depends on `apcore` directly.

Rust 1.88 or later is required. Run SDK build and test commands from `rust/` or pass `--manifest-path rust/Cargo.toml` from the repository root.

```sh
cargo add apcore-kit --features mcp
cargo install apcore-kit --locked --features mcp --bin apcore-mcp
```

The MCP adapter uses `rmcp` for MCP `2026-07-28`. Streamable HTTP and stdio expose `server/discover` and accept per-request metadata for tools and resources. Use `APCoreMCPBuilder::multi_round` to enable continuation for selected tool calls and resource reads. Those operations require `2026-07-28`. Other operations support the earlier initialization handshake.

The A2A adapter uses the `a2a-lf` protocol types for A2A 1.0. The Rust client opts into canonical JSON-RPC methods with `A2AClient::with_v1_json_rpc()`. Hosts can enable A2A 1.0 webhook delivery with `PushNotificationPolicy` or the `--push-notification-origin` CLI option. The server advertises the capabilities it provides for each protocol version.

Stage the shared conformance fixtures and A2A Explorer page before using `cargo package`. Run these commands from the repository root.

```sh
stage=$(mktemp -d)
python3 scripts/stage-rust-release.py "$stage"
cargo package --manifest-path "$stage/Cargo.toml" --locked --all-features
```

The published crate contains the staged fixtures and page. To run the packaged tabular conformance tests from an unpacked crate, use `cargo test --locked --test it toolkit_tabular_conformance`.

Most integration tests share the `rust/tests/it.rs` target. Run a protocol suite with `cargo test --locked --all-features --test it mcp_` or `cargo test --locked --all-features --test it a2a_`. Tests that change the process environment or launch their own test executable by exact name have individual targets in `Cargo.toml`. Run `cargo test --locked --all-features` to include those targets and the unit tests.

See the [Kit documentation](https://apcore-kit.apstack.org/) for setup and component guides.
