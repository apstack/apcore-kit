import { ErrorCodeRegistry } from "apcore-js";
import { describe, expect, it } from "vitest";
import {
  TOOLKIT_ERROR_CODES,
  registerToolkitErrorCodes,
} from "../../src/toolkit/errors.js";

describe("toolkit official-layer error-code registration", () => {
  it("registers all BINDING_* codes through Core's trusted layer authority", () => {
    const { registry, authority } = ErrorCodeRegistry.withAuthority();
    registerToolkitErrorCodes(registry, authority.issue("toolkit"));
    const registered = registry.allCodes as ReadonlySet<string>;
    expect(TOOLKIT_ERROR_CODES.length).toBeGreaterThan(0);
    for (const code of TOOLKIT_ERROR_CODES) {
      expect(code.startsWith("BINDING_"), code).toBe(true);
      expect(registered.has(code), code).toBe(true);
    }
  });

  it("still rejects untrusted modules claiming reserved BINDING_* prefixes", () => {
    const registry = new ErrorCodeRegistry();
    expect(() => registry.register("mod.rogue", new Set(["BINDING_CUSTOM_ROGUE"]))).toThrow();
  });
});
