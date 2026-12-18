/**
 * Kit-home drivers for `acl_evaluation.json`, `acl_agent_scoping.json` and
 * `specificity.json`.
 *
 * These three fixtures pin the DECISION semantics of the official ACL rule
 * engine shipped by `apcore-kit/config`.
 */

import { describe, expect, it } from "vitest";
import {
  Context,
  calculateSpecificity,
  createIdentity,
} from "apcore-js";
import { ACL, type ACLRule } from "apcore-kit/config";
import { loadFixture } from "./fixtures.js";

interface EvaluationCase {
  id: string;
  rules: Array<Record<string, unknown>>;
  default_effect: "allow" | "deny";
  caller_id: string | null;
  caller_identity?: { type?: string; roles?: string[] } | null;
  call_depth?: number;
  target_id: string;
  expected: boolean;
}

interface EvaluationFixture {
  test_cases: EvaluationCase[];
}

function toRules(raw: Array<Record<string, unknown>>): ACLRule[] {
  return raw.map((rule) => ({
    callers: rule["callers"] as string[],
    targets: rule["targets"] as string[],
    effect: rule["effect"] as "allow" | "deny",
    description: (rule["description"] as string | undefined) ?? "",
    conditions: rule["conditions"] as Record<string, unknown> | undefined,
  }));
}

/**
 * Build the Context a case describes: identity type/roles plus a call chain of
 * the declared depth. `null` when the case supplies neither, so
 * `conditions_without_context_denies` is exercised for real.
 */
function contextFor(tc: {
  caller_id: string | null;
  caller_identity?: { type?: string; roles?: string[] } | null;
  call_depth?: number;
}): Context | null {
  const rawIdentity = tc.caller_identity;
  const needsContext = rawIdentity != null || (tc.call_depth ?? 0) > 0;
  if (!needsContext) return null;
  const identity = rawIdentity
    ? createIdentity(
        tc.caller_id || "unknown",
        rawIdentity.type ?? "user",
        rawIdentity.roles ?? [],
      )
    : null;
  const callChain = Array.from({ length: tc.call_depth ?? 0 }, (_, i) => `_depth_${i}`);
  return new Context("trace-id", tc.caller_id, callChain, null, identity);
}

describe("conformance: acl_evaluation.json", () => {
  const fixture = loadFixture<EvaluationFixture>("acl_evaluation.json");

  for (const tc of fixture.test_cases) {
    it(tc.id, () => {
      const acl = new ACL({ rules: toRules(tc.rules), defaultEffect: tc.default_effect });
      const context = contextFor(tc);
      expect(acl.check(tc.caller_id, tc.target_id, context)).toBe(tc.expected);
    });
  }
});

describe("conformance: acl_agent_scoping.json", () => {
  const fixture = loadFixture<{
    default_effect: "allow" | "deny";
    rules: Array<Record<string, unknown>>;
    test_cases: Array<{
      id: string;
      caller_id: string | null;
      caller_identity?: { type?: string; roles?: string[] } | null;
      call_depth?: number;
      target_id: string;
      expected: boolean;
    }>;
  }>("acl_agent_scoping.json");

  // One canonical ruleset shared by every case, exactly as the fixture states.
  const acl = new ACL({ rules: toRules(fixture.rules), defaultEffect: fixture.default_effect });

  for (const tc of fixture.test_cases) {
    it(tc.id, () => {
      expect(acl.check(tc.caller_id, tc.target_id, contextFor(tc))).toBe(tc.expected);
    });
  }
});

describe("conformance: identity_delegation_acl.json", () => {
  const fixture = loadFixture<{
    test_cases: Array<{
      id: string;
      input: {
        identity: Record<string, unknown>;
        rules: Array<Record<string, unknown>>;
        default_effect?: "allow" | "deny";
      };
      expected: { effect: "allow" | "deny" };
    }>;
  }>("identity_delegation_acl.json");

  it.each(fixture.test_cases)("$id", ({ input, expected }) => {
    const context = Context.fromJSON({ identity: input.identity });
    const acl = new ACL({ rules: toRules(input.rules), defaultEffect: input.default_effect ?? "deny" });
    const allowed = acl.check("@external", "delegation.target", context);
    expect(allowed ? "allow" : "deny").toBe(expected.effect);
  });
});

describe("conformance: specificity.json", () => {
  const fixture = loadFixture<{
    test_cases: Array<{ id: string; pattern: string; expected_score: number }>;
  }>("specificity.json");

  for (const tc of fixture.test_cases) {
    it(tc.id, () => {
      expect(calculateSpecificity(tc.pattern)).toBe(tc.expected_score);
    });
  }
});
