/**
 * Kit-home drivers for `acl_effect_value_closure.json` and
 * `acl_rule_key_closure.json`.
 *
 * Both fixtures close a rule surface at EVERY entry point the SDK exposes. The
 * Node ACL re-exported by `apcore-js` (and used by `apcore-kit/config`) exposes
 * the three doors the fixtures name — file loading, direct construction and
 * `addRule()` — so this driver offers each case at every door it lists rather
 * than narrowing the contract to the convenient one.
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { ACLRuleError, ACL, type ACLRule } from "apcore-kit/config";
import { fixturePath } from "./fixtures.js";

// ---------------------------------------------------------------------------
// acl_effect_value_closure.json
// ---------------------------------------------------------------------------

const EFFECT_FIXTURE = "acl_effect_value_closure.json";
const EFFECT_PRESENT = fs.existsSync(fixturePath(EFFECT_FIXTURE));

interface EffectCase {
  id: string;
  note: string;
  rule: Record<string, unknown>;
  default_effect: string;
  entry_points?: string[];
  expected_load: "ok" | "reject";
}

const effectFixture: { test_cases: EffectCase[] } = EFFECT_PRESENT
  ? JSON.parse(fs.readFileSync(fixturePath(EFFECT_FIXTURE), "utf8"))
  : { test_cases: [] };

const DOORS = ["load", "construct", "add_rule"] as const;
type Door = (typeof DOORS)[number];
const LEGAL = new Set(["allow", "deny"]);

function toYaml(value: Record<string, unknown>, indent: number): string {
  const pad = " ".repeat(indent);
  return Object.entries(value)
    .map(([k, v]) => `${pad}${k}: ${JSON.stringify(v)}`)
    .join("\n");
}

function writeAclFile(rule: Record<string, unknown>, defaultEffect: string): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "acl-effect-closure-"));
  const file = path.join(dir, "acl.yaml");
  fs.writeFileSync(
    file,
    `default_effect: ${JSON.stringify(defaultEffect)}\nrules:\n  - ${toYaml(rule, 4).trimStart()}\n`,
    "utf8",
  );
  return file;
}

function openDoor(door: Door, tc: EffectCase): ACL {
  const rule = tc.rule as unknown as ACLRule;
  switch (door) {
    case "load":
      return ACL.load(writeAclFile(tc.rule, tc.default_effect));
    case "construct":
      return new ACL([rule], tc.default_effect);
    case "add_rule": {
      const base = LEGAL.has(tc.default_effect) ? tc.default_effect : "deny";
      const acl = new ACL([], base);
      acl.addRule(rule);
      return acl;
    }
  }
}

const describeEffect = EFFECT_PRESENT ? describe : describe.skip;

describeEffect("conformance: a rule effect value set is closed (acl_effect_value_closure.json)", () => {
  it("names only entry points this driver exercises", () => {
    const named = new Set(effectFixture.test_cases.flatMap((tc) => tc.entry_points ?? ["load"]));
    for (const door of named) {
      expect(DOORS as readonly string[]).toContain(door);
    }
  });

  for (const tc of effectFixture.test_cases) {
    it(tc.id, () => {
      const doors = (tc.entry_points ?? ["load"]) as Door[];
      expect(doors.length).toBeGreaterThan(0);

      const ruleEffect = String(tc.rule["effect"]);
      const ruleEffectInvalid = !LEGAL.has(ruleEffect);
      const offending = ruleEffectInvalid ? ruleEffect : tc.default_effect;

      for (const door of doors) {
        if (tc.expected_load === "ok") {
          const acl = openDoor(door, tc);
          expect(acl.rules.length, `${door}: ${tc.note}`).toBe(1);
          expect(acl.rules[0]!.effect, `${door}: ${tc.note}`).toBe(ruleEffect);
          continue;
        }

        let message = "";
        expect(() => {
          try {
            openDoor(door, tc);
          } catch (error) {
            message = error instanceof Error ? error.message : String(error);
            expect(error, `${door}: ${tc.note}`).toBeInstanceOf(ACLRuleError);
            throw error;
          }
        }, `${door}: ${tc.note}`).toThrow();

        if (offending !== "") {
          expect(message, `${door}: message did not name '${offending}': ${message}`).toContain(
            offending,
          );
        }
        expect(message).toContain("allow");
        expect(message).toContain("deny");
        if (ruleEffectInvalid) {
          expect(message, `${door}: message did not name the rule index: ${message}`).toContain(
            "Rule 0",
          );
        }
      }
    });
  }
});

// ---------------------------------------------------------------------------
// acl_rule_key_closure.json
// ---------------------------------------------------------------------------

const KEY_FIXTURE = "acl_rule_key_closure.json";
const KEY_PRESENT = fs.existsSync(fixturePath(KEY_FIXTURE));

interface KeyCase {
  id: string;
  note: string;
  rule: Record<string, unknown>;
  default_effect: string;
  expected_load: "ok" | "reject";
}

const keyFixture: {
  closed_rule_keys: string[];
  test_cases: KeyCase[];
} = KEY_PRESENT
  ? JSON.parse(fs.readFileSync(fixturePath(KEY_FIXTURE), "utf8"))
  : { closed_rule_keys: [], test_cases: [] };

function yamlFor(value: unknown, indent = 0): string {
  const pad = " ".repeat(indent);
  if (Array.isArray(value)) {
    return value.map((item) => `${pad}- ${JSON.stringify(item)}`).join("\n");
  }
  if (value !== null && typeof value === "object") {
    return Object.entries(value as Record<string, unknown>)
      .map(([k, v]) => {
        if (Array.isArray(v) && v.every((x) => typeof x !== "object")) {
          return `${pad}${k}: ${JSON.stringify(v)}`;
        }
        if (v !== null && typeof v === "object") {
          return `${pad}${k}:\n${yamlFor(v, indent + 2)}`;
        }
        return `${pad}${k}: ${JSON.stringify(v)}`;
      })
      .join("\n");
  }
  return `${pad}${JSON.stringify(value)}`;
}

const describeKeys = KEY_PRESENT ? describe : describe.skip;

describeKeys("conformance: ACL rule keys are a closed set (acl_rule_key_closure.json)", () => {
  for (const tc of keyFixture.test_cases) {
    it(tc.id, () => {
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), "acl-key-closure-"));
      const file = path.join(dir, "acl.yaml");
      fs.writeFileSync(
        file,
        `default_effect: ${tc.default_effect}\nrules:\n  - ${yamlFor(tc.rule, 4).trimStart()}\n`,
      );

      const offending = Object.keys(tc.rule).filter(
        (key) => !keyFixture.closed_rule_keys.includes(key),
      );

      if (tc.expected_load === "ok") {
        const acl = ACL.load(file);
        expect(acl.rules.length, tc.note).toBe(1);
        return;
      }

      let message = "";
      expect(() => {
        try {
          ACL.load(file);
        } catch (error) {
          message = error instanceof Error ? error.message : String(error);
          expect(error, tc.note).toBeInstanceOf(ACLRuleError);
          throw error;
        }
      }, tc.note).toThrow();

      for (const key of offending) {
        expect(message, `${tc.note}\n  message did not name '${key}': ${message}`).toContain(key);
      }
    });
  }
});
