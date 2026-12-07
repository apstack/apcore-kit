// `apcore-kit/core` re-exports `apcore-js`; it must not fork Core's classes,
// schema symbols, or process-wide registries.
import { describe, expect, it } from 'vitest';

import * as kitCore from 'apcore-kit/core';
import * as kitCompiler from 'apcore-kit/core/compiler';
import * as kitConfig from 'apcore-kit/core/config';
import * as kitContextKeys from 'apcore-kit/core/context-keys';
import * as kitDiscovery from 'apcore-kit/core/discovery';
import * as kitEvents from 'apcore-kit/core/events';
import * as kitFull from 'apcore-kit/core/full';
import * as kitObservability from 'apcore-kit/core/observability';
import * as kitSysModules from 'apcore-kit/core/sys-modules';
import * as upstreamCompiler from 'apcore-js/compiler';
import * as upstreamConfig from 'apcore-js/config';
import * as upstreamCore from 'apcore-js/core';
import * as upstreamContextKeys from 'apcore-js/context-keys';
import * as upstreamDiscovery from 'apcore-js/discovery';
import * as upstreamEvents from 'apcore-js/events';
import * as upstreamFull from 'apcore-js/full';
import * as upstreamObservability from 'apcore-js/observability';
import * as upstreamSysModules from 'apcore-js/sys-modules';

const entries = [
  ['core', kitCore, upstreamCore],
  ['core/full', kitFull, upstreamFull],
  ['core/config', kitConfig, upstreamConfig],
  ['core/discovery', kitDiscovery, upstreamDiscovery],
  ['core/sys-modules', kitSysModules, upstreamSysModules],
  ['core/events', kitEvents, upstreamEvents],
  ['core/observability', kitObservability, upstreamObservability],
  ['core/compiler', kitCompiler, upstreamCompiler],
  ['core/context-keys', kitContextKeys, upstreamContextKeys],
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
