# APCore Kit for TypeScript

APCore Kit bundles the [APCore runtime](https://apcore.apstack.org/), Toolkit,
and MCP, A2A, and CLI adapters in one ESM package. The Node.js APIs and commands
require **Node.js 20.10 or later**.

## Install

Kit 0.4.2 supports Core `>=0.35.0,<0.36`. See the [changelog](https://github.com/apstack/apcore-kit/blob/main/typescript/CHANGELOG.md) for upgrade notes.

```sh
npm install apcore-kit@^0.4.2 apcore-js@^0.35.0 commander@12 string-width@7 wrap-ansi@9
npm exec -- apcore-cli --help
```

No global install is required. The package also provides `apcore-mcp` and
`apcore-a2a`, which you can invoke the same way.

## Run your first module

Add TypeBox for the example's input and output schemas:

```sh
npm install @sinclair/typebox@0.34
```

Save this as `echo.mjs` and run `node echo.mjs`. The example uses plain ESM so
you can run it without a TypeScript build step.

```javascript
import { Type } from "@sinclair/typebox";
import { APCore } from "apcore-kit/core";

const kit = new APCore();
const schema = Type.Object({ message: Type.String() });

try {
  const echo = kit.module({
    id: "demo.echo",
    description: "Echo a message",
    inputSchema: schema,
    outputSchema: schema,
    execute: ({ message }) => ({ message }),
  });
  await echo.registration;

  const result = await kit.call("demo.echo", { message: "Hello from APCore Kit" });
  console.log(result.message);
} finally {
  await kit.shutdown();
}
```

It prints `Hello from APCore Kit`. The Kit re-exports Core, so no direct
`apcore-js` dependency is needed for this example.

## Choose an entry point

| Use | Import |
| --- | --- |
| Portable Core runtime | `apcore-kit/core` |
| Toolkit | `apcore-kit` or `apcore-kit/toolkit` |
| Node build-time schema compiler | `apcore-kit/schema` |
| Browser or Worker Toolkit | `apcore-kit/toolkit/browser` |
| MCP server | `apcore-kit/mcp` |
| A2A server and client | `apcore-kit/a2a` |
| CLI with host assembly | `apcore-kit/cli` |
| [Embedded CLI](https://apcore-kit.apstack.org/cli/embedded/) with an existing Registry and Executor | `apcore-kit/cli/embedded` |

Use the explicit browser entry in browser and Worker bundles. Keep the server
and CLI adapters on the server. Core's former Node-only passthroughs
(`apcore-kit/core/full`, `/config`, `/discovery`, `/sys-modules`, `/events`,
`/compiler`, `/observability`) are retired; import `Config`, discovery,
system modules, and events from their `apcore-kit/*` layers instead. See
[Packages and imports](https://apcore-kit.apstack.org/reference/packages/) for all subpaths.

In 0.4.2, use `runCli`'s optional `adaptStatus` to determine the exit status
from the complete business result before `--fields` selects output. Keep output
formatting in `adapt`. See the [status example](https://github.com/apstack/apcore-kit/blob/main/typescript/examples/cli/status.mjs).

The CLI's keyring-based device login requires a separate `npm install keytar`.
For file-based storage, set `auth.device.token_storage` to `file` in
`apcore.yaml`.

## Develop from a checkout

Run from `typescript/` with pnpm:

```sh
pnpm install --frozen-lockfile
pnpm typecheck
pnpm build
pnpm test
```

[Getting started](https://apcore-kit.apstack.org/getting-started/)
| [Examples](https://github.com/apstack/apcore-kit/tree/main/typescript/examples)
| [Changelog](https://github.com/apstack/apcore-kit/blob/main/typescript/CHANGELOG.md)

## Compile standalone schema validators

Kit 0.4.0 adds the `./schema` export. Use a local tarball to test a checkout.

The Node-only `apcore-kit/schema` entry builds preflight checks for trusted, static
JSON Schema catalogs. Install its optional build peers in the project that runs the compiler.

```sh
npm install --save-dev "ajv@^8.17.1" esbuild@0.28.2
```

```js
import { compileValidators, verifyArtifacts } from "apcore-kit/schema";

const build = await compileValidators({
  schemas: { quantity: { type: "integer", minimum: 1 } },
  minify: true,
});
verifyArtifacts(build.files, build.manifestDigest);
await build.writeTo("./generated", { runtimeOnly: true });
const { validate } = await import("./generated/validators.mjs");
console.log(validate("quantity", 3)); // true
```

Deploy the generated ES modules together with `THIRD_PARTY_NOTICES.txt`. Keep authoritative validation in Core.
See the [compiler guide](https://apcore-kit.apstack.org/layers/schema-compiler/) for async
groups, incremental builds, compatibility and limits.
