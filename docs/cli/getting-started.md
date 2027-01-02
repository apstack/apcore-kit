---
description: "CLI quickstart: install the CLI surface and its apcore-cli command, run example modules, discover and inspect them, and write your first module in under five minutes."
---

# CLI quickstart

This walkthrough uses Kit 0.4.2, the Python SDK and its example modules. The same steps work with
TypeScript and Rust — the command name and flags are identical; only the install and the
example entry point differ.

| Language | Install | Example modules |
| --- | --- | --- |
| Python | `pip install 'apcore-kit[cli,config,toolkit]'` | `python/examples/cli/extensions` |
| TypeScript | `npm install apcore-kit@^0.4.2 apcore-js@^0.35.0 commander@12 string-width@7 wrap-ansi@9`, then `npm exec -- apcore-cli …` | `typescript/examples/cli/extensions` |
| Rust | `cargo install apcore-kit --locked --features cli-host --bin apcore-cli` | `rust/examples/cli/extensions` |

See [Packages and imports](../reference/packages.md) for every entry point.

---

## Prerequisites

- **Python 3.11+**
- An [apcore](https://apcore.apstack.org/) project with an extensions directory, or the
example modules from this repository

---

## Install

```bash
pip install 'apcore-kit[cli,config,toolkit]'
```

Verify the installation:

```bash
apcore-cli --version
```

---

## Quick start with example modules

The Python SDK ships with 8 example modules you can use immediately:

```bash
git clone https://github.com/apstack/apcore-kit.git
cd apcore-kit
pip install -e './python[cli]'

export APCORE_EXTENSIONS_ROOT=python/examples/cli/extensions
```

Run a module:

```bash
apcore-cli math add --a 5 --b 10
# {"sum": 15}
```

---

## Discover modules

### List all modules

```bash
apcore-cli apcli list
```

In an interactive terminal you get a formatted table; when piped, output switches to JSON
automatically. Add `--format json` to force a machine-readable format.

### Filter by tag

```bash
apcore-cli apcli list --tag math
```

### Inspect a module

```bash
apcore-cli apcli describe math.add
```

This shows the module's description, input/output schemas, tags, and annotations (including `requires_approval`).

---

## Execute modules

### Basic execution

Flags are generated automatically from the module's `input_schema`:

```bash
apcore-cli math add --a 42 --b 58
# {"sum": 100}
```

### STDIN piping

For a module that declares [exact numeric strings](../concepts.md#exact-numeric-values),
keep the quotes inside the JSON. For example, if your registered `orders.quote`
module takes an exact decimal amount, run the following command.

```bash
printf '%s\n' '{"amount":"1.20"}' | apcore-cli orders quote --input -
```

Use `--input -` to read JSON from STDIN. CLI flags override duplicate keys:

```bash
echo '{"a": 100, "b": 200}' | apcore-cli math add --input -
# {"sum": 300}

# --a overrides the STDIN value
echo '{"a": 1, "b": 2}' | apcore-cli math add --input - --a 999
# {"sum": 1001}
```

### Chain with other tools

```bash
apcore-cli sysutil info | jq '.os, .hostname'
```

### Approval gate

Modules annotated with `requires_approval: true` will prompt for confirmation before execution. To bypass in scripts:

```bash
apcore-cli dangerous.operation --yes
# or
export APCORE_CLI_AUTO_APPROVE=1
```

### Output format

Force a specific format regardless of TTY detection:

```bash
apcore-cli apcli list --format json     # always JSON
apcore-cli apcli list --format table    # always table
```

---

## Write your first module

Create a Python file in your extensions directory:

```python
# extensions/greet/hello.py
from pydantic import BaseModel


class Input(BaseModel):
    name: str
    greeting: str = "Hello"


class Output(BaseModel):
    message: str


class GreetHello:
    input_schema = Input
    output_schema = Output
    description = "Greet someone by name"

    def execute(self, inputs, context=None):
        return {"message": f"{inputs['greeting']}, {inputs['name']}!"}
```

Run it:

```bash
apcore-cli greet.hello --name World
# {"message": "Hello, World!"}
```

The module ID (`greet.hello`) is derived from the directory structure — no registration needed.

!!! tip "Schema-driven flags"
    `--name` is required (no default in `Input`), `--greeting` is optional with default `"Hello"`. Boolean fields become `--flag / --no-flag` pairs. Enum fields become choice options with validation.

---

## Configuration

`apcore-cli` resolves configuration in 4 tiers (highest wins):

| Priority | Source | Example |
|----------|--------|---------|
| 1 (highest) | CLI flag | `--extensions-dir ./custom` |
| 2 | Environment variable | `APCORE_EXTENSIONS_ROOT=./custom` |
| 3 | Config file | `apcore.yaml` |
| 4 (lowest) | Default | `./extensions` |

### Minimal config file

```yaml
# apcore.yaml
extensions:
  root: ./extensions
sandbox:
  enabled: false
```

### Key environment variables

| Variable | Description | Default |
|----------|-------------|---------|
| `APCORE_EXTENSIONS_ROOT` | Path to extensions directory | `./extensions` |
| `APCORE_CLI_AUTO_APPROVE` | Set `1` to bypass approval prompts | *(unset)* |
| `APCORE_CLI_LOGGING_LEVEL` | CLI-specific log level. Overrides `APCORE_LOGGING_LEVEL`. | *(unset)* |
| `APCORE_LOGGING_LEVEL` | Log level (`DEBUG`, `INFO`, `WARNING`, `ERROR`) | `WARNING` |

For the full configuration reference, see the [Config Resolver spec](reference.md).

---

## Shell completions

Generate and install completion scripts for your shell:

=== "Bash"

    ```bash
    apcore-cli apcli completion bash > ~/.apcore-cli-complete.bash
    echo 'source ~/.apcore-cli-complete.bash' >> ~/.bashrc
    ```

=== "Zsh"

    ```bash
    apcore-cli apcli completion zsh > ~/.apcore-cli-complete.zsh
    echo 'source ~/.apcore-cli-complete.zsh' >> ~/.zshrc
    ```

=== "Fish"

    ```bash
    apcore-cli apcli completion fish > ~/.config/fish/completions/apcore-cli.fish
    ```

---

## Common exit codes

| Code | Meaning |
|------|---------|
| `0` | Success |
| `1` | Module execution error |
| `2` | Invalid CLI input |
| `44` | Module not found / disabled / load error |
| `45` | Schema validation error |
| `46` | Approval denied or timed out |
| `47` | Configuration error |

For the full exit code table, see the [CLI reference](reference.md#exit-codes).

---

## Customise what callers see

`display.cli` controls the name, group, summary, and help text of each command, and
works the same in all three SDKs:

```yaml
display:
  cli:
    summary: Add two numbers
    description: Add two numbers and return their sum. Supports decimal inputs.
```

`summary` is the one-line entry in `apcli list`; `description` is the `--help` text.
Without a summary, the CLI falls back to the first sentence of the description.

---

## Next steps

- [CLI reference](reference.md) — every flag, environment variable, and exit code
- [Exposure Filtering](reference.md) — hide modules from the command tree
- [Approval Gate](reference.md) — prompts, bypasses, and timeouts
- [Config Resolver](reference.md) — the 4-tier configuration model
- [Troubleshooting](../troubleshooting.md) — when a command exits with an unexpected code
