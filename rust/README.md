# APCore Kit for Rust

APCore Kit provides the Toolkit and the MCP, A2A, and CLI adapters for the
[APCore runtime](https://apcore.apstack.org/). It requires **Rust 1.88 or later**.

## Install

Kit 0.4.0 supports Core `>=0.35.0,<0.36`. See the [changelog](https://github.com/apstack/apcore-kit/blob/main/rust/CHANGELOG.md) for upgrade notes.

Add the library to your Cargo project:

```sh
cargo add apcore-kit
```

The base crate re-exports Core. Enable a Kit
feature when you need it, for example `cargo add apcore-kit --features mcp`.
To install a standalone command instead, use `cargo install`. If you do not
already have an `extensions/` directory, create an empty one to try the CLI:

```sh
cargo install apcore-kit --locked --features cli-host --bin apcore-cli
mkdir extensions
apcore-cli --help
```

## Run your first module

In a Cargo binary project, enable Core's module macro. Add Serde and Schemars
for the typed payload, and Tokio to run the async module:

```sh
cargo add apcore-kit --features core-macros
cargo add serde@1 --features derive
cargo add schemars@0.8
cargo add tokio@1 --features macros,rt
```

Put this in `src/main.rs` and run `cargo run`:

```rust
use apcore_kit::core::{APCore, ModuleError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, JsonSchema)]
struct Echo {
    message: String,
}

#[apcore_kit::core::module(
    id = "demo.echo",
    description = "Echo a message",
    crate = ::apcore_kit::core
)]
async fn echo(input: Echo) -> Result<Echo, ModuleError> {
    Ok(input)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let kit = APCore::new();
    echo::DECLARATION.register(&kit)?;
    let input = Echo {
        message: "Hello from APCore Kit".into(),
    };
    let result = echo::HANDLE.invoke(&kit, input, None).await?;
    println!("{}", result.message);
    kit.shutdown().await?;
    Ok(())
}
```

It prints `Hello from APCore Kit`. The macro needs
`crate = ::apcore_kit::core` if your project does not depend on `apcore`
directly.

## Choose an adapter

| Component | Import | Feature / binary |
| --- | --- | --- |
| Core | `apcore_kit::core` | Base install |
| Toolkit | `apcore_kit::toolkit` | `toolkit` |
| MCP | `apcore_kit::mcp` | `mcp` for in-memory serving, `mcp-host` for the `apcore-mcp` binary |
| A2A | `apcore_kit::a2a` | `a2a` for transport, `a2a-host` for the `apcore-a2a` binary |
| CLI | `apcore_kit::cli` | `cli` / `apcore-cli` |

Use `mcp-openai` for OpenAI tool conversion and `openapi` with `a2a` for the A2A
OpenAPI backend. The `all` feature enables the shipped Kit features. See
[Packages and imports](https://apcore-kit.apstack.org/reference/packages/#rust-features).

The standalone `apcore-mcp` binary serves OpenAPI backends through
`--from-openapi`. To serve native Rust modules, use `APCoreMCP::builder()`
in your program. See the [MCP guide](https://apcore-kit.apstack.org/mcp/getting-started/) for stdio,
Streamable HTTP, and protocol options, and the
[A2A guide](https://apcore-kit.apstack.org/a2a/getting-started/) for A2A 1.0.

## Develop from a checkout

Run from `rust/`:

```sh
cargo test --locked --all-features
```

To run just the MCP or A2A suite in the shared integration test binary, add
`--test it mcp_` or `--test it a2a_` to the command above. For packaging, see
[Stage and package the crate](https://apcore-kit.apstack.org/migration/releasing/#package-the-rust-sdk).
Published crates already contain the A2A Explorer page and conformance
fixtures; library users do not need to stage anything.

[Getting started](https://apcore-kit.apstack.org/getting-started/)
| [Examples](https://github.com/apstack/apcore-kit/tree/main/rust/examples)
| [Changelog](https://github.com/apstack/apcore-kit/blob/main/rust/CHANGELOG.md)
