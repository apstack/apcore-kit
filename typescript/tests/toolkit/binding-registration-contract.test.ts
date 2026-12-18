/** External binding contracts through the Kit loader. */

import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { mkdtempSync, writeFileSync, mkdirSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';

import { FunctionModule, ModuleError, Registry } from 'apcore-js';
import {
  BindingFileInvalidError,
  BindingInvalidTargetError,
  BindingModuleNotFoundError,
  BindingCallableNotFoundError,
  BindingNotCallableError,
  BindingSchemaInferenceFailedError,
  BindingLoader,
} from 'apcore-kit/toolkit';

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

let tmpDir: string;
let loader: BindingLoader;
let registry: Registry;

beforeEach(() => {
  tmpDir = mkdtempSync(join(tmpdir(), 'apcore-decbind-spec-'));
  loader = new BindingLoader();
  registry = new Registry();
});

afterEach(() => {
  rmSync(tmpDir, { recursive: true, force: true });
});

function writeFile(name: string, content: string): string {
  const p = join(tmpDir, name);
  writeFileSync(p, content, 'utf-8');
  return p;
}

/** A target module file exporting a plain function (no schema exports). */
function writeTargetModule(name: string): string {
  return writeFile(
    name,
    'export function typedFunction(inputs) { return { result: inputs }; }\n',
  );
}

/** Build a one-entry binding YAML pointing at a typed function target. */
function bindingYaml(moduleId: string, target: string): string {
  return (
    'bindings:\n' +
    `  - module_id: ${moduleId}\n` +
    `    target: ${JSON.stringify(`${target}:typedFunction`)}\n` +
    '    input_schema:\n' +
    '      type: object\n' +
    '      properties:\n' +
    '        name:\n' +
    '          type: string\n' +
    '    output_schema:\n' +
    '      type: object\n' +
    '      properties:\n' +
    '        result:\n' +
    '          type: string\n'
  );
}

// ===========================================================================
// Contract: BindingLoader.load_bindings
// ===========================================================================

describe("Contract: BindingLoader.load_bindings", () => {
  it("decorator_bindings.load_bindings.error.BINDING_FILE_INVALID: empty file rejected with exact code", async () => {
    const f = writeFile('empty.binding.yaml', '');
    const err = await loader.loadBindings(f, registry).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(BindingFileInvalidError);
    expect((err as BindingFileInvalidError).code).toBe('BINDING_FILE_INVALID');
  });

  it("decorator_bindings.load_bindings.error.BINDING_INVALID_TARGET: target missing ':' separator", async () => {
    const f = writeFile(
      't.binding.yaml',
      'bindings:\n  - module_id: bad.target\n    target: no_colon_separator\n    auto_schema: true\n',
    );
    const err = await loader.loadBindings(f, registry).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(BindingInvalidTargetError);
    expect((err as BindingInvalidTargetError).code).toBe('BINDING_INVALID_TARGET');
  });

  it("decorator_bindings.load_bindings.error.BINDING_MODULE_NOT_FOUND: unimportable module path", async () => {
    const f = writeFile(
      't.binding.yaml',
      'bindings:\n  - module_id: missing.mod\n    target: ${JSON.stringify(`/definitely/not/a/real/module_xyz.mjs:fn`)}\n    auto_schema: true\n',
    );
    const err = await loader.loadBindings(f, registry).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(BindingModuleNotFoundError);
    expect((err as BindingModuleNotFoundError).code).toBe('BINDING_MODULE_NOT_FOUND');
  });

  it("decorator_bindings.load_bindings.error.BINDING_CALLABLE_NOT_FOUND: callable absent from module", async () => {
    const mod = writeTargetModule('callable_mod.mjs');
    const f = writeFile(
      't.binding.yaml',
      `bindings:\n  - module_id: missing.callable\n    target: ${JSON.stringify(`${mod}:noSuchCallable`)}\n    auto_schema: true\n`,
    );
    const err = await loader.loadBindings(f, registry).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(BindingCallableNotFoundError);
    expect((err as BindingCallableNotFoundError).code).toBe('BINDING_CALLABLE_NOT_FOUND');
  });

  it("decorator_bindings.load_bindings.error.BINDING_NOT_CALLABLE: resolved export is not a function", async () => {
    const mod = writeFile('not_callable_mod.mjs', 'export const NOT_CALLABLE = 42;\n');
    const f = writeFile(
      't.binding.yaml',
      `bindings:\n  - module_id: not.callable\n    target: ${JSON.stringify(`${mod}:NOT_CALLABLE`)}\n    auto_schema: true\n`,
    );
    const err = await loader.loadBindings(f, registry).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(BindingNotCallableError);
    expect((err as BindingNotCallableError).code).toBe('BINDING_NOT_CALLABLE');
  });

  it("decorator_bindings.load_bindings.error.BINDING_SCHEMA_MISSING: auto_schema over a target lacking schema exports -> BINDING_SCHEMA_INFERENCE_FAILED", async () => {
    // Python contract code 'BINDING_SCHEMA_MISSING' is stale; the real runtime
    // error is BindingSchemaInferenceFailedError(BINDING_SCHEMA_INFERENCE_FAILED).
    // In TS this requires auto_schema:true AND a target module that exports no
    // inputSchema/outputSchema (a plain function only).
    const mod = writeTargetModule('untyped_mod.mjs');
    const f = writeFile(
      't.binding.yaml',
      `bindings:\n  - module_id: schema.missing\n    target: ${JSON.stringify(`${mod}:typedFunction`)}\n    auto_schema: true\n`,
    );
    const err = await loader.loadBindings(f, registry).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(BindingSchemaInferenceFailedError);
    expect((err as BindingSchemaInferenceFailedError).code).toBe('BINDING_SCHEMA_INFERENCE_FAILED');
  });

  it("decorator_bindings.load_bindings.property.async.false: TS load_bindings is ASYNC — returns a Promise resolving to FunctionModule[]", async () => {
    const mod = writeTargetModule('async_mod.mjs');
    const f = writeFile('ok.binding.yaml', bindingYaml('async.false', mod));
    const promise = loader.loadBindings(f, registry);
    // Divergence from Python (async:false): TS returns a Promise.
    expect(typeof (promise as { then?: unknown }).then).toBe('function');
    const result = await promise;
    expect(Array.isArray(result)).toBe(true);
    expect(result.every((m) => m instanceof FunctionModule)).toBe(true);
  });

  it("decorator_bindings.load_bindings.property.idempotent.false: second load re-registers and raises a duplicate error; state stays consistent", async () => {
    const mod = writeTargetModule('idem_mod.mjs');
    const f = writeFile('dup.binding.yaml', bindingYaml('idem.false', mod));
    const first = await loader.loadBindings(f, registry);
    expect(first).toHaveLength(1);
    expect(registry.has('idem.false')).toBe(true);
    const err = await loader.loadBindings(f, registry).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(Error);
    // Post-state remains consistent: still registered exactly once.
    expect(registry.has('idem.false')).toBe(true);
  });
});

// ===========================================================================
// Contract: BindingLoader.load_binding_dir
// ===========================================================================

describe("Contract: BindingLoader.load_binding_dir", () => {
  it("decorator_bindings.load_binding_dir.error.BINDING_FILE_INVALID: nonexistent directory rejected with exact code", async () => {
    const missing = join(tmpDir, 'does_not_exist');
    const err = await loader.loadBindingDir(missing, registry).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(BindingFileInvalidError);
    expect((err as BindingFileInvalidError).code).toBe('BINDING_FILE_INVALID');
  });

  it("decorator_bindings.load_binding_dir.return.empty_dir_empty_list: empty directory yields empty list", async () => {
    const empty = join(tmpDir, 'empty_dir');
    mkdirSync(empty);
    const result = await loader.loadBindingDir(empty, registry);
    expect(result).toEqual([]);
  });

  it("decorator_bindings.load_binding_dir.side_effect.1.sorted_file_order: files load in sorted order; 'a' before 'b' in returned modules", async () => {
    const scan = join(tmpDir, 'scan');
    mkdirSync(scan);
    const mod = writeFile(
      join('scan', 'dir_mod.mjs'),
      'export function typedFunction(inputs) { return { result: inputs }; }\n',
    );
    writeFile(join('scan', 'a.binding.yaml'), bindingYaml('dir.a', mod));
    writeFile(join('scan', 'b.binding.yaml'), bindingYaml('dir.b', mod));
    const result = await loader.loadBindingDir(scan, registry);
    const ids = result.map((m) => m.moduleId);
    expect(ids).toEqual(['dir.a', 'dir.b']);
    expect(registry.has('dir.a')).toBe(true);
    expect(registry.has('dir.b')).toBe(true);
  });

  it("decorator_bindings.load_binding_dir.property.idempotent.false: re-scanning the same directory re-registers and raises a duplicate error", async () => {
    const scan = join(tmpDir, 'scan2');
    mkdirSync(scan);
    const mod = writeFile(
      join('scan2', 'dir_mod.mjs'),
      'export function typedFunction(inputs) { return { result: inputs }; }\n',
    );
    writeFile(join('scan2', 'x.binding.yaml'), bindingYaml('dir.idem', mod));
    const first = await loader.loadBindingDir(scan, registry);
    expect(first.map((m) => m.moduleId)).toEqual(['dir.idem']);
    const err = await loader.loadBindingDir(scan, registry).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(Error);
    expect(registry.has('dir.idem')).toBe(true);
  });
});

// Reference ModuleError so the import is load-bearing and stays type-checked
// even if every concrete-error assertion narrows to a subclass.
void (ModuleError as unknown);
