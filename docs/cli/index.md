<div align="center">
  <img src="./assets/apcore-cli-logo.svg" alt="CLI logo" width="200"/>
</div>

# CLI

**Turn your APCore modules into command-line tools — with the same validation, approval,
and audit trail as every other caller.**

The CLI surface in `apcore-kit` reads your module registry and generates one command per module, with flags
derived from the module's JSON Schema. It is the terminal-facing surface of APCore, next
to [MCP](../mcp/index.md) for AI clients and [A2A](../a2a/index.md) for other agents.

```
    apcore Module Registry            apcore-cli (grouped)
  ━━━━━━━━━━━━━━━━━━━━━━━━━━        ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
  math.add(a, b)             ──┐
  math.sub(a, b)             ──┤──→  apcore-cli math add --a 1 --b 2
  system.health.summary()    ──┤──→  apcore-cli apcli health
  git.commit(msg)            ──┤──→  apcore-cli apcli list --tag math
  db.query(sql)              ──┘──→  apcore-cli apcli describe math.add
```

**Use the CLI when** the caller is a human at a terminal, a shell script, CI, or an AI
coding agent working through a shell. **Do not** reach for it when you need a network
protocol — use [MCP](../mcp/index.md) or [A2A](../a2a/index.md). See
[Choose your surface](../choose-surface.md) for the full comparison.

---

For an existing Node host, see [Build a branded CLI](embedded.md) for command mappings, JSON output, cancellation and minimal installation.

## Install

=== "Python"

    ```bash
    pip install 'apcore-kit[cli,config,toolkit]'
    ```

    Requires Python 3.11+ and Core 0.35.0. The `apcore-cli` command is installed with the
    extra.

=== "TypeScript"

    ```bash
    npm install apcore-kit@^0.4.1 apcore-js@^0.35.0 commander@12 string-width@7 wrap-ansi@9
    ```

    Requires Node.js 20.10+ and Core 0.35.0. Run it with `npm exec -- apcore-cli …` or
    from your package scripts.

=== "Rust"

    ```bash
    cargo install apcore-kit --locked --features cli-host --bin apcore-cli
    ```

    Requires Rust 1.88+. For library embedding, add the crate with
    `apcore-kit = { version = "0.4", features = ["cli"] }` instead.

## First run

The Python SDK ships example modules you can run immediately:

```bash
git clone https://github.com/apstack/apcore-kit.git
cd apcore-kit
pip install -e './python[cli]'
export APCORE_EXTENSIONS_ROOT=python/examples/cli/extensions

apcore-cli math add --a 5 --b 10
# {"sum": 15}
```

Then look around:

```bash
apcore-cli apcli list                      # table in a TTY, JSON when piped
apcore-cli apcli list --tag math           # filter by tag
apcore-cli apcli describe math.add         # schemas, annotations, defaults
apcore-cli apcli validate math.add --input '{"a": 5, "b": "hello"}'
apcore-cli math add --a 5 --b 10 --trace   # per-step pipeline timing
```

The same example modules exist for TypeScript (`typescript/examples/cli`) and Rust
(`rust/examples/cli`); the full walkthrough is in the
[CLI quickstart](getting-started.md).

## Programmatic usage (library embedding)

Use `create_cli()` / `createCli()` when you want to ship your own command name, add
commands of your own, or reuse a registry you already built.

=== "Python"

    ```python
    from apcore_kit.cli import create_cli

    # Standalone mode: the CLI owns discovery and argument parsing
    cli = create_cli(extensions_dir="./extensions", prog_name="myapp")
    cli(standalone_mode=True)

    # Embedded mode uses the registry and executor supplied by the host.
    cli = create_cli(registry=registry, executor=executor, host_config=False, prog_name="myapp")

    # Add your own commands next to the generated ones
    import click

    @click.command()
    @click.argument("env")
    def deploy(env):
        """Deploy to a target environment."""
        click.echo(f"Deploying to {env}...")

    cli = create_cli(
        extensions_dir="./extensions",
        prog_name="myapp",
        extra_commands=[deploy],
    )
    ```

    Embedded callers only need `apcore-kit[cli]`. With `host_config=False`,
    configure authorization and audit on your executor and pass CLI settings
    explicitly. File discovery, standalone YAML defaults, OpenAPI import, and
    device login belong to host assembly.

=== "TypeScript"

    ```typescript
    import { createCli } from "apcore-kit/cli";
    import { createCli as createEmbeddedCli } from "apcore-kit/cli/embedded";

    const cli = createCli({ extensionsDir: "./extensions", progName: "myapp" });

    const embedded = createEmbeddedCli({
      registry: myRegistry,
      executor: myExecutor,
      progName: "myapp",
    });

    import { Command } from "commander";

    const deployCmd = new Command("deploy")
      .argument("<env>")
      .action((env) => console.log(`Deploying to ${env}...`));

    const withExtras = createCli({
      extensionsDir: "./extensions",
      progName: "myapp",
      extraCommands: [deployCmd],
    });
    ```

    The embedded subpath projects commands from the supplied registry and
    invokes the supplied executor directly. Configure authorization and audit
    on that executor. The host CLI subpath supplies standalone configuration,
    OpenAPI import, and device login.

=== "Rust"

    ```rust
    use apcore_kit::cli::{cli::exec_command, dispatch_module_with_result};

    let matches = exec_command().try_get_matches_from(["exec", "math.add"])?;
    let result = dispatch_module_with_result(
        "math.add",
        &matches,
        &registry_provider,
        &executor,
        false, // let the host render the result
    )
    .await;
    ```

    To render results in the host, use the embedded result options in
    [Core Dispatcher](reference.md).

## What you get

- **Commands from modules** — dotted module IDs become nested subcommands
  (`product.list` → `apcore-cli product list`); `display.cli` overrides names, groups,
  summaries, and help text per module.
- **Typed flags from schemas** — types, defaults, required markers, enum choices, and
  boolean `--flag` / `--no-flag` pairs, with `$ref`/`allOf`/`anyOf`/`oneOf` resolved.
- **Script-safe output** — `json`, `table`, `csv`, `yaml`, `jsonl`, `markdown`; CSV and
  JSONL are byte-identical across Python, TypeScript, and Rust.
- **Governance at the prompt** — approval gates for sensitive modules, ACL enforcement,
  and an append-only audit log, all inherited from Core.
- **Inspection built in** — `apcli list`, `apcli describe`, `apcli validate`, `--dry-run`,
  and `--trace`.
- **Shell ergonomics** — completions for bash/zsh/fish, man pages, and terminal-width
  aware help.
- **Exposure control** — `expose` config in `apcore.yaml` decides which modules appear as
  commands; hidden modules stay callable through `apcli exec`.

## Documentation map

| I want to… | Read |
| --- | --- |
| Run and inspect modules in five minutes | [CLI quickstart](getting-started.md) |
| Look up a flag, exit code, or env var | [CLI reference](reference.md) |
| Understand how commands are generated | [Core Dispatcher](reference.md), [Schema Parser](reference.md) |
| Control which modules appear | [Exposure Filtering](reference.md) |
| Configure approval behaviour | [Approval Gate](reference.md) |
| Harden a deployment | [Security Manager](reference.md), [ACL Governance](../spec/acl-rule-engine.md) |
| Embed the CLI in my product | [Built-in Command Group](reference.md) |
| Read the design record | [Technical Design](index.md), [SRS](index.md) |

## Related

| Project | Description |
| --- | --- |
| [apcore](https://apcore.apstack.org/) | Runtime, specification, and SDKs the CLI projects |
| [MCP](../mcp/index.md) | Model Context Protocol and OpenAI tools |
| [A2A](../a2a/index.md) | Agent-to-Agent protocol adapter |
| [Toolkit](../toolkit/index.md) | Shared scanners, schema extraction, and formatters |
| [django-apcore](https://github.com/apstack/django-apcore) · [flask-apcore](https://github.com/apstack/flask-apcore) | Framework integrations |

## License

Apache-2.0. See the [LICENSE](https://github.com/apstack/apcore-kit/blob/main/LICENSE).
