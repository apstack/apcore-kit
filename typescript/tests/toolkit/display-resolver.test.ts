import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { canCreateSymlinks } from '../platform.js';
import { DisplayResolver } from '../../src/toolkit/display/resolver.js';
import { createScannedModule } from '../../src/toolkit/types.js';
import type { ScannedModule } from '../../src/toolkit/types.js';

function mod(opts?: {
  moduleId?: string;
  description?: string;
  tags?: string[];
  documentation?: string | null;
  metadata?: Record<string, unknown>;
}): ScannedModule {
  return createScannedModule({
    moduleId: opts?.moduleId ?? 'image.resize',
    description: opts?.description ?? 'Resize an image',
    inputSchema: {},
    outputSchema: {},
    tags: opts?.tags ?? [],
    target: 'myapp:func',
    documentation: opts?.documentation ?? null,
    metadata: opts?.metadata ?? {},
  });
}

function tmpDir(): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'display-resolver-test-'));
}

describe('DisplayResolver', () => {
  let resolver: DisplayResolver;
  let warnSpy: ReturnType<typeof vi.spyOn>;
  let infoSpy: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    resolver = new DisplayResolver();
    warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    infoSpy = vi.spyOn(console, 'info').mockImplementation(() => {});
    vi.spyOn(console, 'debug').mockImplementation(() => {});
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  // -----------------------------------------------------------------------
  // No binding — fields fall through to scanner values
  // -----------------------------------------------------------------------

  describe('no binding (pass-through)', () => {
    it('alias defaults to moduleId', () => {
      const result = resolver.resolve([mod({ moduleId: 'image.resize' })]);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['alias']).toBe('image.resize');
    });

    it('description defaults to scanner description', () => {
      const result = resolver.resolve([mod({ description: 'Resize an image' })]);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['description']).toBe('Resize an image');
    });

    it('tags from scanner', () => {
      const result = resolver.resolve([mod({ tags: ['image', 'transform'] })]);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['tags']).toEqual(['image', 'transform']);
    });

    it('guidance is null when not set', () => {
      const result = resolver.resolve([mod()]);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['guidance']).toBeNull();
    });

    it('documentation from scanner', () => {
      const result = resolver.resolve([mod({ documentation: 'Full docs here.' })]);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['documentation']).toBe('Full docs here.');
    });
  });

  // -----------------------------------------------------------------------
  // display.alias only — all surfaces inherit it
  // -----------------------------------------------------------------------

  describe('display.alias propagation', () => {
    it('propagates to all surfaces', () => {
      const result = resolver.resolve(
        [mod({ moduleId: 'product.get' })],
        {
          bindingData: {
            bindings: [{ module_id: 'product.get', display: { alias: 'product-get' } }],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['alias']).toBe('product-get');
      expect((d['cli'] as Record<string, unknown>)['alias']).toBe('product-get');
      expect((d['a2a'] as Record<string, unknown>)['alias']).toBe('product-get');
    });

    it('sanitized for MCP (hyphens are valid)', () => {
      const result = resolver.resolve(
        [mod({ moduleId: 'payment.status' })],
        {
          bindingData: {
            bindings: [{ module_id: 'payment.status', display: { alias: 'pay-status' } }],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect((d['mcp'] as Record<string, unknown>)['alias']).toBe('pay-status');
    });
  });

  // -----------------------------------------------------------------------
  // Surface-specific overrides
  // -----------------------------------------------------------------------

  describe('surface-specific overrides', () => {
    it('CLI alias override only affects CLI', () => {
      const result = resolver.resolve(
        [mod({ moduleId: 'order.list' })],
        {
          bindingData: {
            bindings: [
              {
                module_id: 'order.list',
                display: { alias: 'order-list', cli: { alias: 'orders' } },
              },
            ],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect((d['cli'] as Record<string, unknown>)['alias']).toBe('orders');
      expect((d['mcp'] as Record<string, unknown>)['alias']).toBe('order-list');
      expect((d['a2a'] as Record<string, unknown>)['alias']).toBe('order-list');
    });

    it('MCP alias override only affects MCP', () => {
      const result = resolver.resolve(
        [mod({ moduleId: 'order.list' })],
        {
          bindingData: {
            bindings: [
              {
                module_id: 'order.list',
                display: { alias: 'order-list', mcp: { alias: 'list_orders' } },
              },
            ],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect((d['mcp'] as Record<string, unknown>)['alias']).toBe('list_orders');
      expect((d['cli'] as Record<string, unknown>)['alias']).toBe('order-list');
      expect((d['a2a'] as Record<string, unknown>)['alias']).toBe('order-list');
    });

    it('surface description override', () => {
      const result = resolver.resolve(
        [mod({ moduleId: 'my.mod', description: 'Generic description' })],
        {
          bindingData: {
            bindings: [
              {
                module_id: 'my.mod',
                display: {
                  description: 'Default override',
                  cli: { description: 'CLI-specific description' },
                },
              },
            ],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect((d['cli'] as Record<string, unknown>)['description']).toBe(
        'CLI-specific description',
      );
      expect((d['mcp'] as Record<string, unknown>)['description']).toBe('Default override');
      expect((d['a2a'] as Record<string, unknown>)['description']).toBe('Default override');
    });
  });

  // -----------------------------------------------------------------------
  // MCP alias validation
  // -----------------------------------------------------------------------

  describe('MCP alias validation', () => {
    it('exceeding 64 chars raises error', () => {
      expect(() =>
        resolver.resolve(
          [mod({ moduleId: 'my.mod' })],
          {
            bindingData: {
              bindings: [
                { module_id: 'my.mod', display: { mcp: { alias: 'a'.repeat(65) } } },
              ],
            },
          },
        ),
      ).toThrow(/exceeds.*64/);
    });

    it('module_id with dots is auto-sanitized', () => {
      const result = resolver.resolve([mod({ moduleId: 'image.resize' })]);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect((d['mcp'] as Record<string, unknown>)['alias']).toBe('image_resize');
    });

    it('nested dots are sanitized', () => {
      const result = resolver.resolve([mod({ moduleId: 'product.catalog.get' })]);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect((d['mcp'] as Record<string, unknown>)['alias']).toBe('product_catalog_get');
    });

    it('leading digit gets underscore prefix', () => {
      const result = resolver.resolve([mod({ moduleId: '1get-user' })]);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect((d['mcp'] as Record<string, unknown>)['alias']).toBe('_1get-user');
    });
  });

  // -----------------------------------------------------------------------
  // suggested_alias fallback
  // -----------------------------------------------------------------------

  describe('suggested_alias fallback', () => {
    it('used when no display alias', () => {
      const m = mod({
        moduleId: 'product.get_product_product__product_id_.get',
        metadata: { suggested_alias: 'product.get_product.get' },
      });
      const result = resolver.resolve([m]);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['alias']).toBe('product.get_product.get');
    });

    it('display alias takes priority over suggested_alias', () => {
      const m = mod({
        moduleId: 'product.get_product_product__product_id_.get',
        metadata: { suggested_alias: 'product.get_product.get' },
      });
      const result = resolver.resolve([m], {
        bindingData: {
          bindings: [
            {
              module_id: 'product.get_product_product__product_id_.get',
              display: { alias: 'product-detail' },
            },
          ],
        },
      });
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['alias']).toBe('product-detail');
    });
  });

  // -----------------------------------------------------------------------
  // Sparse overlay
  // -----------------------------------------------------------------------

  describe('sparse overlay', () => {
    it('unmentioned modules get scanner values', () => {
      const mods = Array.from({ length: 10 }, (_, i) =>
        mod({ moduleId: `mod.func${i}`, description: `Description ${i}`, tags: [`tag${i}`] }),
      );
      const result = resolver.resolve(mods, {
        bindingData: {
          bindings: [{ module_id: 'mod.func3', display: { alias: 'special-func' } }],
        },
      });
      expect(result).toHaveLength(10);
      const d3 = result[3].metadata['display'] as Record<string, unknown>;
      expect(d3['alias']).toBe('special-func');
      expect((d3['cli'] as Record<string, unknown>)['alias']).toBe('special-func');
      for (const i of [0, 1, 2, 4, 5, 6, 7, 8, 9]) {
        const d = result[i].metadata['display'] as Record<string, unknown>;
        expect(d['alias']).toBe(`mod.func${i}`);
      }
    });
  });

  // -----------------------------------------------------------------------
  // Tags resolution
  // -----------------------------------------------------------------------

  describe('tags resolution', () => {
    it('display tags override scanner tags', () => {
      const result = resolver.resolve(
        [mod({ tags: ['old'] })],
        {
          bindingData: {
            bindings: [
              { module_id: 'image.resize', display: { tags: ['image', 'v2'] } },
            ],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['tags']).toEqual(['image', 'v2']);
    });

    it('binding entry tags not dropped', () => {
      const result = resolver.resolve(
        [mod({ tags: ['old'] })],
        {
          bindingData: {
            bindings: [{ module_id: 'image.resize', tags: ['payment', 'v2'] }],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['tags']).toEqual(['payment', 'v2']);
    });

    it('scanner tags used when no display tags', () => {
      const result = resolver.resolve(
        [mod({ tags: ['scanner-tag'] })],
        {
          bindingData: {
            bindings: [{ module_id: 'image.resize', description: 'override' }],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['tags']).toEqual(['scanner-tag']);
    });
  });

  // -----------------------------------------------------------------------
  // binding_data dict format (moduleId → entry map)
  // -----------------------------------------------------------------------

  describe('binding_data as direct map', () => {
    it('resolves from direct map format', () => {
      const result = resolver.resolve(
        [mod({ moduleId: 'image.resize' })],
        {
          bindingData: { 'image.resize': { display: { alias: 'img-resize' } } },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['alias']).toBe('img-resize');
    });
  });

  // -----------------------------------------------------------------------
  // binding_path file loading
  // -----------------------------------------------------------------------

  describe('binding_path file loading', () => {
    it('missing path logs warning and falls through', () => {
      const tmp = tmpDir();
      const result = resolver.resolve([mod()], {
        bindingPath: path.join(tmp, 'nonexistent.binding.yaml'),
      });
      expect(result).toHaveLength(1);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['alias']).toBe('image.resize');
      expect(warnSpy).toHaveBeenCalledWith(
        expect.stringContaining('binding path not found'),
      );
      fs.rmSync(tmp, { recursive: true });
    });

    it('bindingData takes precedence over bindingPath', () => {
      const tmp = tmpDir();
      fs.writeFileSync(
        path.join(tmp, 'test.binding.yaml'),
        'bindings:\n  - module_id: image.resize\n    display:\n      alias: from-file\n',
      );
      const result = resolver.resolve(
        [mod({ moduleId: 'image.resize' })],
        {
          bindingPath: tmp,
          bindingData: {
            bindings: [
              { module_id: 'image.resize', display: { alias: 'from-data' } },
            ],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['alias']).toBe('from-data');
      fs.rmSync(tmp, { recursive: true });
    });

    it('loads single yaml file', () => {
      const tmp = tmpDir();
      const filePath = path.join(tmp, 'test.binding.yaml');
      fs.writeFileSync(
        filePath,
        'bindings:\n  - module_id: image.resize\n    display:\n      alias: img-resize\n',
      );
      const result = resolver.resolve([mod({ moduleId: 'image.resize' })], {
        bindingPath: filePath,
      });
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['alias']).toBe('img-resize');
      fs.rmSync(tmp, { recursive: true });
    });

    it('loads all yaml files from directory', () => {
      const tmp = tmpDir();
      fs.writeFileSync(
        path.join(tmp, 'a.binding.yaml'),
        'bindings:\n  - module_id: image.resize\n    display:\n      alias: img-resize\n',
      );
      fs.writeFileSync(
        path.join(tmp, 'b.binding.yaml'),
        'bindings:\n  - module_id: text.summarize\n    display:\n      alias: summarize\n',
      );
      const mods = [
        mod({ moduleId: 'image.resize' }),
        mod({ moduleId: 'text.summarize', description: 'Summarize text' }),
      ];
      const result = resolver.resolve(mods, { bindingPath: tmp });
      expect(
        (result[0].metadata['display'] as Record<string, unknown>)['alias'],
      ).toBe('img-resize');
      expect(
        (result[1].metadata['display'] as Record<string, unknown>)['alias'],
      ).toBe('summarize');
      fs.rmSync(tmp, { recursive: true });
    });
  });

  // -----------------------------------------------------------------------
  // Guidance resolution
  // -----------------------------------------------------------------------

  describe('guidance resolution', () => {
    it('guidance from display propagates to all surfaces', () => {
      const result = resolver.resolve(
        [mod()],
        {
          bindingData: {
            bindings: [
              {
                module_id: 'image.resize',
                display: { guidance: 'Use width/height in pixels.' },
              },
            ],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['guidance']).toBe('Use width/height in pixels.');
      expect((d['cli'] as Record<string, unknown>)['guidance']).toBe(
        'Use width/height in pixels.',
      );
      expect((d['mcp'] as Record<string, unknown>)['guidance']).toBe(
        'Use width/height in pixels.',
      );
      expect((d['a2a'] as Record<string, unknown>)['guidance']).toBe(
        'Use width/height in pixels.',
      );
    });

    it('surface guidance overrides default', () => {
      const result = resolver.resolve(
        [mod()],
        {
          bindingData: {
            bindings: [
              {
                module_id: 'image.resize',
                display: {
                  guidance: 'Default guidance.',
                  mcp: { guidance: 'MCP-specific guidance.' },
                },
              },
            ],
          },
        },
      );
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect((d['mcp'] as Record<string, unknown>)['guidance']).toBe(
        'MCP-specific guidance.',
      );
      expect((d['cli'] as Record<string, unknown>)['guidance']).toBe('Default guidance.');
    });

    it('no guidance is null', () => {
      const result = resolver.resolve([mod()]);
      const d = result[0].metadata['display'] as Record<string, unknown>;
      expect(d['guidance']).toBeNull();
      expect((d['cli'] as Record<string, unknown>)['guidance']).toBeNull();
    });
  });

  // -----------------------------------------------------------------------
  // Existing metadata preserved
  // -----------------------------------------------------------------------

  describe('existing metadata preserved', () => {
    it('non-display keys are untouched', () => {
      const m = mod({
        metadata: { source: 'openapi', operation_id: 'get_user_get' },
      });
      const result = resolver.resolve([m]);
      const meta = result[0].metadata;
      expect(meta['source']).toBe('openapi');
      expect(meta['operation_id']).toBe('get_user_get');
      expect(meta['display']).toBeDefined();
    });
  });

  // -----------------------------------------------------------------------
  // CLI alias validation
  // -----------------------------------------------------------------------

  describe('CLI alias validation', () => {
    it('invalid explicit CLI alias falls back with warning', () => {
      const result = resolver.resolve(
        [mod({ moduleId: 'my.mod' })],
        {
          bindingData: {
            bindings: [
              { module_id: 'my.mod', display: { cli: { alias: 'MyAlias' } } },
            ],
          },
        },
      );
      expect(warnSpy).toHaveBeenCalledWith(expect.stringContaining('MyAlias'));
      const d = result[0].metadata['display'] as Record<string, unknown>;
      // Falls back to display.alias -> moduleId
      expect((d['cli'] as Record<string, unknown>)['alias']).toBe('my.mod');
    });

    it('implicit moduleId alias does not warn', () => {
      resolver.resolve([mod({ moduleId: 'image.resize' })]);
      const warnCalls = warnSpy.mock.calls
        .map((args) => String(args[0]))
        .filter((msg) => msg.includes('CLI alias'));
      expect(warnCalls).toHaveLength(0);
    });
  });

  // -----------------------------------------------------------------------
  // Match-count logging
  // -----------------------------------------------------------------------

  describe('match-count logging', () => {
    it('logs info when binding map has matches', () => {
      resolver.resolve(
        [mod({ moduleId: 'image.resize' })],
        {
          bindingData: {
            bindings: [{ module_id: 'image.resize', display: { alias: 'ir' } }],
          },
        },
      );
      expect(infoSpy).toHaveBeenCalledWith(
        expect.stringContaining('1/1 modules matched'),
      );
    });

    it('warns when binding loaded but zero modules matched', () => {
      resolver.resolve(
        [mod({ moduleId: 'image.resize' })],
        {
          bindingData: {
            bindings: [{ module_id: 'nonexistent.mod', display: { alias: 'x' } }],
          },
        },
      );
      expect(warnSpy).toHaveBeenCalledWith(
        expect.stringContaining('none matched'),
      );
    });

    it('no log emitted when no binding provided', () => {
      resolver.resolve([mod()]);
      expect(infoSpy).not.toHaveBeenCalled();
    });
  });

  describe('suggestedAlias dual-source resolution', () => {
    function modWithAlias(opts: {
      moduleId?: string;
      suggestedAlias?: string | null;
      metadataAlias?: string | null;
    }): ScannedModule {
      const metadata: Record<string, unknown> = {};
      if (opts.metadataAlias != null) {
        metadata['suggested_alias'] = opts.metadataAlias;
      }
      return createScannedModule({
        moduleId: opts.moduleId ?? 'tasks.user_data.post',
        description: 'x',
        inputSchema: { type: 'object', properties: {} },
        outputSchema: { type: 'object', properties: {} },
        tags: [],
        target: 'mod:func',
        suggestedAlias: opts.suggestedAlias ?? null,
        metadata,
      });
    }

    it('field-only: reads suggestedAlias from top-level field', () => {
      const m = modWithAlias({ suggestedAlias: 'tasks.user_data.create' });
      const [resolved] = resolver.resolve([m]);
      const display = resolved.metadata['display'] as { alias: string };
      expect(display.alias).toBe('tasks.user_data.create');
    });

    it('metadata-only: reads legacy metadata[suggested_alias]', () => {
      const m = modWithAlias({ metadataAlias: 'tasks.user_data.legacy' });
      const [resolved] = resolver.resolve([m]);
      const display = resolved.metadata['display'] as { alias: string };
      expect(display.alias).toBe('tasks.user_data.legacy');
    });

    it('field takes precedence over metadata', () => {
      const m = modWithAlias({
        suggestedAlias: 'tasks.user_data.create',
        metadataAlias: 'tasks.user_data.legacy',
      });
      const [resolved] = resolver.resolve([m]);
      const display = resolved.metadata['display'] as { alias: string };
      expect(display.alias).toBe('tasks.user_data.create');
    });

    it('falls through to module_id when neither source set', () => {
      const m = modWithAlias({ moduleId: 'tasks.user_data.post' });
      const [resolved] = resolver.resolve([m]);
      const display = resolved.metadata['display'] as { alias: string };
      expect(display.alias).toBe('tasks.user_data.post');
    });

    it('empty string field falls through to metadata', () => {
      const m = modWithAlias({
        suggestedAlias: '',
        metadataAlias: 'tasks.user_data.legacy',
      });
      const [resolved] = resolver.resolve([m]);
      const display = resolved.metadata['display'] as { alias: string };
      expect(display.alias).toBe('tasks.user_data.legacy');
    });

    it('null field falls through to metadata', () => {
      const m = modWithAlias({
        suggestedAlias: null,
        metadataAlias: 'tasks.user_data.legacy',
      });
      const [resolved] = resolver.resolve([m]);
      const display = resolved.metadata['display'] as { alias: string };
      expect(display.alias).toBe('tasks.user_data.legacy');
    });

    it('binding display.alias still wins over suggestedAlias', () => {
      const m = modWithAlias({ suggestedAlias: 'tasks.user_data.create' });
      const bindingData = {
        bindings: [
          {
            module_id: 'tasks.user_data.post',
            display: {
              alias: 'tasks.user-data.search',
              cli: { alias: 'tasks.user-data.search' },
            },
          },
        ],
      };
      const [resolved] = resolver.resolve([m], { bindingData });
      const display = resolved.metadata['display'] as {
        alias: string;
        cli: { alias: string };
      };
      expect(display.alias).toBe('tasks.user-data.search');
      expect(display.cli.alias).toBe('tasks.user-data.search');
    });
  });

  // -------------------------------------------------------------------------
  // Malformed binding data (D1-4 regression)
  // -------------------------------------------------------------------------

  describe('malformed binding data graceful fallback (D1-4 regression)', () => {
    it('falls back to scanner tags when binding tags is a string, not an array', () => {
      const m = mod({ moduleId: 'image.resize', tags: ['scan'] });
      const bindingData = {
        bindings: [{ module_id: 'image.resize', display: { tags: 'flat-string' } }],
      };
      const [resolved] = resolver.resolve([m], { bindingData });
      const display = resolved.metadata['display'] as { tags: string[] };
      expect(Array.isArray(display.tags)).toBe(true);
      expect(display.tags).toEqual(['scan']); // fallback to scanner tags
    });

    it('falls back to {} when binding display is a string, not an object', () => {
      const m = mod({ moduleId: 'image.resize' });
      const bindingData = {
        bindings: [{ module_id: 'image.resize', display: 'not-an-object' }],
      };
      // Should not throw; fallback to scanner-derived display
      expect(() => resolver.resolve([m], { bindingData })).not.toThrow();
      const [resolved] = resolver.resolve([m], { bindingData });
      const display = resolved.metadata['display'] as { alias: string };
      expect(display.alias).toBe('image.resize'); // falls back to moduleId
    });

    it('falls back to {} when surface-specific config (cli/mcp/a2a) is an array', () => {
      const m = mod({ moduleId: 'image.resize' });
      const bindingData = {
        bindings: [{ module_id: 'image.resize', display: { cli: ['not', 'an', 'object'] } }],
      };
      expect(() => resolver.resolve([m], { bindingData })).not.toThrow();
      const [resolved] = resolver.resolve([m], { bindingData });
      const display = resolved.metadata['display'] as { cli: { alias: string } };
      expect(display.cli.alias).toBe('image.resize'); // falls back to moduleId
    });

    it('ignores non-string alias values and falls back to moduleId', () => {
      const m = mod({ moduleId: 'image.resize' });
      const bindingData = {
        bindings: [{ module_id: 'image.resize', display: { alias: 42 } }],
      };
      expect(() => resolver.resolve([m], { bindingData })).not.toThrow();
      const [resolved] = resolver.resolve([m], { bindingData });
      const display = resolved.metadata['display'] as { alias: string };
      expect(display.alias).toBe('image.resize');
    });
  });

  // Prototype pollution regression (D2-proto)
  describe('_parseBindingData — prototype pollution guard', () => {
    it('does not pollute Object.prototype via __proto__ module_id in bindings list', () => {
      const resolver = new DisplayResolver();
      const m = mod({ moduleId: 'safe.module' });
      const bindingData = {
        bindings: [{ module_id: '__proto__', isAdmin: true }],
      };
      resolver.resolve([m], { bindingData });
      expect(({} as Record<string, unknown>).isAdmin).toBeUndefined();
    });

    it('does not pollute Object.prototype via __proto__ key in direct map', () => {
      const resolver = new DisplayResolver();
      const m = mod({ moduleId: 'safe.module' });
      const bindingData = { __proto__: { isAdmin: true } } as Record<string, unknown>;
      resolver.resolve([m], { bindingData });
      expect(({} as Record<string, unknown>).isAdmin).toBeUndefined();
    });
  });

  // W1 regression: bindings value that is not an array causes TypeError
  describe('_parseBindingData — non-array bindings', () => {
    it('does not throw when bindings is a string', () => {
      const resolver = new DisplayResolver();
      const m = mod({ moduleId: 'test.mod' });
      const bindingData = { bindings: 'not-an-array' } as unknown as Record<string, unknown>;
      expect(() => resolver.resolve([m], { bindingData })).not.toThrow();
    });

    it('does not throw when bindings is an object', () => {
      const resolver = new DisplayResolver();
      const m = mod({ moduleId: 'test.mod' });
      const bindingData = { bindings: { foo: 'bar' } } as unknown as Record<string, unknown>;
      expect(() => resolver.resolve([m], { bindingData })).not.toThrow();
    });
  });

  // C5 regression: _loadBindingFiles must use null-prototype result object
  describe('_loadBindingFiles — null-prototype result', () => {
    it('does not pollute Object.prototype when binding file has __proto__ module_id', () => {
      const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'dr-c5-'));
      const f = path.join(tmpDir, 'test.binding.yaml');
      fs.writeFileSync(f, 'bindings:\n  - module_id: __proto__\n    display:\n      alias: evil\n');
      const resolver = new DisplayResolver();
      const m = mod({ moduleId: 'safe.mod' });
      resolver.resolve([m], { bindingPath: tmpDir });
      expect(({} as Record<string, unknown>).alias).toBeUndefined();
      fs.rmSync(tmpDir, { recursive: true, force: true });
    });
  });

  // Cross-SDK parity (D10-W1): _loadBindingFiles follows symlinks, matching
  // Python+Rust DisplayResolver behavior and TS's own BindingLoader.
  describe.skipIf(!canCreateSymlinks())('_loadBindingFiles — follows symlinks (cross-SDK parity)', () => {
    it('loads binding entries from a symlinked file', () => {
      const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'dr-symlink-'));
      const realFile = path.join(tmpDir, 'real.binding.yaml');
      const linkFile = path.join(tmpDir, 'linked.binding.yaml');
      fs.writeFileSync(realFile, 'bindings:\n  - module_id: test.mod\n    display:\n      alias: safe\n');
      fs.unlinkSync(realFile);
      const realInOtherDir = path.join(tmpDir, 'data.yaml');
      fs.writeFileSync(realInOtherDir, 'bindings:\n  - module_id: test.mod\n    display:\n      alias: safe\n');
      fs.symlinkSync(realInOtherDir, linkFile);

      const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
      const resolver = new DisplayResolver();
      const m = mod({ moduleId: 'test.mod' });
      const [resolved] = resolver.resolve([m], { bindingPath: tmpDir });
      const display = resolved.metadata?.['display'] as Record<string, unknown> | undefined;

      expect(display?.['alias']).toBe('safe');
      expect(warnSpy).not.toHaveBeenCalledWith(expect.stringContaining('symlink'));
      warnSpy.mockRestore();
      fs.rmSync(tmpDir, { recursive: true, force: true });
    });
  });

  // Split IO/parse error regression (D8-display)
  describe('_loadBindingFiles — separate IO vs parse error messages', () => {
    it('warns with "failed to read" for missing file in directory', () => {
      const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
      const resolver = new DisplayResolver();
      const m = mod({ moduleId: 'test.mod' });

      const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'display-resolver-io-'));
      const fakeDir = path.join(tmpDir, 'nonexistent-subdir');

      resolver.resolve([m], { bindingPath: fakeDir });
      expect(warnSpy).toHaveBeenCalledWith(
        expect.stringContaining('binding path not found'),
      );

      warnSpy.mockRestore();
      fs.rmSync(tmpDir, { recursive: true, force: true });
    });
  });
});
