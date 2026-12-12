---
description: "Normative filesystem discovery specification for apcore-kit/toolkit: host layout, bounded scanning, symlink containment, hidden-entry rules, and canonical ID derivation migrated from apcore PROTOCOL_SPEC §3."
---

# Toolkit Discovery Specification

> **Status:** Normative for `apcore-kit 0.3.x`. Migrated from `apcore` PROTOCOL_SPEC §3
> (Directory Specification) in the 0.35 / 0.3 split.
> **Core boundary:** `apcore`'s `Registry` is pure-memory. It never scans a filesystem,
> never follows a symlink, and never watches for file changes. A host that wants
> filesystem discovery uses this layer, then registers each discovered module through
> Core's public registration API.
> **Implementation:** `toolkit/discovery` in Python, TypeScript, and Rust
> (`scan_extensions`, `scan_multi_root`, `DefaultDiscoverer`, `register_into`).

## 1. Scope

This specification defines the **default explicit discovery** used by the Kit toolkit,
CLI, and host applications. It covers:

- the recommended host directory layout;
- which entries are ignored;
- symlink policy and containment;
- the bounded scanning algorithm;
- canonical ID derivation from a relative path.

It does **not** define Core registration, metadata parsing, or module execution. Those
remain in Core and in the companion toolkit specifications.

OS file watching, directory-reflection multi-class loading, automatic dependency
graphs, and entry-point reflection are **retired**. A host selects a root and invokes
discovery explicitly, or registers modules explicitly.

## 2. Host Directory Layout

A host using the default filesystem layout **SHOULD** follow this structure. Core does
not require it; the layout is a convention consumed by this layer.

```text
{project_root}/
├── extensions/                   # Extension roots (default, max nesting: 8)
│   ├── api/                      # Level 1 grouping: API entry layer
│   │   ├── validator/
│   │   ├── parser/
│   │   └── handler/
│   ├── orchestrator/             # Level 1 grouping: orchestration layer
│   │   ├── engine/
│   │   ├── validator/
│   │   └── parser/
│   └── executor/                 # Level 1 grouping: execution layer
│       ├── handler/
│       └── validator/
│
├── schemas/                      # Optional schema documents
│   └── {canonical_id}.schema.yaml
├── acl/                          # Optional ACL policy files
│   └── {scope}_acl.yaml
└── apcore.yaml                   # Optional host configuration
```

The nesting depth below an extension root (not counting the root itself) **MUST NOT**
exceed `extensions.max_depth`, default `8`.

Level-1 groupings carry no protocol meaning beyond the ID they produce:

| Grouping | Responsibility | Typical level-2 groupings |
|---|---|---|
| `api` | External request entry layer | `validator`, `parser`, `handler` |
| `orchestrator` | Task scheduling and process control | `engine`, `validator`, `parser`, `scheduler` |
| `executor` | Business execution | `handler`, `validator`, `connector` |
| `common` | Shared components | `util`, `middleware`, `decorator` |

Multiple roots may be declared through `extensions.roots`. A root entry may carry a
namespace; the namespace is prepended to the derived canonical ID. When no roots are
declared, the default root is `./extensions`.

## 3. Canonical ID Derivation

For a discovered file, the canonical ID is derived from the **canonical real path**
relative to its extension root:

```text
id_generation:
  source: directory_path
  exclude:
    - extensions_root_dir
    - file_extension
  example:
    input: extensions/executor/validator/db_params.py
    output: executor.validator.db_params
```

Rules:

1. Remove the extension root prefix.
2. Remove the file extension.
3. Replace path separators with `.`.
4. Apply a declared namespace prefix, if the root has one.
5. Validate the result as a Core canonical module ID; an invalid ID is reported as a
   warning and skipped, not registered.
6. Duplicate IDs are rejected (the first occurrence wins); a case-only collision is
   reported as a warning.

An explicit `id_map` override may replace a derived ID. The override is applied after
discovery and before registration. Core remains the authority for ID validation and
conflict detection at registration time.

## 4. Hidden and Ignored Entries

The following entries are **always** ignored during traversal:

| Pattern | Examples | Reason |
|---|---|---|
| Starts with `.` | `.git/`, `.env` | Hidden files/directories |
| Starts with `_` | `_internal/`, `_test.py` | Internal entries |
| `__pycache__/` | — | Python cache |
| `node_modules/` | — | Installed dependencies |
| `*.pyc` | — | Compiled Python |

These rules are built in and are **not configurable**.

`extensions.ignore_patterns` **MAY** add glob patterns. Each pattern is matched against
the entry **name** (one path segment, case-sensitive) using Core's canonical glob
algorithm (A25, PROTOCOL_SPEC §9.2.3). A configured pattern is a union with the built-in
rules: it cannot remove one.

## 5. Symlink Policy

Default mode **MUST NOT** follow symbolic links:

```yaml
extensions:
  follow_symlinks: false   # default
```

When `follow_symlinks: true`:

1. Resolve the entry to its canonical real path **before** accepting it.
2. Reject the entry when that real path is outside the canonical extension root. Emit
   a warning and continue.
3. Track visited real paths for both files and directories. A file is recorded once,
   under its real path; an aliased directory already visited is skipped.
4. Derive the canonical ID from the real path, never from the alias. An alias-derived
   ID would depend on filesystem iteration order and could register the same file twice
   under different IDs.
5. A directory cycle terminates because its real path is already in the visited set.

A symlink is therefore **recorded once, under its real path**. Containment, duplicate
detection, module ID derivation, and cycle termination all use the same key.

A symbolic-link attack that replaces a link between the scan and the load (TOCTOU) is
outside this specification; whether a host needs descriptor-level defences depends on
whether the extension root is attacker-writable.

## 6. Scanning Algorithm

```text
scan_extensions(root, config):
  require root exists and is a directory, else fail with a configuration error
  visited_real_paths ← {canonical(root)}
  modules ← []
  scan_dir(root, depth = 0)

scan_dir(dir, depth):
  if depth > config.max_depth:
     warn and return
  for entry in sorted(dir):
     if entry.name matches a built-in ignored rule
        or config.ignore_patterns under A25:
        continue
     if entry is a symlink and not config.follow_symlinks:
        continue
     if entry is a symlink:
        real ← canonical(entry); if real is outside root: warn and continue
     if entry is a directory:
        if real already visited: warn (cycle) and continue
        mark real visited; scan_dir(entry, depth + 1)
     if entry is a supported module file:
        real ← canonical(entry)
        if real already visited: continue
        if real is outside root: warn and continue
        mark real visited
        id ← canonical_id(relative(real, root))
        if id is valid: modules.append((real, id))
        else: warn
  return modules
```

The scan is **deterministic** for a given tree: directory entries are processed in
lexicographic order. The scan is **bounded**: `extensions.max_depth` caps recursion and
the visited set caps duplicate work.

## 7. Errors and Warnings

| Condition | Outcome |
|---|---|
| Root missing or not a directory | Fail with the host configuration error |
| Entry unreadable | Warn, skip the entry, continue |
| Symlink target outside root | Warn, skip |
| Directory cycle | Warn, skip |
| Depth limit reached | Info/warn, skip subtree |
| Invalid canonical ID | Warn, skip file |
| Duplicate ID | Reject the duplicate, keep the first |
| Case-only ID collision | Warn |

Discovery failures are per-entry wherever the algorithm says "continue": one bad file
does not abort the remaining tree. A missing root and an unreadable root are the
exceptions — the caller asked for a scan and cannot be given a silent empty result.

## 8. Registration Boundary

Discovered modules are **not** registered by the scanner itself. The host explicitly
calls the registration entry point:

```text
discoverer = DefaultDiscoverer(roots)
count = discoverer.register_into(registry)
```

Registration uses Core's public `Registry.register` API. The scanner never mutates
Core registry state directly, never bypasses validation, and never creates a
"discovery registry" with hidden behavior. This is the boundary that replaced the
retired Core `Registry.discover` API.

## Related Specifications

- [Binding Loader Specification](./toolkit-bindings.md)
- [Runtime Specification](./runtime.md)
- [Toolkit Binding Loader feature](../toolkit/features/binding-loader.md)
- [ScannedModule & BaseScanner](../toolkit/features/scanning.md)
- Core PROTOCOL_SPEC §2 (canonical IDs and reserved words)
