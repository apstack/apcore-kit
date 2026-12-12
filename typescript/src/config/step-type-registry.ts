import type { Step } from 'apcore-js';
import { PipelineConfigurationError } from './errors.js';

export type StepFactory = (config: Record<string, unknown>) => Step;

const factories = new Map<string, StepFactory>();

export function registerStepType(name: string, factory: StepFactory): void {
  if (typeof name !== 'string' || !name || /\s/.test(name)) {
    throw new PipelineConfigurationError(`Invalid step type name: '${name}'`);
  }
  if (factories.has(name)) {
    throw new PipelineConfigurationError(`Step type '${name}' is already registered`);
  }
  factories.set(name, factory);
}

export function unregisterStepType(name: string): boolean {
  return factories.delete(name);
}

export function registeredStepTypes(): readonly string[] {
  return Object.freeze([...factories.keys()].sort());
}

export function findStepType(name: string): StepFactory | undefined {
  return factories.get(name);
}
