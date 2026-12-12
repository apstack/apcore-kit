/** Drive governed pipeline compilation from a loaded Kit Config. */

import fs from 'node:fs';

import { describe, it, expect } from 'vitest';

import type { PipelineContext, Step, StepResult } from 'apcore-js';
import {
  Config,
  compilePipelineConfig,
  registerStepType,
  unregisterStepType,
  type PipelineConfigInput,
} from 'apcore-kit/config';
import { fixturePath } from "./fixtures.js";

interface WiringCase {
  readonly id: string;
  readonly description: string;
  readonly input: {
    readonly register_step_type?: string;
    readonly config: Record<string, unknown>;
  };
  readonly expected: { readonly steps: readonly string[] } |
    { readonly error_code: string; readonly step: string };
}

interface Fixture {
  readonly description: string;
  readonly test_cases: readonly WiringCase[];
}

const fixture: Fixture = JSON.parse(
  fs.readFileSync(fixturePath("pipeline_section_wiring.json"), "utf-8"),
);

function probeStep(name: string): Step {
  return {
    name,
    description: 'No-op step registered for the pipeline_section_wiring fixture.',
    async execute(_ctx: PipelineContext): Promise<StepResult> {
      return { action: 'continue' };
    },
  } as unknown as Step;
}

describe('pipeline_section_wiring.json', () => {
  for (const testCase of fixture.test_cases) {
    it(testCase.id, () => {
      const typeName = testCase.input.register_step_type;
      if (typeName !== undefined) {
        registerStepType(typeName, () => probeStep(typeName));
      }
      try {
        const config = new Config({ ...testCase.input.config });
        const build = () => compilePipelineConfig(config.get('pipeline', null) as PipelineConfigInput | null, {
          governed: true,
        }).strategy;
        const expected = testCase.expected;
        if ('error_code' in expected) {
          expect(build).toThrow(expect.objectContaining({
            code: expected.error_code,
            message: expect.stringContaining(expected.step),
          }));
        } else {
          expect(build().steps.map((step) => step.name)).toEqual(expected.steps);
        }
      } finally {
        if (typeName !== undefined) unregisterStepType(typeName);
      }
    });
  }
});
