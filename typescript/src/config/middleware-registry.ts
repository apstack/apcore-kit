/**
 * Host-supplied MiddlewareFactoryRegistry for declarative YAML middleware chains.
 *
 * Strictly decoupled from `apcore-kit/runtime` — `config` owns only schema parsing
 * and the factory registry interface; `runtime` exports dependency-free callbacks.
 */

import {
  type Middleware,
} from 'apcore-js';
import { ConfigError } from './errors.js';

export type MiddlewareFactory = (params: Record<string, unknown>) => Middleware;

export interface MiddlewareConfigEntry {
  readonly type: string;
  readonly [key: string]: unknown;
}

export class MiddlewareFactoryRegistry {
  private readonly _factories = new Map<string, MiddlewareFactory>();

  register(typeName: string, factory: MiddlewareFactory): void {
    if (typeof typeName !== "string" || !typeName.trim()) {
      throw new ConfigError("Middleware factory typeName must be a non-empty string");
    }
    if (typeof factory !== "function") {
      throw new ConfigError(`Middleware factory for '${typeName}' must be a function`);
    }
    this._factories.set(typeName.trim(), factory);
  }

  registerMany(factories: Readonly<Record<string, MiddlewareFactory>>): void {
    for (const [name, factory] of Object.entries(factories)) {
      this.register(name, factory);
    }
  }

  unregister(typeName: string): boolean {
    return this._factories.delete(typeName);
  }

  has(typeName: string): boolean {
    return this._factories.has(typeName);
  }

  listTypes(): readonly string[] {
    return Object.freeze([...this._factories.keys()].sort());
  }

  build(entry: MiddlewareConfigEntry): Middleware {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      throw new ConfigError("Middleware config entry must be an object");
    }
    const typeName = entry.type;
    if (typeof typeName !== "string" || !typeName.trim()) {
      throw new ConfigError("Middleware config entry must specify a non-empty string 'type'");
    }
    const factory = this._factories.get(typeName.trim());
    if (!factory) {
      throw new ConfigError(
        `Unknown middleware type '${typeName}'. Registered types: [${this.listTypes().join(", ")}]`,
      );
    }
    const params: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(entry)) {
      if (k !== "type") params[k] = v;
    }
    return factory(params);
  }

  buildChain(entries: readonly MiddlewareConfigEntry[]): Middleware[] {
    if (!Array.isArray(entries)) {
      throw new ConfigError("Middleware configuration must be an array of entry objects");
    }
    return entries.map((entry) => this.build(entry));
  }
}
