/**
 * Tests for Kit 0.3 Config handling of documented keys and retired pipeline/middleware keys.
 */

import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Config } from '../../src/config/config.js';
import { createApp } from '../../src/app/index.js';

const MINIMAL_YAML = 'version: "1.0.0"\nproject:\n  name: inert-keys-test\n';

describe('Kit 0.3 configuration key handling', () => {
  let tmpDir: string;

  beforeEach(() => {
    tmpDir = mkdtempSync(join(tmpdir(), 'apcore-inert-keys-'));
  });

  afterEach(() => {
    rmSync(tmpDir, { recursive: true, force: true });
  });

  it('parses and retains documented configuration keys in legacy mode', () => {
    const file = join(tmpDir, 'apcore.yaml');
    writeFileSync(
      file,
      `${MINIMAL_YAML}acl:\n  default_effect: "allow"\nlogging:\n  level: "info"\n  format: "json"\nobservability:\n  tracing:\n    enabled: true\n    sampling_rate: 0.1\n    exporter: "stdout"\nextensions:\n  auto_discover: false\n`,
      'utf-8',
    );
    const config = Config.load(file);
    expect(config.get('acl.default_effect')).toBe('allow');
    expect(config.get('logging.level')).toBe('info');
    expect(config.get('observability.tracing.enabled')).toBe(true);
    expect(config.get('extensions.auto_discover')).toBe(false);
  });

  it('parses and retains documented keys in namespace mode under _config.strict', () => {
    const file = join(tmpDir, 'apcore.yaml');
    writeFileSync(
      file,
      `apcore:\n  version: "1.0.0"\n  project:\n    name: inert-keys-test\n  extensions:\n    auto_discover: false\n_config:\n  strict: true\n`,
      'utf-8',
    );
    const config = Config.load(file);
    expect(config.get('extensions.auto_discover')).toBe(false);
  });

  it.each(['pipeline', 'middleware', 'mcp.pipeline'])(
    'rejects retired config key %s with CONFIG_INVALID at createApp startup',
    async (key) => {
      const data =
        key === 'mcp.pipeline'
          ? { mcp: { pipeline: { strategy: 'custom' } } }
          : key === 'pipeline'
            ? { pipeline: { strategy: 'custom' } }
            : { middleware: [{ type: 'retry' }] };
      await expect(
        createApp({
          config: new Config(data),
          localZeroConfig: true,
          auditDisabled: true,
          registerSysModules: false,
        }),
      ).rejects.toMatchObject({ code: 'CONFIG_INVALID' });
    },
  );
});
