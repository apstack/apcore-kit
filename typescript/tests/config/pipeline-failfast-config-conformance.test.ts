/**
 * Kit-home driver for `pipeline_failfast_config.json` (issue #33 §1.2).
 *
 * A `pipeline:` section naming a step that does not exist, or a configurable
 * field outside §5.16.1's four, MUST fail at parse time rather than warn and
 * continue. A step whose declared `requires:` is unmet MUST fail at strategy
 * construction. Every rejection asserts the WIRE CODE, not the class name.
 *
 * The `configure` cases run through Kit's `compilePipelineConfig` (the builder
 * the fixture names); the dependency-graph cases use Core's `ExecutionStrategy`
 * directly, because they are about strategy construction rather than config
 * parsing.
 */

import { describe, expect, it } from "vitest";
import {
  PipelineConfigurationError,
  compilePipelineConfig,
  registerStepType,
  unregisterStepType,
} from "apcore-kit/config";
import {
  ExecutionStrategy,
  PipelineDependencyError,
  type Step,
  type StepResult,
} from "apcore-js";
import { loadFixture } from "./fixtures.js";

interface FailfastCase {
  id: string;
  input: {
    yaml?: { pipeline: Record<string, unknown> };
    strategy?: {
      name: string;
      steps: Array<{ name: string; requires?: string[]; provides?: string[] }>;
    };
  };
  expected: Record<string, unknown>;
}

const fixture = loadFixture<{ test_cases: FailfastCase[] }>("pipeline_failfast_config.json");

function caseById(id: string): FailfastCase {
  const found = fixture.test_cases.find((c) => c.id === id);
  if (!found) throw new Error(`pipeline_failfast_config.json no longer has case '${id}'`);
  return found;
}

function configureOf(tc: FailfastCase): Record<string, Record<string, unknown>> {
  return tc.input.yaml!.pipeline["configure"] as Record<string, Record<string, unknown>>;
}

function makeStep(
  name: string,
  requires?: string[],
  provides?: string[],
): Step {
  return {
    name,
    description: `Conformance stand-in for ${name}`,
    removable: true,
    replaceable: true,
    requires,
    provides,
    execute: async (): Promise<StepResult> => ({ action: "continue" }),
  };
}

function parseError(tc: FailfastCase): unknown {
  try {
    compilePipelineConfig({ configure: configureOf(tc) }, { governed: false });
    return null;
  } catch (error) {
    return error;
  }
}

function expectParseTimeRejection(tc: FailfastCase, error: unknown): void {
  expect(error !== null, `${tc.id}: expected a parse-time rejection`).toBe(tc.expected["raises"]);
  expect(error).toBeInstanceOf(PipelineConfigurationError);
  const fragments = tc.expected["error_message_contains"];
  for (const fragment of Array.isArray(fragments) ? fragments : [fragments]) {
    expect((error as Error).message).toContain(fragment as string);
  }
  expect((error as { code?: string }).code).toBe(tc.expected["error_code"]);
  expect(tc.expected["raised_at"]).toBe("parse_time");
  expect(tc.expected["deferred_to_first_call"]).toBe(false);
}

describe("conformance: pipeline_failfast_config.json", () => {
  it("missing_step_in_configure_raises_configuration_error", () => {
    const tc = caseById("missing_step_in_configure_raises_configuration_error");
    expectParseTimeRejection(tc, parseError(tc));
  });

  it("unmet_requires_raises_pipeline_dependency_error", () => {
    const tc = caseById("unmet_requires_raises_pipeline_dependency_error");
    const def = tc.input.strategy!;
    let error: unknown = null;
    try {
      new ExecutionStrategy(def.name, def.steps.map((s) => makeStep(s.name, s.requires, s.provides)));
    } catch (thrown) {
      error = thrown;
    }
    expect(error).toBeInstanceOf(PipelineDependencyError);
    expect((error as { code?: string }).code).toBe(tc.expected["error_code"]);
    for (const fragment of tc.expected["error_message_contains"] as string[]) {
      expect((error as Error).message).toContain(fragment);
    }
    expect(tc.expected["raised_at"]).toBe("strategy_construction");
  });

  it("satisfied_requires_constructs_successfully", () => {
    const tc = caseById("satisfied_requires_constructs_successfully");
    const def = tc.input.strategy!;
    const strategy = new ExecutionStrategy(
      def.name,
      def.steps.map((s) => makeStep(s.name, s.requires, s.provides)),
    );
    expect(strategy.steps.map((s) => s.name)).toEqual(def.steps.map((s) => s.name));
  });

  it("unknown_configure_field_raises_configuration_error", () => {
    const tc = caseById("unknown_configure_field_raises_configuration_error");
    expectParseTimeRejection(tc, parseError(tc));
  });

  it("configure_must_not_rewrite_a_step_capability_contract", () => {
    const tc = caseById("configure_must_not_rewrite_a_step_capability_contract");
    const error = parseError(tc);
    expectParseTimeRejection(tc, error);
    for (const key of ["requires", "provides"]) {
      expect((error as Error).message).toContain(key);
    }
  });

  it("all_four_configurable_fields_are_accepted", () => {
    const tc = caseById("all_four_configurable_fields_are_accepted");
    const result = compilePipelineConfig(
      { configure: configureOf(tc) },
      { governed: false },
    );
    const want = tc.expected["configured_step_fields"] as Record<string, unknown>;
    const step = result.strategy.steps.find((s) => s.name === want["step_name"])!;
    expect(step).toBeDefined();
    expect(step.matchModules).toEqual(want["match_modules"]);
    expect(step.ignoreErrors).toBe(want["ignore_errors"]);
    expect(step.pure).toBe(want["pure"]);
    expect(step.timeoutMs).toBe(want["timeout_ms"]);
    for (const built of result.strategy.steps) {
      expect(typeof built.execute).toBe("function");
    }
  });

  it("unknown_key_on_a_steps_entry_raises_configuration_error", () => {
    const tc = caseById("unknown_key_on_a_steps_entry_raises_configuration_error");
    const steps = tc.input.yaml!.pipeline["steps"] as Array<Record<string, unknown>>;
    const typeName = steps[0]!["type"] as string;
    unregisterStepType(typeName);
    registerStepType(typeName, () => makeStep(typeName));
    let error: unknown = null;
    try {
      compilePipelineConfig({ steps }, { governed: false });
    } catch (thrown) {
      error = thrown;
    } finally {
      unregisterStepType(typeName);
    }
    expectParseTimeRejection(tc, error);
  });
});
