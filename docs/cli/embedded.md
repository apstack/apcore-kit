# Build a branded CLI in Node.js

Use the TypeScript SDK's `apcore-kit/cli/embedded` entry with an existing in-memory
Registry and Executor. The host owns the binary, configuration, identity policy,
version and exit status. The entry does no workspace discovery. Kit 0.4.0 adds
`runCli` for single requests alongside `createCli`. Kit 0.4.1 adds `adaptStatus` and optional kebab-case flags.

## Minimal installation

Install a compatible Core exactly once. With a local Kit tarball, substitute its path
for `apcore-kit` in the install command.

```sh
npm install apcore-kit@^0.4.1 "apcore-js@>=0.35.0 <0.36.0" commander@12 string-width@7 wrap-ansi@9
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
- Set `flagNaming: "kebab-case"` on the host options (or per command in `CommandMapping`) to map
  camelCase schema properties such as `cacheDir` or `zeroConfig` to `--cache-dir` and
  `--zero-config` automatically while preserving default behavior when omitted. Explicit `flags`
  entries always take precedence, collisions (including boolean `--no-*` counterparts) and
  reserved flags are rejected at assembly, and `--help` and JSON discovery stay aligned.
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
| `runCli(options, args)` | Takes arguments without Node and the executable. Creates a fresh tree per request. Exposes only projected module commands and returns a promise of `{ ok, exitCode, moduleId?, result, auditDiagnostic? }`. Accepts `--json` and always produces JSON data. |
| `builtins: false` | Removes the entire built-in group from `createCli`. Legacy `apcli: false` only hides it. Use an explicit exposure filter for discovery. |
| `stdout`, `stderr` | Writers with a `write(text)` method. `runCli` writes one final JSON document when a stdout writer is supplied. Supply stderr to collect parser and audit diagnostics. Parser and final output writer failures reject the request as host I/O errors. See below for audit warnings. |
| `envelope: true` | Writes the outcome except for the host-only `auditDiagnostic` warning. Default output is just `result`. Use `--fields` for selected payload fields. Keep large reports in host-managed storage and return a reference. |
| `adaptStatus` | Classify a completed business result once, before field selection. Return `{ ok, exitCode }`. A failure requires an integer exit code from 1 to 255. Help, version and protocol errors skip this callback. |
| `exitCodes`, `adapt` | Map error codes to process statuses and translate the projected outcome once. The status returned by `adaptStatus` takes precedence. Preserve audit recovery information and avoid retrying a possibly executed action. |
| `flagNaming` | Optional `"default"` (default) or `"kebab-case"` flag derivation at host or command level. Explicit `flags` always take precedence. |
| `signal`, `timeoutMs` | With a governed Core Executor, cancellation and a positive millisecond deadline propagate through the invocation token. Handlers must cooperate. The deadline covers execution and excludes command setup. |

When the supplied registry contains `system.health.summary`, `createCli` provides
`apcli health` through the built-in group. It uses the supplied executor and
writes to the host's output stream. Use `--all` to include healthy rows.

### Preserve status when selecting fields

In 0.4.0, `adapt` receives the selected payload. A host that reads a business status
from that payload can accidentally report success if `--fields` omits the status.
Keep existing output wrappers and serializers in `adapt`. Move business classification
to the optional `adaptStatus` callback when upgrading to 0.4.1.
Without this callback, `adapt` retains exit-code control. For compatibility with 0.4.0,
a legacy `adapt` callback alone receives the full result for `--fields=` or
`--fields ""`. A nonempty selector still projects the payload before `adapt`.
With `adaptStatus`, an empty selector projects an object to `{}` after classification.
Legacy envelope serializers can use a class with a prototype `toJSON()` method.

=== "TypeScript"

    ```ts
    import type { RunCliOptions } from "apcore-kit/cli/embedded";

    const adaptStatus: NonNullable<RunCliOptions["adaptStatus"]> = ({ result }) => {
      const failed = result !== null && typeof result === "object" &&
        "withinLimit" in result && result.withinLimit === false;
      return { ok: !failed, exitCode: failed ? 7 : 0 };
    };
    ```

Pass `runCli({ ...host, adaptStatus, exitCodes: { SCHEMA_VALIDATION_ERROR: 2 } }, args)`.
The [status example](https://github.com/apstack/apcore-kit/blob/main/typescript/examples/cli/status.mjs)
also wraps the selected payload in `adapt`. Running `node status.mjs check 12 --fields count`
prints `{"report":{"count":12}}` and exits with status 7. With `envelope: true`, the
outer outcome also records `ok: false` and `exitCode: 7`.

A business failure can still be a successfully executed call in the Core audit log.
Field selection never trims protocol errors or audit recovery documents. If an adapter
throws or cannot serialize a recovery document, `runCli` returns the original safe
document with its mapped exit code and retryability. If a successful `fail_open` call
has no stderr writer or the writer fails, `runCli` preserves the business output and
exit status. Read the optional `auditDiagnostic` field on the returned outcome for
the undelivered warning. It is non-enumerable and excluded from stdout, including envelope mode.

Invalid enum flags retain the module ID and Core validation code, such as
`SCHEMA_VALIDATION_ERROR` or `SCHEMA_UNION_NO_MATCH`. Invalid
positional choices and numeric parse errors carry Commander codes. Execution failures preserve Core error codes and
applicable recovery details. Invalid arguments for properties marked `"x-sensitive": true`
omit raw input values from CLI parse diagnostics. The CLI retains sensitivity across
references and composition branches even if a later property omits the annotation. Local serialization failures return
`CLI_OUTPUT_INVALID` with status 1 (overridable via `exitCodes.CLI_OUTPUT_INVALID`).
Optional undefined object members are omitted. A missing result, undefined array elements,
cycles, BigInt and non-finite numbers fail serialization. A failed serialization can follow
successful execution. Do not retry automatically. Group help (`<group> --help`) scopes
JSON discovery to commands under that group. `help file analyze` resolves the complete
path and rejects unknown components.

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
