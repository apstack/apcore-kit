/**
 * Public typed `mcp.pipeline` configuration compiler (0.3-layer-architecture.md §4.2.3).
 *
 * Enforces the canonical cross-SDK convergence rules pinned by
 * `conformance/config/mcp_pipeline_convergence.json`.
 */

import {
  buildInternalStrategy,
  buildMinimalStrategy,
  buildPerformanceStrategy,
  buildStandardStrategy,
  buildTestingStrategy,
  ExecutionStrategy,
  gateWeakeningError,
  gateWeakeningFields,
  governanceGateOf,
  MiddlewareManager,
  Registry,
  type StandardStrategyDeps,
  type Step,
} from "apcore-js";
import { PipelineConfigurationError, StrategyNotFoundError } from "./errors.js";
import { compileExecutorSettings } from "./executor-settings.js";
import { ConfiguredStep, normalizeStepDefinition, resolveConfigurableStepField, validatePipelineLimits, type PipelineStrategyDeps } from "./pipeline-steps.js";
import { findStepType, type StepFactory } from "./step-type-registry.js";

export const PROTECTED_PEP_STEPS: ReadonlySet<string> = new Set([
  "context_creation",
  "call_chain_guard",
  "module_lookup",
  "acl_check",
  "input_validation",
  "approval_gate",
  "execute",
  "output_validation",
]);

const BUILTIN_STRATEGIES: Record<string, (deps: StandardStrategyDeps) => ExecutionStrategy> = {
  standard: (deps) => buildStandardStrategy(deps),
  internal: (deps) => buildInternalStrategy(deps),
  testing: (deps) => buildTestingStrategy(deps),
  performance: (deps) => buildPerformanceStrategy(deps),
  minimal: (deps) => buildMinimalStrategy(deps),
};

export interface PipelineConfigInput {
  strategy?: string;
  remove?: string[];
  replace?: Array<{ target: string; type: string; config?: Record<string, unknown> }>;
  insert?: Array<{
    type: string;
    config?: Record<string, unknown>;
    before?: string;
    after?: string;
  }>;
  steps?: Array<Record<string, unknown>>;
  configure?: Record<string, Record<string, unknown>>;
}

export interface PipelineCompileOptions {
  governed?: boolean;
  prebuiltExecutorPresent?: boolean;
  stepFactories?: Readonly<Record<string, StepFactory>>;
  strategyDeps?: Partial<PipelineStrategyDeps>;
}

export interface PipelineCompileResult {
  readonly strategy: ExecutionStrategy;
  readonly warnings: readonly string[];
  readonly prebuiltPrecedence: boolean;
}

function instantiateCustomStep(
  entry: Record<string, unknown>,
  extraFactories?: Readonly<Record<string, StepFactory>>,
  index = 0,
): Step {
  const definition = normalizeStepDefinition(entry, index);
  const stepType = definition.type;
  if (typeof stepType !== "string" || !stepType) {
    throw new PipelineConfigurationError("Custom pipeline step entry requires a non-empty string 'type'");
  }
  const factory = (extraFactories && Object.hasOwn(extraFactories, stepType) ? extraFactories[stepType] : undefined) ?? findStepType(stepType);
  if (!factory) {
    throw new PipelineConfigurationError(`Unknown custom pipeline step type: '${stepType}'`);
  }
  const cfg =
    entry.config && typeof entry.config === "object" && !Array.isArray(entry.config)
      ? (entry.config as Record<string, unknown>)
      : {};
  return new ConfiguredStep(factory({ ...cfg }), definition);
}

export function compilePipelineConfig(
  pipelineConfig: PipelineConfigInput | null | undefined,
  options: PipelineCompileOptions = {},
): PipelineCompileResult {
  const governed = options.governed ?? true;
  const prebuiltPrecedence = options.prebuiltExecutorPresent ?? false;
  const config = options.strategyDeps?.config ?? null;
  const deps: StandardStrategyDeps = {
    registry: options.strategyDeps?.registry ?? new Registry(),
    settings: options.strategyDeps?.settings ?? (config === null ? null : compileExecutorSettings(config)),
    acl: options.strategyDeps?.acl ?? null,
    approvalHandler: options.strategyDeps?.approvalHandler ?? null,
    middlewareManager: options.strategyDeps?.middlewareManager ?? new MiddlewareManager(),
    ...(options.strategyDeps?.policy !== undefined
      ? { policy: options.strategyDeps.policy }
      : {}),
  };

  if (pipelineConfig === null || pipelineConfig === undefined) {
    return Object.freeze({
      strategy: buildStandardStrategy(deps),
      warnings: Object.freeze([]),
      prebuiltPrecedence,
    });
  }
  if (typeof pipelineConfig !== "object" || Array.isArray(pipelineConfig)) {
    throw new PipelineConfigurationError("pipeline configuration must be an object");
  }

  const strategyName = pipelineConfig.strategy ?? "standard";
  if (typeof strategyName !== "string" || !strategyName) {
    throw new PipelineConfigurationError("pipeline.strategy must be a non-empty string");
  }
  const builder = Object.hasOwn(BUILTIN_STRATEGIES, strategyName) ? BUILTIN_STRATEGIES[strategyName] : undefined;
  if (!builder) {
    throw new StrategyNotFoundError(strategyName, Object.keys(BUILTIN_STRATEGIES).sort());
  }

  let strategy = builder(deps);

  if (governed) {
    const present = new Set(strategy.steps.map((s) => s.name));
    const missing = [...PROTECTED_PEP_STEPS].filter((s) => !present.has(s)).sort();
    if (missing.length > 0) {
      throw new PipelineConfigurationError(
        `Strategy '${strategyName}' cannot be used in Governed Assembly Mode: missing required PEP steps [${missing.join(", ")}]`,
      );
    }
  }

  if (pipelineConfig.remove !== undefined) {
    if (!Array.isArray(pipelineConfig.remove) || !pipelineConfig.remove.every((s) => typeof s === "string")) {
      throw new PipelineConfigurationError("pipeline.remove must be an array of step name strings");
    }
    for (const stepName of pipelineConfig.remove) {
      if (governed && PROTECTED_PEP_STEPS.has(stepName)) {
        throw new PipelineConfigurationError(
          `Cannot remove protected PEP step '${stepName}' in Governed Assembly Mode`,
        );
      }
      strategy.remove(stepName);
    }
  }

  if (pipelineConfig.replace !== undefined) {
    if (!Array.isArray(pipelineConfig.replace)) {
      throw new PipelineConfigurationError("pipeline.replace must be an array of step definitions");
    }
    for (const entry of pipelineConfig.replace) {
      if (!entry || typeof entry !== "object" || typeof entry.target !== "string") {
        throw new PipelineConfigurationError("Each pipeline.replace entry requires a string 'target'");
      }
      if (governed && PROTECTED_PEP_STEPS.has(entry.target)) {
        throw new PipelineConfigurationError(
          `Cannot replace protected PEP step '${entry.target}' in Governed Assembly Mode`,
        );
      }
      const { target, ...definition } = entry;
      const stepObj = instantiateCustomStep(definition, options.stepFactories);
      strategy.replace(target, stepObj);
    }
  }

  const rawRecord = pipelineConfig as unknown as Record<string, unknown>;
  const entries = [...(Array.isArray(pipelineConfig.steps) ? pipelineConfig.steps : []),
    ...(Array.isArray(pipelineConfig.insert) ? pipelineConfig.insert : [])];
  const validEntries = entries.filter((entry) => entry && typeof entry === "object" && !Array.isArray(entry));
  validatePipelineLimits(pipelineConfig, validEntries.map(normalizeStepDefinition), config);
  for (const sectionKey of ["insert", "steps"] as const) {
    const rawList = rawRecord[sectionKey];
    if (rawList === undefined) continue;
    if (!Array.isArray(rawList)) {
      throw new PipelineConfigurationError(`pipeline.${sectionKey} must be an array of step definitions`);
    }
    for (const [index, entry] of rawList.entries()) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        throw new PipelineConfigurationError(`Each pipeline.${sectionKey} entry must be an object`);
      }
      const entryObj = entry as Record<string, unknown>;
      if (sectionKey === "steps") {
        const hasBefore = entryObj.before !== undefined;
        const hasAfter = entryObj.after !== undefined;
        if (hasBefore === hasAfter) {
          throw new PipelineConfigurationError(
            "pipeline.steps entry must specify exactly one of 'before' or 'after'",
          );
        }
      } else if (entryObj.before !== undefined && entryObj.after !== undefined) {
        throw new PipelineConfigurationError("pipeline.insert entry cannot specify both 'before' and 'after'");
      }
      const stepObj = instantiateCustomStep(entryObj, options.stepFactories, index);
      if (entryObj.before !== undefined) {
        strategy.insertBefore(String(entryObj.before), stepObj);
      } else if (entryObj.after !== undefined) {
        strategy.insertAfter(String(entryObj.after), stepObj);
      } else if (strategy.steps.length > 0) {
        strategy.insertAfter(strategy.steps[strategy.steps.length - 1]!.name, stepObj);
      } else {
        strategy = new ExecutionStrategy(strategy.name, [stepObj]);
      }
    }
  }

  if (rawRecord.configure !== undefined) {
    const cfgMap = rawRecord.configure;
    if (!cfgMap || typeof cfgMap !== "object" || Array.isArray(cfgMap)) {
      throw new PipelineConfigurationError("pipeline.configure must be an object map keyed by step name");
    }
    const stepByName = new Map(strategy.steps.map((s) => [s.name, s]));
    for (const [stepName, fields] of Object.entries(cfgMap as Record<string, unknown>)) {
      const stepObj = stepByName.get(stepName);
      if (!stepObj) {
        throw new PipelineConfigurationError(
          `pipeline.configure references unknown step '${stepName}' not present in strategy '${strategyName}'`,
        );
      }
      if (!fields || typeof fields !== "object" || Array.isArray(fields)) {
        throw new PipelineConfigurationError(`pipeline.configure['${stepName}'] must be an object`);
      }
      const fieldObj = fields as Record<string, unknown>;
      const unknownFields = Object.keys(fieldObj)
        .filter((k) => resolveConfigurableStepField(k) === undefined)
        .sort();
      if (unknownFields.length > 0) {
        throw new PipelineConfigurationError(
          `Unknown configurable field(s) for step '${stepName}': ${unknownFields.join(", ")}`,
        );
      }
      const requested = Object.fromEntries(
        Object.entries(fieldObj).map(([key, value]) => [resolveConfigurableStepField(key)!, value]),
      );
      const gate = governanceGateOf(stepObj);
      if (gate !== null) {
        const weakening = gateWeakeningFields(requested, gate);
        if (weakening.length > 0) throw gateWeakeningError(stepName, weakening);
      }
      if (governed && PROTECTED_PEP_STEPS.has(stepName)
        && (requested.ignoreErrors === true || requested.matchModules != null)) {
        throw new PipelineConfigurationError(
          `Cannot weaken protected PEP step '${stepName}' in Governed Assembly Mode`,
        );
      }
      Object.assign(stepObj, requested);
    }
  }

  const warnings: string[] = [];
  if (prebuiltPrecedence && Object.keys(pipelineConfig).length > 0) {
    warnings.push(
      "Prebuilt Executor takes precedence over declarative mcp.pipeline configuration; " +
        "pipeline configuration was validated fail-fast but will not replace the injected Executor.",
    );
  }

  return Object.freeze({
    strategy,
    warnings: Object.freeze(warnings),
    prebuiltPrecedence,
  });
}

export function buildStrategyFromConfig(
  pipelineConfig: PipelineConfigInput | null | undefined,
  options: Omit<PipelineCompileOptions, "prebuiltExecutorPresent"> = {},
): ExecutionStrategy {
  return compilePipelineConfig(pipelineConfig, options).strategy;
}
