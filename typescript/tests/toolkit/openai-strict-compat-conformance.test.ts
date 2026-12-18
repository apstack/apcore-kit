/**
 * Cross-SDK conformance driver for `openai_strict_compat.json`.
 *
 * The fixture moved from Core's conformance corpus to the Kit toolkit corpus so
 * the shared, zero-MCP `openai_strict` detector is exercised from its new home.
 * The driver contract is explicit: call the detector directly, compare the
 * returned feature list for exact equality INCLUDING ORDER, and prove the
 * detector never rewrites the input schema.
 */

import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

import { detectOpenAiStrictIncompatibilities } from '../../src/toolkit/openai-strict.js';

const FIXTURE_PATH = join(
  dirname(fileURLToPath(import.meta.url)),
  '..',
  '..',
  '..',
  'conformance',
  'toolkit',
  'fixtures',
  'openai_strict_compat.json',
);

interface Case {
  readonly id: string;
  readonly description?: string;
  readonly schema: Record<string, unknown> | boolean;
  readonly expected_features: readonly string[];
}

const fixture = JSON.parse(readFileSync(FIXTURE_PATH, 'utf8')) as {
  test_cases: readonly Case[];
  keyword_set_source: { url: string; verified: string };
};

describe('Conformance: openai_strict_compat.json', () => {
  it.each(fixture.test_cases)('$id', (testCase) => {
    const schema = structuredClone(testCase.schema) as Record<string, unknown>;
    const before = structuredClone(testCase.schema);

    const detected = detectOpenAiStrictIncompatibilities(schema);

    expect(detected, testCase.description ?? testCase.id).toEqual([...testCase.expected_features]);
    // Byte-identical output is the point of the fixture; an accidental set
    // would hide ordering drift.
    expect(detected).toEqual([...detected].sort());
    expect(new Set(detected).size).toBe(detected.length);
    // The detector reports; it must never rewrite (in particular it must not
    // downgrade an author-written oneOf to anyOf).
    expect(schema).toEqual(before);
  });

  it('records the keyword-set provenance the fixture was pinned to', () => {
    expect(fixture.keyword_set_source.url).toContain('structured-outputs');
    expect(fixture.keyword_set_source.verified).toBeTruthy();
  });

  it('drives every case the canonical fixture defines', () => {
    const ids = fixture.test_cases.map((testCase) => testCase.id);
    expect(new Set(ids).size).toBe(ids.length);
    expect(ids.length).toBeGreaterThan(0);
  });
});
