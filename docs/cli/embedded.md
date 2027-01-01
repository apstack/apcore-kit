# Build a branded CLI in Node.js

Use the TypeScript SDK's `apcore-kit/cli/embedded` entry with an existing in-memory
Registry and Executor. The host owns the binary, configuration, identity policy,
version and exit status. The entry does no workspace discovery. Kit 0.4.0 adds
`runCli` for single requests alongside `createCli`.

## Minimal installation

Install a compatible Core exactly once. With a local Kit tarball, substitute its path
for `apcore-kit` in the install command.

```sh
npm install apcore-kit@^0.4.0 "apcore-js@>=0.35.0 <0.36.0" commander@12 string-width@7 wrap-ansi@9
```

The JSON path needs no YAML, keyring, server, Ajv or esbuild peer. Optional formats and
host assembly have separate [requirements](../reference/packages.md).
Save the following as `example.mts` with TypeScript and `@types/node` installed.
Compile with `tsc --strict --skipLibCheck --module nodenext --target es2022 example.mts`.
For plain Node, use the [JavaScript example](https://github.com/apstack/apcore-kit/blob/main/typescript/examples/cli/greet.mjs).
A package can map its own `bin` name to the resulting ES module with a Node shebang.

=== "TypeScript"

    ```ts
    import { APCore } from "apcore-js";
    import { runCli } from "apcore-kit/cli/embedded";

    const app = new APCore();
    await app.register("example.greet", {
      description: "Greet a guest",
      inputSchema: {
        type: "object", required: ["name"], additionalProperties: false,
        properties: { name: { type: "string", minLength: 1 } },
      },
      outputSchema: {
        type: "object", required: ["message"],
        properties: { message: { type: "string" } },
      },
      execute: ({ name }: Record<string, unknown>) => ({ message: "Hello " + name }),
    });

    const host = {
      progName: "example", version: "1.0.0", stripPrefix: "example",
      registry: app.registry, executor: app.executor, stdout: process.stdout,
    };
    const outcome = await runCli(host, process.argv.slice(2));
    process.exitCode = outcome.exitCode;
    ```

```sh
node example.mjs greet --name Alice --json
node example.mjs --help --json
node example.mjs greet --help --json
node example.mjs --version --json
```

The first call writes `{"message":"Hello Alice"}`. Root help lists exposed commands,
paths, aliases and module IDs. Leaf help includes input and output schemas, annotations,
examples and flag overrides. Treat annotations as descriptions. The Executor decides
whether the caller can actually run the operation.

## Map a command once

Add this option to the host for the [file analysis example](https://github.com/apstack/apcore-kit/blob/main/typescript/examples/cli/analyze.mjs).
The module stays registered as `tools.file.analyze`.

=== "TypeScript"

    ```ts
    import type { CommandMapping } from "apcore-kit/cli/embedded";

    const commands: Record<string, CommandMapping> = {
      "tools.file.analyze": {
        path: ["file", "analyze"],
        aliases: ["file:analyze", ["inspect", "file"]],
        positional: ["path"],
        flags: { includeLines: "lines" },
        examples: ["tools file analyze README.md --no-lines"],
      },
    };
    ```

- `commands[id].path` takes precedence over `stripPrefix`. Otherwise a matching dotted prefix
  is removed and the remaining segments form a path. Without a match, the existing
  `metadata.display.cli` grouping and alias rules apply.
- Keep CLI overrides in the host. Aliases are additional routes to the same module.
  Duplicate routes, a leaf used as a group, unknown mappings and reserved flags fail at assembly.
  Use `flags: { format: "file-format" }` for a schema property named `format`.
- `positional` gives the ordered scalar properties. It overrides `x-cli-positional`
  for that projection only. Supply a field once, either positionally or by flag.
  Use `--` before positional values beginning with a dash.
- On all three SDKs, omitted scalar and boolean flags leave JSON input intact.
  A missing boolean with no declared default stays absent. Explicit positive and
  negative flags override input. The last occurrence wins. Declare `"default": false`
  on the boolean property if a handler relies on receiving false on omission.
- The Node host merges schema defaults, `defaults(moduleId)`, the JSON document from
  `--input -`, explicit CLI arguments, then trusted `extraInput`, in increasing priority.
  Set `stdin` to inject the input string. Structured flags accept JSON objects, arrays,
  repeated scalar array values and bounded `@file` input for objects. See the
  [command reference](reference.md). Inputs still go through the injected Executor.

## Choose a host interface

| API | Host contract |
| --- | --- |
| `createCli(options)` | Returns a Commander program. Call `parseAsync` once per tree. Use this path for interactive help, built-ins, custom commands, dry runs, traces or streaming. Catch Commander exits and library errors in the host. |
| `runCli(options, args)` | Takes arguments without Node and the executable. Creates a fresh tree per request. Exposes only projected module commands and returns a promise of `{ ok, exitCode, moduleId?, result }`. Accepts `--json` and always produces JSON data. |
| `builtins: false` | Removes the entire built-in group from `createCli`. Legacy `apcli: false` only hides it. Use an explicit exposure filter for discovery. |
| `stdout`, `stderr` | Writers with a `write(text)` method. `runCli` writes one final JSON document when a stdout writer is supplied. Supply stderr to collect parser and audit diagnostics. A writer failure is a host I/O failure. |
| `envelope: true` | Writes the complete outcome. Default output is just `result`. Use `--fields` for selected payload fields. Keep large reports in host-managed storage and return a reference. |
| `exitCodes`, `adapt` | Map error codes to process statuses and translate the outcome once. A returned business failure is a successful dispatch until the host maps it. Preserve audit recovery information and avoid retrying a possibly executed action. |
| `signal`, `timeoutMs` | With a governed Core Executor, cancellation and a positive millisecond deadline propagate through the invocation token. Handlers must cooperate. The deadline covers execution and excludes command setup. |

When the supplied registry contains `system.health.summary`, `createCli` provides
`apcli health` through the built-in group. It uses the supplied executor and
writes to the host's output stream. Use `--all` to include healthy rows.

For example, a host can preserve an existing application result contract while
mapping a business conflict to its own process status.

=== "TypeScript"

    ```ts
    import type { CliOutcome } from "apcore-kit/cli/embedded";

    function adapt(outcome: CliOutcome): CliOutcome {
      const value = outcome.result;
      if (outcome.ok && typeof value === "object" && value !== null &&
          "ok" in value && value.ok === false) {
        return { ...outcome, ok: false, exitCode: 7 };
      }
      return outcome;
    }
    ```

Use `runCli({ ...host, adapt, exitCodes: { SCHEMA_VALIDATION_ERROR: 2 } }, args)`.
Parse errors carry Commander codes. Execution failures preserve Core error codes and
applicable recovery details. Local serialization failures return `CLI_OUTPUT_INVALID`
with status 1. Optional undefined object members are omitted. A missing result,
undefined array elements, cycles, BigInt and non-finite numbers fail serialization.
A failed serialization can follow successful execution. Do not retry automatically.

## Execution and migration

The library never installs a process-wide stdout interceptor. Code that calls
`console.log` directly can pollute a CLI's JSON output. For noisy trusted code, use
the [isolated process example](https://github.com/apstack/apcore-kit/tree/main/typescript/examples/cli/isolated).
It sends results over IPC, routes logs to stderr and starts with fresh ESM state.
It manages a direct child only and provides no security sandbox or rollback.

Keep heavy imports inside the handler. Help and version do not dispatch handlers,
but constructing a tree still visits exposed definitions. For latency-sensitive
version requests the host can return a static version before loading its runtime.
Measure full commands separately from imports. Use [standalone validators](../layers/schema-compiler.md)
for static preflight checks when useful.

Pass the same module definitions to [MCP](../mcp/index.md) and [A2A](../a2a/index.md).
CLI identity flags are unauthenticated assertions. Remote surfaces require verified
identity, authorization, approval and audit enforcement. Host-specific command mappings
and the Node API do not change the Python or Rust CLI contract.
