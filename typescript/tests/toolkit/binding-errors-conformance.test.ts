/**
 * Cross-language conformance driver for `binding_errors.json`
 * (protocol-spec §5.12.8 — byte-identical binding error messages).
 *
 * Kit's toolkit owns `BINDING_FILE_INVALID`, `BINDING_INVALID_TARGET` and
 * `BINDING_MODULE_NOT_FOUND`, so those are constructed from `apcore-kit/toolkit`
 * itself. Two codes are not expressible through the toolkit classes shipped
 * today: `BindingSchemaModeConflictError` accepts only `(moduleId, reason)` and
 * `BindingSchemaInferenceFailedError` is not exported. Those are driven through
 * the Core re-export `apcore-kit/core/full`, and the toolkit gap is recorded in
 * an `it.todo` below rather than hidden by a test-local message string.
 */

import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

import {
  BindingFileInvalidError,
  BindingInvalidTargetError,
  BindingModuleNotFoundError,
} from '../../src/toolkit/errors.js';
import {
  BindingSchemaInferenceFailedError,
  BindingSchemaModeConflictError,
} from 'apcore-kit/core/full';

const FIXTURE_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  '..',
  '..',
  '..',
  'conformance',
  'toolkit',
  'fixtures',
  'binding_errors.json',
);

interface BindingErrorCase {
  readonly id: string;
  readonly error_code: string;
  readonly input: Record<string, string | string[]>;
  readonly expected_message?: string;
  readonly expected_message_contains?: readonly string[];
}

const fixture = JSON.parse(readFileSync(FIXTURE_PATH, 'utf8')) as {
  test_cases: readonly BindingErrorCase[];
};

function messageFor(testCase: BindingErrorCase): string | null {
  const input = testCase.input;
  switch (testCase.error_code) {
    case 'BINDING_FILE_INVALID':
      return new BindingFileInvalidError(
        input['file_path'] as string,
        input['reason'] as string,
      ).message;
    case 'BINDING_SCHEMA_MODE_CONFLICT':
      return new BindingSchemaModeConflictError(
        input['module_id'] as string,
        input['modes_listed'] as string[],
        input['file_path'] as string,
      ).message;
    case 'BINDING_SCHEMA_INFERENCE_FAILED':
      return new BindingSchemaInferenceFailedError(
        input['target'] as string,
        input['module_id'] as string,
        input['file_path'] as string,
      ).message;
    case 'BINDING_INVALID_TARGET':
      return new BindingInvalidTargetError(input['target'] as string).message;
    case 'BINDING_MODULE_NOT_FOUND':
      return new BindingModuleNotFoundError(input['module_path'] as string).message;
    case 'PIPELINE_HANDLER_NOT_SUPPORTED':
      // Rust-only code (both apcore-python and the Core TypeScript driver skip
      // this case for the same reason).
      return null;
    default:
      throw new Error(`binding_errors.json has an unknown code '${testCase.error_code}'`);
  }
}

describe('Conformance: binding_errors.json', () => {
  it.each(fixture.test_cases)('$id', (testCase) => {
    const message = messageFor(testCase);
    if (message === null) return;

    if (testCase.expected_message !== undefined) {
      expect(message).toBe(testCase.expected_message);
    }
    for (const substring of testCase.expected_message_contains ?? []) {
      expect(message).toContain(substring);
    }
  });

  it.todo(
    'apcore-kit/toolkit owns protocol-identical BINDING_SCHEMA_MODE_CONFLICT ' +
      '(moduleId + modesListed + filePath) and BINDING_SCHEMA_INFERENCE_FAILED classes; ' +
      'today the former has a reduced constructor and the latter is absent',
  );

  it('drives every case the canonical fixture defines', () => {
    expect(fixture.test_cases.map((testCase) => testCase.id).sort()).toEqual([
      'binding_file_invalid_missing_bindings_key',
      'binding_invalid_target_missing_colon',
      'binding_module_not_found',
      'binding_schema_inference_failed_python',
      'binding_schema_mode_conflict',
      'pipeline_handler_not_supported_rust',
    ]);
  });
});
