import { describe, it, expect } from 'vitest';
import { Type } from '@sinclair/typebox';
import { Executor, FunctionModule, Registry } from 'apcore-js';
import { ContextLogger, ObsLoggingMiddleware } from 'apcore-kit/ops';

describe('Logging integration', () => {
  it('ObsLoggingMiddleware captures inputs and outputs', async () => {
    const registry = new Registry();
    const testModule = new FunctionModule({
      execute: (inputs) => ({ output_value: `processed_${inputs['input_value']}` }),
      moduleId: 'test.logging',
      inputSchema: Type.Object({ input_value: Type.String() }),
      outputSchema: Type.Object({ output_value: Type.String() }),
      description: 'Logging test',
    });
    registry.register('test.logging', testModule);

    const logLines: string[] = [];
    const captureOutput = {
      write(s: string): void {
        logLines.push(s);
      },
    };
    const logger = new ContextLogger({ name: 'test', output: captureOutput });

    const executor = new Executor({
      registry,
      middlewares: [new ObsLoggingMiddleware({ logger, logInputs: true, logOutputs: true })],
    });

    await executor.call('test.logging', { input_value: 'test_input' });

    // Verify 'Module call started' includes module_id and inputs
    const startedLog = logLines.find((line) => line.includes('Module call started'));
    expect(startedLog).toBeDefined();
    const startedData = JSON.parse(startedLog!);
    expect(startedData.message).toBe('Module call started');
    expect(startedData.extra.module_id).toBe('test.logging');
    expect(startedData.extra.inputs).toEqual({ input_value: 'test_input' });

    // Verify 'Module call completed' includes duration_ms and output
    const completedLog = logLines.find((line) => line.includes('Module call completed'));
    expect(completedLog).toBeDefined();
    const completedData = JSON.parse(completedLog!);
    expect(completedData.message).toBe('Module call completed');
    expect(completedData.extra.module_id).toBe('test.logging');
    expect(completedData.extra.output).toEqual({ output_value: 'processed_test_input' });
    expect(typeof completedData.extra.duration_ms).toBe('number');
    expect(completedData.extra.duration_ms).toBeGreaterThanOrEqual(0);
  });

  it('Context logger redacts _secret_ fields', async () => {
    const registry = new Registry();
    const testModule = new FunctionModule({
      execute: (_inputs) => ({ result: 'done' }),
      moduleId: 'test.redact',
      inputSchema: Type.Object({
        _secret_key: Type.String(),
        normal_field: Type.String(),
      }),
      outputSchema: Type.Object({ result: Type.String() }),
      description: 'Redaction test',
    });
    registry.register('test.redact', testModule);

    const logLines: string[] = [];
    const captureOutput = {
      write(s: string): void {
        logLines.push(s);
      },
    };
    const logger = new ContextLogger({
      name: 'test',
      output: captureOutput,
      redactSensitive: true,
    });

    const executor = new Executor({
      registry,
      middlewares: [new ObsLoggingMiddleware({ logger, logInputs: true })],
    });

    await executor.call('test.redact', {
      _secret_key: 'super_secret_value',
      normal_field: 'normal_value',
    });

    const startedLog = logLines.find((line) => line.includes('Module call started'));
    expect(startedLog).toBeDefined();
    const logData = JSON.parse(startedLog!);
    expect(logData.extra.inputs.normal_field).toBe('normal_value');
    expect(logData.extra.inputs._secret_key).toBe('***REDACTED***');
  });

});
