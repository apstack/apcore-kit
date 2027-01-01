# CLI examples (TypeScript)

Runnable module implementations for the TypeScript CLI, mirroring
`python/examples/cli/` and `rust/examples/cli/` in this repository.

## Quick start

From the repository root:

```bash
pnpm --dir typescript install --frozen-lockfile
pnpm --dir typescript exec node --import tsx examples/cli/create-cli.ts math add --a 5 --b 10
# {"sum": 15}
```

`create-cli.ts` registers the example modules and hands them to `createCli()`.
The same runner accepts the built-in commands, for example
`… examples/cli/create-cli.ts apcli list --format table`.

## Layout

```
examples/
├── extensions/
│   ├── math/
│   │   ├── add.ts          → math.add (a + b)
│   │   └── multiply.ts     → math.multiply (a × b)
│   ├── text/
│   │   ├── upper.ts        → text.upper (uppercase)
│   │   ├── reverse.ts      → text.reverse (reverse string)
│   │   └── wordcount.ts    → text.wordcount (chars / words / lines)
│   └── sysutil/
│       ├── info.ts         → sysutil.info (OS / Node / hostname)
│       ├── env.ts          → sysutil.env (read env var)
│       └── disk.ts         → sysutil.disk (filesystem usage)
└── README.md               (this file)
```

Each module exports a class with:

- `static moduleId` — dotted module identifier (e.g. `"math.add"`).
- `static description` — one-line human-readable summary.
- `static inputSchema` / `static outputSchema` — typebox schemas convertible
  to JSON Schema for the apcore-js Module API.
- `execute(inputs)` — synchronous handler returning an `Output`.

## Running the examples

`examples/run-examples.ts` is the TypeScript e2e runner for this SDK. It exercises all 8 example
modules across 16 scenarios (including STDIN piping and module chaining) and
verifies outputs, so it can be used as a CI smoke test.

```bash
# One-off
npx tsx examples/run-examples.ts

# Via npm script
pnpm run-examples
```

Scenarios 15 (shell completion) and 16 (module help) note that they require a
compiled CLI binary and a live apcore-js registry — those steps are skipped
with an inline message rather than a hard failure.

## Type-checking the examples

The main `tsconfig.json` excludes the `examples/` tree to keep the published
build minimal. To type-check the example modules in isolation:

```bash
npx tsc --noEmit -p tsconfig.examples.json
```

## Run the embedded CLI

`create-cli.ts` registers a Core module and supplies the live registry and executor to `createCli()`.

```sh
pnpm --dir typescript exec node --import tsx examples/cli/create-cli.ts math add --a 5 --b 10
pnpm --dir typescript exec node --import tsx examples/cli/create-cli.ts apcli list --format table
pnpm --dir typescript exec node --import tsx examples/cli/create-cli.ts math add --help
```

## Branded CLI examples

Build the SDK first with `pnpm --dir typescript build`. These examples use the public
embedded entry and the same Core instance for registration and execution.

```sh
node typescript/examples/cli/greet.mjs greet --name Alice --json
node typescript/examples/cli/analyze.mjs file analyze README.md --json
node typescript/examples/cli/analyze.mjs file:analyze README.md --no-lines
node typescript/examples/cli/analyze.mjs file analyze --help --json
```

See the [host options](../../../docs/cli/embedded.md) and
[isolated worker example](isolated/README.md) for output and cancellation.
