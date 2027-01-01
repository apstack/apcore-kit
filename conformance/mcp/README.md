# Cross-language conformance fixtures

These JSON files are the **behavioural contract** shared by `apcore-mcp-python`,
`apcore-mcp-typescript` and `apcore-mcp-rust`. Every SDK loads the data from this directory and
runs its own assertions against the same expected results.

Fixtures live in `fixtures/`. Nothing else in this directory is normative.

## What each fixture pins

| Fixture | Entry point | Cases | Pins |
|---|---|---|---|
| `tool_mapping.json` | `MCPServerFactory.build_tool(descriptor)` | 2 | apcore Module → MCP `Tool` (SRS §7.1). Contract 2.0: runtime input-schema preservation, basic field mapping, and that `x-` extensions survive into the MCP input schema. |
| `openai_tool_mapping.json` | `OpenAIConverter.convert_descriptor(descriptor, embed_annotations, strict)` | 4 | apcore Module → OpenAI function definition (SRS §7.2). Module-ID normalization (`.` → `-`), `x-llm-description` priority, `x-` stripping, and `mcp_` extras reaching the description. |
| `schema_validator_cache.json` | MCP structured output and Toolkit JSON file verification | 37 | Reuse after schema edits, invalid reference recovery, draft selection, annotations, decimal multiples, object keys and array uniqueness. |
| `output_redaction.json` | `ExecutionRouter` output redaction | 2 | F-038. `x-sensitive` fields masked with `***REDACTED***`; unmarked fields left alone under an empty schema. |
| `request_cancellation.json` | `tools/call`, `notifications/cancelled` | 2 | A direct tool call observes cancellation and exits before an unrelated call is released. Covers different request IDs on one stdio connection and the same request ID in two initialized Streamable HTTP sessions. |
| `acl_config.json` | Config Bus `mcp.acl` loading | 11 + 21 error | How a raw `mcp.acl` JSON value becomes an ACL — null/empty means no ACL, `default_effect`, rule ordering, the `approval` key's closed value set, and PROTOCOL_SPEC §6.2.1's closed pattern-array shape with its normative validation order (`contract_version` 1.2). |
| `system_surface.json` | `tools/list`, `resources/list`, `resources/templates/list` | 9 modules (3 tools + 3 resources + 3 templates), plus 6 `not_tools` negatives | Each canonical `system.*` module's exact MCP primitive and its name or URI, including the RFC 6570 `{?period}` suffix on `system.usage.module`. **Not case-shaped** — it is a declarative surface description with `tools` / `not_tools` / `resources` / `resource_templates` / `extension` keys rather than `test_cases`. Added in 0.19.0. |
| `middleware_config.json` | Config Bus `mcp.middleware` guard (`build_middleware_from_config` / `buildMiddlewareFromConfig`) | 7 + 4 error | Kit 0.3 retirement contract: a null or empty `mcp.middleware` value is accepted and yields no middleware, while any non-empty entry (bare types, custom options, multiple entries, unknown type, missing type, non-object, unknown keys) MUST fail closed with `CONFIG_INVALID` naming `mcp.middleware`. |
| `openapi_backend.json` | `openapi_backend(spec, …)` | 9 + 3 config + 4 error | That the module IDs apcore-toolkit's scanner emits (in apcore's alphabet since toolkit 0.13.0) are registered as emitted and reach the MCP tool name and OpenAI function name unchanged, and that an ID the registry would still refuse is skipped with a WARNING before the writer; HTTP-method → `ToolAnnotations`; the path-typed handling of `spec` (URL verbatim, relative resolved against `project_root`, empty discarded); and the four fatal configurations (`contract_version` 2.0). See [`features/openapi-backend.md`](../docs/features/openapi-backend.md#conformance). |
| `schema_converter.json` | `SchemaConverter.convert_input_schema(descriptor, strict=false)` | 8 + 1 error | `$ref` sibling-key preservation during inlining — a sibling written beside `$ref` (e.g. `x-sensitive`) MUST survive resolution and wins on key conflict, merged at every depth and across chained refs. A missing `$defs` entry still raises. Added 0.22.0 after apcore 0.31.0 (D-98/D-124) and apcore-toolkit 0.12.0 fixed the identical defect in their own resolvers. See [`features/schema-converter.md`](../docs/features/schema-converter.md#ref-sibling-keys-are-preserved). |

### Schema validator reuse

Run the cases in `schema_validator_cache.json` in order against the same output
slot. The current schema and value determine the result, even after a failed
preparation. The three SDKs use bounded, in-memory LRU caches for structured
output validators. Each cache holds up to 128 entries. Documents larger than
64 KiB in the SDK's compact UTF-8 representation still undergo validation but
bypass storage. The compiled validators can occupy more memory than their
source documents.

Toolkit's JSON file verifier also runs every schema/value pair against a
temporary JSON file. This pins the same acceptance rules without requiring
Toolkit to load an MCP transport or share the MCP cache implementation.

A changed dialect, local definition or validation policy selects a different
validator. Identical declarations can reuse a validator across registrations.
No cache entry grants access to a module or replaces the current invocation's
generation checks, redaction or validation. Python keeps tool input order for
diagnostics and separates input, output and elicitation validators. Rust keys
form and output validation by their format policy.

Run `scripts/benchmark-mcp-schema.sh` from the repository root after installing
the Python and TypeScript development dependencies. The script uses the first
fixture's local reference. Each miss has a distinct title. Each hit uses a
detached copy of a warmed schema. Results are median microseconds per call
across seven batches of 100 misses or 2,000 hits. Timing includes the cache
lookup and validation, excludes descriptor construction and transport, and
uses the Rust release profile. Compare the two paths within each SDK. The
benchmark has no timing threshold in CI.

### Runtime input contract

Commit canonical fixture changes with their SDK drivers. CI loads the fixture
from the Kit checkout under test and fails if it is missing.

`mcp_input_contract.json` (contract 1.0) pins issue #20 using 11 schemas and 27
valid/invalid inputs. All three SDK drivers use real registries and executors to
compare discovery, preflight, direct execution and routing with `validate_inputs`
on and off. Cases cover optional defaults, meaningful explicit null, required
fields, nested task objects/arrays, free-form payloads, explicit additional-property
policies and local references. Factory schema copies are tested for independence.
An additional 17 shared root-schema cases cover explicit non-object types, invalid type declarations/unions, object-containing unions, discovery exclusion and agreement with native preflight.
`tool_mapping.json` contract 2.0 removes implicit `additionalProperties: false`
from MCP discovery expectations; standalone converter and OpenAI fixtures are unchanged.

### Driven by all three bridges

`tool_projection.json` verifies the same module across the public MCP tool factory,
OpenAI Chat and Responses exporters, and Anthropic exporter in all three SDKs.
It covers distinct tool envelopes, strict options, recursive references,
schema extension handling, and approval metadata.

`acl_config.json` at `contract_version` 1.2 and `openapi_backend.json` are driven by
`apcore-mcp-python`, `apcore-mcp-typescript` and `apcore-mcp-rust` as of each bridge's 0.20.0.
Their expectations were computed by running the real upstreams — apcore 0.29.0's `ACLRule` errors
and, for `openapi_backend.json` at `contract_version` 2.0, apcore-toolkit 0.13.0's scanner (1.0 used
0.11.1's) — rather than transcribed from prose.

`openapi_backend.json` uses three sections rather than the usual two: `test_cases` (document →
modules), `config_cases` (how the `spec` value resolves), `error_cases` (fatal configurations).
Each has its own uniform shape, so a driver dispatches on the section rather than sniffing keys.

**A case must not defeat a driver's own technique.** `not_with_one_operand_accepted` names a literal
caller rather than `*` because the Rust driver probes `default_effect` by calling `check()` with a
pair it expects no rule to match — and `["$not", "banned.*"]` matches almost every module ID, so a
`*` caller would have fired the rule on the probe. Found by that driver failing.

**Mirror policy for shape cases.** Every `acl_config.json` case that pins a pattern-array *shape*
appears twice — once with the shape in `callers`, once in `targets`. §6.2.1 constrains the two
fields identically, and an implementation that validates one and infers the other is precisely the
defect the mirrors exist to catch. apcore's own `acl_pattern_arity.json` carries the same
`*_in_callers_*` / `*_in_targets_*` pairs for the same reason. Cases that pin *ordering* or
*acceptance* need no mirror.

**What a shared error case may pin.** The **bridge's** own prefix (`mcp.acl.rules[0]`) plus, via
`expected_error_names_field`, the **bare** name of the offending field — never a reason phrase
originating in apcore or apcore-toolkit. Measured, not assumed: for one §6.2.1 fault apcore-python
writes *"ACLRule has an invalid 'targets' (PROTOCOL_SPEC §6.2.1): '$not' at index 0 MUST be followed
by exactly one pattern, got 2"*, apcore-js writes *"Rule 0 'targets' has an illegal pattern-array
shape: '$not' at index 0 takes exactly one operand and this carries 2"*, and apcore-rust names the
offending element (`'callers[1]'`) rather than the field. An earlier draft of `acl_config.json` 1.2
pinned fragments read off apcore-python alone; two of six failed against apcore-js, and the quoted
field name then failed against apcore-rust. The bare token is the only spelling all three share.
This is the same rule that has always kept the `deny` + `approval: required` rejection out of the
shared error cases.

## Fixture format

Every file is a single JSON object:

```jsonc
{
  "description": "What this fixture pins, in prose.",
  "entry_point": "The function or method under test.",   // optional
  "spec": "srs-apcore-mcp.md#7.1",                        // optional, the normative source
  "test_cases": [ { "id": "...", "description": "...", /* inputs and expectations */ } ],
  "known_gaps": [ { "id": "...", "severity": "...", "status": "...", "description": "..." } ]
}
```

Input and expectation keys vary by fixture — they mirror the entry point's own parameters — so read
the file before writing a loader for it.

### `known_gaps`

A `known_gaps` entry records a divergence that is **deliberately not pinned** by a test case, because
pinning it would declare one language's behaviour correct when the disagreement lives upstream in
apcore itself. Each entry states what was measured in each language and where the real fix belongs.
Do not "fix" a bridge to match a known gap; fix it upstream, then delete the gap and add a case.

## Adding or changing a fixture

1. A fixture change is a **contract change**. Update the fixture and the affected drivers in all
   three SDKs together.
2. Keep case `id`s stable; SDK tests reference them in failure messages.
3. Give every case a `description` that says what would be wrong if it failed.
4. Prefer inputs with no incidental ambiguity. `output_redaction.json`'s
   `empty_schema_leaves_unmarked_fields_alone` deliberately uses field names with no secret
   connotation, because the three upstream libraries disagree about secret-sounding names — that
   disagreement is recorded as a `known_gap` instead.

## How each SDK loads them

The SDKs read `mcp/conformance/fixtures` in the Kit checkout. They also honour
**`APCORE_CONFORMANCE_FIXTURES`** for an explicit fixtures directory. Missing fixtures fail CI.

| SDK | Loader |
|---|---|
| Python | `tests/conformance_fixtures.py` |
| TypeScript | `tests/conformance-fixtures.ts` |
| Rust | `tests/common/mod.rs` for integration tests and the inline input and cancellation tests. Some older inline tests use their own `conformance_fixture()` helper. |

If you are implementing a fourth bridge, these fixtures plus
[`docs/examples-spec.md`](../docs/examples-spec.md) are the compliance surface to target.
