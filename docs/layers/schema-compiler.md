---
description: "Build standalone JSON Schema preflight validators with the optional Node-only apcore-kit/schema entry. Deploy generated ESM to Node, browsers and workers."
---

# Schema compiler for TypeScript

Use `apcore-kit/schema` to generate validators during a Node build when a catalog is known in advance. The resulting ES modules can reject invalid JSON before a request reaches a server. Run authoritative validation and authorization through Core on every request. A preflight decision grants no permission to execute.

The TypeScript SDK exports `./schema` starting in Kit 0.4.0. The compiler runs in Node.js. Its generated validators can run in Node.js, browsers and workers.

## Install and build

Use Node.js 20.10 or later and one compatible copy of `apcore-js`. The build requires two optional peers. Install them in the workspace that runs the compiler. For a local build, substitute the Kit tarball path for the package specifier.

```sh
npm install apcore-kit@^0.4.2 "apcore-js@>=0.35.0 <0.36.0"
npm install --save-dev "ajv@^8.17.1" esbuild@0.28.2
```

Save the build step as `build-validators.mjs` and run `node build-validators.mjs`. Only compile trusted documents. The compiler generates code during the build and requires a Node environment that allows it.

=== "TypeScript"

    ```ts
    import { compileValidators, verifyArtifacts } from "apcore-kit/schema";

    const build = await compileValidators({
      schemas: {
        "orders.create": {
          type: "object",
          additionalProperties: false,
          required: ["quantity"],
          properties: { quantity: { type: "integer", minimum: 1 } },
        },
        "orders.list": { type: "object" },
        "accounts.read": { type: "object", required: ["id"] },
      },
      dialect: "2020-12",
      target: "esm",
      standalone: true,
      split: "group",
      groupBy: id => id.split(".")[0],
      groupSize: 32,
      minify: true,
    });

    verifyArtifacts(build.files, build.manifestDigest);
    await build.writeTo("./generated");
    ```

Use the generated entry from an application, browser or module worker. Never import the Node compiler into a browser bundle.

=== "TypeScript"

    ```ts
    import { preload, validate, validateDetailed } from "./generated/validators.mjs";

    await preload(["orders.create"]);
    console.log(await validate("orders.create", { quantity: 2 })); // true
    const result = await validateDetailed("orders.create", { quantity: 0 });
    console.log(result.valid, result.errors[0].keyword); // false, minimum
    ```

### Build from a JSON file

From a built checkout, run the [example build command](https://github.com/apstack/apcore-kit/blob/main/typescript/examples/schema/compile.mjs) with a trusted map of schema names to schemas and a dedicated output directory, then verify the generated directory (catching missing, modified or stale surplus files) with the [example verification script](https://github.com/apstack/apcore-kit/blob/main/typescript/examples/schema/verify.mjs):

```sh
node typescript/examples/schema/compile.mjs typescript/examples/schema/checks.json ./generated
node typescript/examples/schema/verify.mjs ./generated
```

In CI, rebuild into a clean directory or compare the committed directory against the expected `manifestDigest` to catch stale or tampered artifacts before deployment.

### Build from module definitions

After registering the modules, select the contracts that can be shared with the target client. For a stable build, keep the registry unchanged during this step. The example takes an initialized Core application and generates two checks per listed module. Limit the IDs further if some contracts are private.

=== "TypeScript"

    ```ts
    import type { APCore } from "apcore-js";
    import { compileValidators } from "apcore-kit/schema";

    export async function buildModuleChecks(app: APCore) {
      const schemas = Object.fromEntries(app.registry.list().flatMap(id => {
        const def = app.registry.getDefinition(id);
        if (!def) throw new Error("Missing module " + id);
        return [
          [id + ".input", def.inputSchema],
          [id + ".output", def.outputSchema],
        ];
      }));
      return compileValidators({ schemas });
    }
    ```

Only JSON Schema data is portable. Keep executable transforms, custom validators and redaction in the host. Validate the generated inputs and outputs against representative examples before deploying them.

## Choose a layout

| `split` | Generated functions | When to use |
| --- | --- | --- |
| `"single"` (default) | Synchronous `validate` and `validateDetailed` | Small catalogs, similar shapes or frequent full scans |
| `"group"` | Async checks and `preload(ids)` | Features used together, such as a family of order operations |
| `"module"` | Async checks and `preload(ids)` | A small number of IDs visited per session |

In async modes the entry indexes IDs without loading validation chunks. Always await a decision before branching. Concurrent calls for a group share an import. A rejected import is removed from the helper cache, though a host module loader can still cache the failed URL. Smaller groups reduce the code needed for some first calls and can increase total compressed transfer and request count.

## Build API

`compileValidators(options)` returns a promise of `CompileResult`.

| Option | Default | Meaning |
| --- | --- | --- |
| `schemas` | Required | A nonempty record of named, object-form Draft 2020-12 schemas |
| `dialect` | `"2020-12"` | The only supported build dialect. The compiler rejects other dialects and incompatible `$schema` values |
| `strict` | `false` | Enable Ajv strict schema checks, for example requiring explicit types for type-specific assertions |
| `target`, `standalone` | `"esm"`, `true` | The only supported output combination, targeting ES2022 |
| `minify` | `false` | Minify runtime code |
| `split` | `"single"` | Select the calling convention and layout above |
| `groupBy`, `groupSize` | One bucket, 32 IDs | Group mode only. Sorted IDs are bucketed by nonempty labels and partitioned at this positive integer limit |
| `poolBounds` | `true` | Share code for equal shapes with different inclusive and exclusive numeric bounds |
| `linkResources` | `false` | Resolve references across supplied documents by absolute root `$id` |

Use deterministic group labels. Labels and IDs are data and never form file paths. With linking disabled each entry is self-contained. With linking enabled, relative references resolve against the resource URI. Identical aliases choose the first sorted ID. Conflicting definitions fail. Core checks the projected in-memory graph for cycles and depth. A reference never triggers filesystem or network retrieval.

### Incremental compilation

Keep a compiler instance alive in a build process. Each call takes the complete desired catalog, including unchanged entries.

=== "TypeScript"

    ```ts
    import { createValidatorCompiler } from "apcore-kit/schema";

    const compiler = createValidatorCompiler();
    const schemas = {
      order: { $id: "https://example.org/order", properties: { count: { $ref: "quantity" } } },
      quantity: { $id: "https://example.org/quantity", type: "integer", minimum: 1 },
    };
    await compiler.compileValidators({ schemas, linkResources: true });
    schemas.quantity.minimum = 2;
    const next = await compiler.compileValidators({ schemas, linkResources: true });
    console.log(next.stats);
    console.log(await next.writeTo("./generated-next"));
    compiler.clear();
    ```

The session keeps one successful in-memory snapshot. An unchanged build skips bundling. Edits invalidate transitive users of a linked resource. Unchanged templates can still be reused. Changing strict checks, bounds pooling or resource linking resets reuse. Changed layouts or documents trigger a new bundle. Only the latest started build may replace the cached snapshot. Failed builds leave the previous snapshot intact. `clear()` also invalidates pending cache updates.

`stats` reports `reusedDocuments`, `compiledTemplates`, `reusedTemplates` and `reusedBundle`. The compiler preserves property order inside documents, so reordering keys may invalidate cached work.

## Deployment and compatibility

`files` maps filenames to UTF-8 text. `writeTo(directory)` reports `written` and `unchanged` paths. The writer reads the destinations and stages all changed files before replacing each file by rename. Existing surplus files stay in place. The directory switch is not atomic, so an interrupted deployment can leave mixed versions. Build into a trusted directory. Publish a complete versioned directory and keep old chunks reachable while old clients are active.

| Output | Use |
| --- | --- |
| `validators.mjs` | Runtime entry with named functions |
| `chunk-*.mjs` and `shared-*.mjs` | Runtime dependencies in split layouts |
| `validators.d.mts` | Standalone declarations reflecting the actual sync or async interface |
| `THIRD_PARTY_NOTICES.txt` | License text for bundled Kit and Ajv helpers. Keep this file with the generated code |
| `schemas.json` | Original catalog for rebuilds |
| `manifest.json` | Version fields, tool versions, entry digests, transitive dependencies, groups and file hashes |

For a runtime deployment in a clean directory, use `await build.writeTo("./public/checks", {runtimeOnly: true})`. This writes all `.mjs` files and the notices, omitting schemas, manifest and declarations. Keep the complete build for verification and TypeScript development. CommonJS applications can load the ESM entry with `await import("./generated/validators.mjs")`.

Deploy all generated `.mjs` files together. Generated code requires no Ajv, esbuild, Kit or Core runtime import. It supports CSP without `unsafe-eval` when the policy permits loading its modules and workers. Serve the files as JavaScript with the correct origin policy. Code can reveal schema names and constraints even if the metadata stays private.

`verifyArtifacts(files, expectedManifestDigest?)` checks a complete build, including declarations and metadata, without importing its code. It rejects missing and unlisted files, then returns the parsed manifest on success. Verify before selecting runtime files. The SHA-256 `manifestDigest` covers the exact manifest bytes. The manifest records digests of the other files. To detect replacement, obtain the expected digest from a trusted release record separate from the downloaded files. This check provides no signature or publisher identity.

| Compatibility field | Supported value | Commitment |
| --- | --- | --- |
| `manifestVersion` | `"1.0"` | Incompatible metadata changes require a new format version |
| `runtimeAbi` | `1` | Generated function names, sync/async behavior and result shapes stay compatible within the ABI |
| `profile` | `"kit-preflight-1"` | Intentional changes to validation semantics require a new profile |
| `schemaDialect` | `"2020-12"` | Builds accept the documented subset below |

The current verifier accepts these exact versions and standalone ESM. Unsupported versions, including experimental manifests, fail closed. Rebuild from the original catalog and options when migrating. With fixed inputs, compiler, dependencies and options, changing the invoking working directory does not change output hashes. Compiler dependency versions are recorded for reproducibility. Byte-for-byte output, internal chunk names and diagnostic wording can change across tool versions. Consume the named entry and manifest instead of hard-coding chunk paths.

## Limits and errors

Inputs must be JSON values. Checks preserve inputs and perform no coercion, default insertion or property deletion. Formats are annotations. Decimal multiples use the round-trippable decimal representation of finite JavaScript numbers. Precision lost while parsing a number cannot be recovered.

The build uses Ajv’s Draft 2020-12 implementation. Convert older Draft-07 and 2019-09 schemas explicitly and test the result before switching. Use a type union for nullable values. Both strict settings leave `format` as an annotation. The compiler treats `x-sensitive` as metadata. The default mode also permits unknown `x-` annotations. It rejects `x-artifact-ref`, `x-media-types` and `x-max-bytes` because these need host enforcement. Use strict mode to catch unknown annotations on compiled branches.

The compiler rejects unsupported keywords, asynchronous schemas, ambiguous dynamic scopes, nonterminal references on same-instance composition branches, `__proto__` names in schema maps, and unsupported combinations of composed tail evaluation with `unevaluatedItems`. Input objects and `const` or `enum` literals compare by their own JSON members, including `__proto__`, `constructor` and `toString`. Invalid `pattern` and `patternProperties` expressions fail even in unused definitions. Retain full Core validation for richer contracts, warnings, policy, redaction and wire errors.

| Failure | Handling |
| --- | --- |
| Invalid or unsupported documents | Catch `SchemaCompilationError` and inspect `diagnostics` for ID, phase, source pointer, keyword and message. Invalid compiler options fail separately |
| Invalid JSON input value against a known schema | `validate` returns false. `validateDetailed` returns `{valid, errors}` with `code: "SCHEMA_VALIDATION_ERROR"`, `keyword`, `instancePath`, `schemaPath` and `params` on each issue |
| Unknown ID | `UNKNOWN_SCHEMA` throws or rejects according to layout |
| Failed dynamic import | `CHUNK_LOAD_FAILED` rejects with the underlying cause |
| Incompatible or damaged build | Catch `ArtifactError` with `INCOMPATIBLE_ARTIFACT` or `INVALID_ARTIFACT` |

The generated `ValidationIssue` type exposes `params.limit`, `params.multipleOf` and `params.missingProperty` where available. A missing required field also sets `issue.missingProperty`. Use the keyword and parameters to render localized messages. The schema path refers to the compiled schema. Diagnostics omit raw instance values. Paths and missing property names may reveal field names. Diagnostic codes are local to the build and preflight APIs.
