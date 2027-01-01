# Schema compiler verification

The public Node entry is `apcore-kit/schema`. See the [usage and compatibility guide](../../../docs/layers/schema-compiler.md). The compiler lives in `src/schema`. This directory contains development-only tests, browser probes and benchmarks.

## Reproduce

Run from the Kit repository root. The unit tests use local examples. Verification and benchmarks read six schema fixture files from the sibling Core checkout and the Kit MCP input contract. Override the Core repository path with `APCORE_CORE_ROOT`. Set `CHROME_BIN` to a Chromium or Chrome executable if needed.

```sh
pnpm --dir typescript install --frozen-lockfile
pnpm --dir typescript test:schema-aot
AOT_RELEASE_CHECK=1 pnpm --dir typescript verify:schema-aot
pnpm --dir typescript bench:schema-aot
pnpm --dir typescript bench:schema-incremental
```

Verification compares 240 shared samples and 1,536 generated boundary cases against their expectations and the public Core validator without coercion. It checks boolean and detailed validity, error presence and input preservation in all three layouts. Node runs both minified and unminified builds with string code generation disabled. Chromium runs minified builds on a loopback page and module worker under `default-src 'none'; script-src 'self'; worker-src 'self'; connect-src 'self'; base-uri 'none'`. Each context checks that string code generation raises an EvalError. HTTP request logs confirm that concurrent preloading and validation fetch only the requested group and its dependencies.

## Business verification and release assessment

The default run adds 54 checks over 16 Kit files under `schemas/` and two live health module declarations. The compiler receives the original documents directly. An independent Ajv instance checks the original resources. For the Core comparison only, the public in-memory resolver expands the two files that reference other documents. The driver executes the health, manifest and usage modules with an in-memory registry and usage records. It also exercises configuration, ACL, bindings, controls and metadata. The default total is 1,830 samples per configuration.

Set `AOT_BUSINESS_CATALOG` to a trusted JSON file containing an array of `{id, schema, valid, invalid}` objects. Use distinct IDs and nonempty arrays of JSON examples for both outcomes. Use sanitized data only. The verifier serves the cases to a local browser. The optional catalog used for this evaluation included 14 generated command input and output schemas, a policy document schema with 54 actual records, and a catalog manifest schema. Samples for command arguments and results were constructed from the scanned contracts. No external commands were executed. This added 108 checks, bringing the local total to 1,938. The external catalog is excluded from this repository.

The health detail and summary use the canonical files. Both the checked-in examples and the live module responses are checked against the original documents, Core and generated validators. With `AOT_RELEASE_CHECK=1` a producer mismatch fails the run.

To test the actual distribution, run `node typescript/scripts/schema-install-matrix.mjs /path/to/kit.tgz /path/to/core.tgz`. The script creates isolated npm, pnpm and Yarn consumers with each combination of optional peers and checks the Node entry, TypeScript declarations, browser boundary and generated modules. It uses local tarballs and downloads the declared dependencies from npm.

## Benchmark protocol

Both benchmark commands write JSON with the Node version, platform, architecture and trial count. They default to 21 trials per row. Set `AOT_BENCH_TRIALS` to a positive integer to change it. Each measurement includes the samples in acquisition order, median, nearest-rank P95 and maximum. Use larger runs for tail latency comparisons and record the host and installed tool versions alongside each report.

The runtime experiment launches a fresh Node process with the compile cache disabled for each trial. It times the entry import, first validated call including import, next group when available, and full catalog traversal including import. It then checks another 1,000 calls across the loaded catalog. Peak resident memory covers the child process lifetime up to sampling. Heap usage is sampled after the warm loop. Timings exclude process launch, fixture loading, compilation of standalone bundles, network latency and disk-cache eviction. Runtime sizes include required JavaScript helpers. Gzip is computed separately for each module. Metadata, notices and declarations are reported as separate uncompressed counts. The Core and Ajv comparison bundles embed their catalogs.

The incremental experiment times clean, unchanged and single-edit builds in process, excluding file writes. Each edit is compared against a clean build for exact artifact equality. The following tables preserve historical runs with their original trial counts.

### Incremental build measurements

Historical Phase 2.2 results before the health contract correction. Five in-process trials on the same host, with minification and 32 IDs per group. Durations include source preparation and bundling, excluding file writes and validation. Every edited build matched the corresponding clean manifest and file hashes. The business edit changes a document title. The other edits change one maximum.

| Catalog | Full ms | Unchanged ms | One edit ms | Reused documents | Recompiled templates |
| --- | ---: | ---: | ---: | ---: | ---: |
| 34 business schemas | 77.249 | 1.598 | 25.688 | 33 | 1 |
| 500 varied | 94.820 | 0.961 | 34.146 | 499 | 0 |
| 2,000 similar | 35.720 | 3.535 | 21.093 | 1,999 | 0 |

Each example changed two runtime modules, the loader and one chunk. Structural edits and changes to shared dependencies can affect additional files.

## Phase 2.1 runtime measurements

Node 26.13.1 on macOS arm64, Core 0.35.0, Ajv 8.20.0 and esbuild 0.28.2. All 1,776 samples passed per configuration, including Chromium 160. The benchmark uses seven fresh Node processes per row with the compile cache disabled. First time includes importing the index, required modules and one validation. All time includes one visit to every ID. The JSON also reports entry import and incremental time to a second group when available. Timings exclude process launch, build time, network latency and disk-cache eviction. Sizes include minified runtime dependencies and exclude optional JSON metadata. Gzip is summed per file.

| Catalog | Layout | First ms | All ms | First bytes | First gzip | Total bytes | Total gzip |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 500 similar | Single, pooling off | 8.130 | 26.133 | 986,953 | 46,286 | 986,953 | 46,286 |
| 500 similar | Single | 0.866 | 1.458 | 15,308 | 3,466 | 15,308 | 3,466 |
| 500 similar | Group 32 | 1.117 | 3.996 | 11,063 | 3,182 | 17,849 | 5,961 |
| 2,000 similar | Single | 2.232 | 3.165 | 54,906 | 10,268 | 54,906 | 10,268 |
| 2,000 similar | Group 32 | 1.617 | 9.534 | 34,174 | 7,398 | 63,698 | 19,052 |
| 500 varied | Single | 7.850 | 23.700 | 1,000,687 | 55,459 | 1,000,687 | 55,459 |
| 500 varied | Group 8 | 1.273 | 34.603 | 27,072 | 4,886 | 998,725 | 104,289 |
| 500 varied | Group 32 | 1.519 | 25.899 | 71,975 | 6,638 | 996,922 | 68,854 |
| 500 varied | Group 64 | 2.114 | 26.928 | 135,155 | 9,902 | 998,986 | 62,201 |
| 500 varied | Module | 1.973 | 65.571 | 37,370 | 10,756 | 1,057,030 | 400,129 |
| 500 varied | Core lazy | 6.016 | 16.358 | 234,006 | 45,592 | 234,006 | 45,592 |
| 240 shared | Single | 2.139 | 6.048 | 176,821 | 21,032 | 176,821 | 21,032 |
| 240 shared | Group 32 | 1.547 | 9.309 | 35,254 | 7,692 | 178,088 | 29,575 |
| 240 shared | Core lazy | 5.465 | 17.663 | 182,564 | 42,181 | 182,564 | 42,181 |

The similar catalog varies numeric bounds and compiles to one template. The varied catalog changes property names and nested constraints, producing 500 templates. For sparse access to varied schemas, start with groups of 32 and measure the actual access pattern. Smaller groups can reduce initial bytes while increasing total gzip size and full traversal time. A module per ID also enlarges the initial index. For full scans of varied schemas, Core lazy was faster and smaller here. These local timings do not predict browser network latency.
