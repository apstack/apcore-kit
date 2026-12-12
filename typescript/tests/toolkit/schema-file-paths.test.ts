/**
 * Cross-language sync regressions for the schema layer.
 *
 * W1 — `minContains: 0` must make `contains` vacuously satisfiable
 *      (JSON Schema 2020-12 §6.4.5). TypeBox short-circuits on a zero match
 *      count before consulting `minContains`, so the trio has to be routed
 *      through the applicator evaluator instead.
 * W6 — `$ref` parsing must use maxsplit-1 semantics: a malformed ref carrying
 *      two `#` must keep the tail and fail, not be silently truncated.
 * W7 — the schemas-directory containment check must run on a realpath, so a
 *      symlink pointing outside the directory cannot be read.
 */

import { mkdirSync, rmSync, symlinkSync, writeFileSync, realpathSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { FileRefResolver } from 'apcore-kit/toolkit';
import { SchemaNotFoundError } from 'apcore-js';

describe('FileRefResolver path handling', () => {
  let root: string;
  let schemasDir: string;
  let outsideDir: string;

  beforeEach(() => {
    root = realpathSync(
      (() => {
        const d = join(tmpdir(), `apcore-refres-${Date.now()}-${Math.random().toString(36).slice(2)}`);
        mkdirSync(d, { recursive: true });
        return d;
      })(),
    );
    schemasDir = join(root, 'schemas');
    outsideDir = join(root, 'outside');
    mkdirSync(schemasDir, { recursive: true });
    mkdirSync(outsideDir, { recursive: true });
  });

  afterEach(() => {
    rmSync(root, { recursive: true, force: true });
  });

  // W6 — split('#', 2) truncation
  it('rejects a malformed $ref carrying two "#" instead of truncating it', () => {
    writeFileSync(
      join(schemasDir, 'target.schema.yaml'),
      'definitions:\n  Ok:\n    type: string\n',
      'utf-8',
    );
    const resolver = new FileRefResolver(schemasDir);
    // JS `split('#', 2)` drops "/bogus" and resolves the ref successfully.
    // Python's `split("#", 1)` keeps it, and the pointer "/definitions/Ok#/bogus"
    // fails to resolve.
    expect(() =>
      resolver.resolve({ $ref: 'target.schema.yaml#/definitions/Ok#/bogus' }),
    ).toThrow(SchemaNotFoundError);
  });

  it('still resolves a well-formed cross-file $ref', () => {
    writeFileSync(
      join(schemasDir, 'target.schema.yaml'),
      'definitions:\n  Ok:\n    type: string\n',
      'utf-8',
    );
    const resolver = new FileRefResolver(schemasDir);
    const resolved = resolver.resolve({ $ref: 'target.schema.yaml#/definitions/Ok' });
    expect(resolved).toEqual({ type: 'string' });
  });

  // W7 — symlink escape
  it('rejects a $ref that reaches outside the schemas dir through a symlink', () => {
    writeFileSync(join(outsideDir, 'secret.schema.yaml'), 'type: string\n', 'utf-8');
    symlinkSync(join(outsideDir, 'secret.schema.yaml'), join(schemasDir, 'link.schema.yaml'));

    const resolver = new FileRefResolver(schemasDir);
    expect(() => resolver.resolve({ $ref: 'link.schema.yaml' })).toThrow(SchemaNotFoundError);
    expect(() => resolver.resolve({ $ref: 'link.schema.yaml' })).toThrow(/outside schemas directory/);
  });

  it('allows a symlink that stays inside the schemas dir', () => {
    const inner = join(schemasDir, 'inner');
    mkdirSync(inner, { recursive: true });
    writeFileSync(join(inner, 'real.schema.yaml'), 'type: integer\n', 'utf-8');
    symlinkSync(join(inner, 'real.schema.yaml'), join(schemasDir, 'alias.schema.yaml'));

    const resolver = new FileRefResolver(schemasDir);
    expect(resolver.resolve({ $ref: 'alias.schema.yaml' })).toEqual({ type: 'integer' });
  });

  it('still rejects a plain ../ traversal', () => {
    const resolver = new FileRefResolver(schemasDir);
    expect(() => resolver.resolve({ $ref: '../outside/secret.schema.yaml' })).toThrow(
      SchemaNotFoundError,
    );
  });
});
