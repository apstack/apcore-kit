import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { mkdtempSync, writeFileSync, mkdirSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { Type } from '@sinclair/typebox';
import { BindingLoader } from 'apcore-kit/toolkit';
import { AllowAllAuthorizer, InMemoryAuditSink, Registry } from 'apcore-js';
import { Executor } from 'apcore-js';
import { FunctionModule } from 'apcore-js';
import { Context, createIdentity } from 'apcore-js';
import type { ObservationEvent } from 'apcore-js';
import { MetricsCollector, MetricsObserver } from 'apcore-kit/ops';

let tmpDir: string;
let registry: Registry;
let loader: BindingLoader;

beforeEach(() => {
  tmpDir = mkdtempSync(join(tmpdir(), 'binding-executor-test-'));
  registry = new Registry();
  loader = new BindingLoader();
});

afterEach(() => {
  rmSync(tmpDir, { recursive: true, force: true });
});

function writeTempModule(filename: string, content: string): string {
  const filePath = join(tmpDir, filename);
  writeFileSync(filePath, `${content}\nexport const inputSchema = {type:'object'};\nexport const outputSchema = {type:'object'};\n`, 'utf-8');
  return filePath;
}

function writeTempYaml(filename: string, content: string): string {
  const filePath = join(tmpDir, filename);
  writeFileSync(filePath, content, 'utf-8');
  return filePath;
}

describe('Binding + Registry + Executor', () => {
  it('loads binding and executes through executor', async () => {
    const modPath = writeTempModule(
      'greet.mjs',
      'export function greet(inputs) { return { greeting: "Hello, " + inputs.name }; }\n',
    );
    const yamlPath = writeTempYaml(
      'greet.binding.yaml',
      `bindings:\n  - module_id: "test.greet"\n    target: ${JSON.stringify(`${modPath}:greet`)}\n    description: "Greet module"\n`,
    );

    await loader.loadBindings(yamlPath, registry);
    expect(registry.has('test.greet')).toBe(true);

    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const result = await executor.call('test.greet', { name: 'World' });
    expect(result['greeting']).toBe('Hello, World');
  });

  it('binding with inline schemas validates inputs', async () => {
    const modPath = writeTempModule(
      'validated.mjs',
      'export function handle(inputs) { return { result: inputs.name }; }\n',
    );
    const yamlPath = writeTempYaml(
      'validated.binding.yaml',
      `bindings:\n  - module_id: "test.validated"\n    target: ${JSON.stringify(`${modPath}:handle`)}\n    input_schema:\n      type: object\n      properties:\n        name:\n          type: string\n      required:\n        - name\n    output_schema:\n      type: object\n`,
    );

    await loader.loadBindings(yamlPath, registry);
    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });

    // Valid input succeeds
    const result = await executor.call('test.validated', { name: 'Alice' });
    expect(result['result']).toBe('Alice');

    // Invalid input fails (number instead of string)
    await expect(executor.call('test.validated', { name: 123 })).rejects.toThrow();
  });

  it('loads multiple bindings from directory and executes all', async () => {
    const modPath = writeTempModule(
      'multi.mjs',
      'export function alpha() { return { id: "alpha" }; }\nexport function beta() { return { id: "beta" }; }\n',
    );

    writeTempYaml(
      'alpha.binding.yaml',
      `bindings:\n  - module_id: "dir.alpha"\n    target: ${JSON.stringify(`${modPath}:alpha`)}\n`,
    );
    writeTempYaml(
      'beta.binding.yaml',
      `bindings:\n  - module_id: "dir.beta"\n    target: ${JSON.stringify(`${modPath}:beta`)}\n`,
    );

    await loader.loadBindingDir(tmpDir, registry);
    expect(registry.has('dir.alpha')).toBe(true);
    expect(registry.has('dir.beta')).toBe(true);

    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });

    const r1 = await executor.call('dir.alpha', {});
    expect(r1['id']).toBe('alpha');

    const r2 = await executor.call('dir.beta', {});
    expect(r2['id']).toBe('beta');
  });

  it('binding module emits Core completion and Kit metrics', async () => {
    const modPath = writeTempModule(
      'traced.mjs',
      'export function handler(inputs) { return { ok: true }; }\n',
    );
    const yamlPath = writeTempYaml(
      'traced.binding.yaml',
      `bindings:\n  - module_id: "test.traced"\n    target: ${JSON.stringify(`${modPath}:handler`)}\n`,
    );

    await loader.loadBindings(yamlPath, registry);

    const events: ObservationEvent[] = [];
    const metrics = new MetricsCollector();
    const executor = new Executor({
      registry,
      authorizer: new AllowAllAuthorizer(),
      auditSink: new InMemoryAuditSink(),
      outcomeObservers: [new MetricsObserver(metrics)],
    });

    executor.addObserver(event => events.push(event));
    const result = await executor.call('test.traced', {});
    expect(result['ok']).toBe(true);

    expect(events.filter(event => event.eventType === 'executor.call_completed')).toMatchObject([
      { moduleId: 'test.traced' },
    ]);
    expect(metrics.getCallCounts('test.traced')).toEqual({ total: 1, errors: 0 });
  });

  it('binding module receives context with identity', async () => {
    const modPath = writeTempModule(
      'ctx_aware.mjs',
      'export function handle(inputs, context) { return { callerId: context?.callerId ?? "none", hasIdentity: context?.identity != null }; }\n',
    );
    const yamlPath = writeTempYaml(
      'ctx.binding.yaml',
      `bindings:\n  - module_id: "test.ctx"\n    target: ${JSON.stringify(`${modPath}:handle`)}\n`,
    );

    await loader.loadBindings(yamlPath, registry);

    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });
    const identity = createIdentity('user123', 'user', ['admin']);
    // Issue #66: executor is NOT a Context.create() parameter. The Executor
    // auto-binds itself on the first call().
    const ctx = Context.create(identity);
    expect(ctx.executor).toBeNull();

    const result = await executor.call('test.ctx', {}, ctx);
    expect(result['hasIdentity']).toBe(true);
    // After the call returns, the Context's *original* instance still has
    // executor === null (Context is immutable); the bound copy lived inside
    // the pipeline. This is the expected v0.22.0 behavior.
    expect(ctx.executor).toBeNull();
  });

  it('mixed bindings and FunctionModule in same registry', async () => {
    // Register FunctionModule directly
    registry.register('direct.add', new FunctionModule({
      execute: (inputs) => ({ sum: (inputs['a'] as number) + (inputs['b'] as number) }),
      moduleId: 'direct.add',
      inputSchema: Type.Object({ a: Type.Number(), b: Type.Number() }),
      outputSchema: Type.Object({ sum: Type.Number() }),
      description: 'Direct add',
    }));

    // Load binding
    const modPath = writeTempModule(
      'multiply.mjs',
      'export function multiply(inputs) { return { product: inputs.a * inputs.b }; }\n',
    );
    const yamlPath = writeTempYaml(
      'multiply.binding.yaml',
      `bindings:\n  - module_id: "binding.multiply"\n    target: ${JSON.stringify(`${modPath}:multiply`)}\n`,
    );
    await loader.loadBindings(yamlPath, registry);

    expect(registry.has('direct.add')).toBe(true);
    expect(registry.has('binding.multiply')).toBe(true);

    const executor = new Executor({ registry, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink() });

    const addResult = await executor.call('direct.add', { a: 5, b: 3 });
    expect(addResult['sum']).toBe(8);

    const mulResult = await executor.call('binding.multiply', { a: 5, b: 3 });
    expect(mulResult['product']).toBe(15);
  });
});
