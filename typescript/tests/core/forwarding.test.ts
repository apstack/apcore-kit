// `apcore-kit/core` re-exports `apcore-js`; it must not fork Core's classes,
// schema symbols, or process-wide registries.
import { describe, expect, it } from 'vitest';

import * as kitCore from 'apcore-kit/core';
import * as kitContextKeys from 'apcore-kit/core/context-keys';
import * as kitPerception from 'apcore-kit/core/perception';
import * as upstreamCore from 'apcore-js/core';
import * as upstreamContextKeys from 'apcore-js/context-keys';
import * as upstreamPerception from 'apcore-js/perception';

const entries = [
  ['core', kitCore, upstreamCore],
  ['core/context-keys', kitContextKeys, upstreamContextKeys],
  ['core/perception', kitPerception, upstreamPerception],
] as const;

describe('core re-export', () => {
  it.each(entries)('mirrors %s', (_name, kit, upstream) => {
    expect(Object.keys(kit).sort()).toEqual(Object.keys(upstream).sort());
    for (const name of Object.keys(upstream)) {
      expect((kit as Record<string, unknown>)[name], name).toBe(
        (upstream as Record<string, unknown>)[name],
      );
    }
  });
});
