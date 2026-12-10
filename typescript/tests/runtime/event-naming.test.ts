import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { Registry } from "apcore-js";
import { EventEmitter, attachEventEmitter, type ApCoreEvent } from "apcore-kit/runtime";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const FIXTURE = JSON.parse(
  fs.readFileSync(path.resolve(__dirname, "../../../conformance/runtime/event_naming.json"), "utf8"),
);
const CASES = new Map<string, any>(FIXTURE.test_cases.map((c: any) => [c.id, c]));

function module() {
  return {
    description: "probe",
    inputSchema: { type: "object", properties: {} },
    outputSchema: { type: "object", properties: {} },
    execute: () => ({}),
  };
}

async function drive(pattern: string, actions: Array<{ action: string; target_id: string }>) {
  const emitter = new EventEmitter();
  const events: ApCoreEvent[] = [];
  emitter.subscribe({
    eventPattern: pattern,
    onEvent: (event: ApCoreEvent) => {
      events.push(event);
    },
  });
  const registry = new Registry();
  const seeded = new Set(
    actions.filter((action) => action.action === "registry.register").map((action) => action.target_id),
  );
  for (const action of actions) {
    if (action.action === "registry.unregister" && !seeded.has(action.target_id)) {
      registry.register(action.target_id, module());
    }
  }
  const detach = attachEventEmitter(emitter, { registry });
  try {
    for (const action of actions) {
      if (action.action === "registry.register") registry.register(action.target_id, module());
      else if (action.action === "registry.unregister") registry.unregister(action.target_id);
    }
  } finally {
    await emitter.flush();
    detach();
    await emitter.shutdown();
  }
  return events;
}

describe("event_naming.json registry cases", () => {
  it.each(["canonical_module_registered", "canonical_module_unregistered", "legacy_names_are_not_emitted"])(
    "%s",
    async (id) => {
      const testCase = CASES.get(id);
      const events = await drive("apcore.registry.*", [testCase.trigger]);
      const expected = testCase.expected;
      if (expected.canonical_event) {
        expect(events.some((event) => event.eventType === expected.canonical_event.event_type)).toBe(true);
        expect(
          events.some(
            (event) =>
              event.data.module_id === expected.canonical_event.data_contains.module_id,
          ),
        ).toBe(true);
      }
      for (const wanted of expected.events ?? []) {
        expect(events.some((event) => event.eventType === wanted.event_type)).toBe(true);
      }
      for (const forbidden of expected.forbidden_event_types ?? []) {
        expect(events.some((event) => event.eventType === forbidden)).toBe(false);
      }
    },
  );

  it.each(["glob_subscription_registry", "glob_does_not_match_other_subsystem"])("%s", async (id) => {
    const testCase = CASES.get(id);
    if (testCase.trigger_sequence) {
      const events = await drive(testCase.subscription_pattern, testCase.trigger_sequence);
      expect(events.map((event) => event.eventType)).toEqual(testCase.expected.received_event_types);
      return;
    }
    const emitter = new EventEmitter();
    const events: ApCoreEvent[] = [];
    emitter.subscribe({
      eventPattern: testCase.subscription_pattern,
      onEvent: (event: ApCoreEvent) => {
        events.push(event);
      },
    });
    emitter.emit({
      eventType: "apcore.health.error_threshold_exceeded",
      moduleId: "email.send",
      timestamp: new Date().toISOString(),
      severity: "warning",
      data: {},
    });
    await emitter.flush();
    await emitter.shutdown();
    expect(events.map((event) => event.eventType)).toEqual(testCase.expected.received_event_types);
  });

  it.skip("health threshold naming is owned by Core perception", () => {
    expect(CASES.has("health_threshold_canonical")).toBe(true);
  });
});
