import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { Context, Identity, Registry, ThresholdAlertObserver, type AlertEvent } from "apcore-js";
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
  it("emits one wire event with the ephemeral registration identity", async () => {
    const registry = new Registry();
    const emitter = new EventEmitter();
    const events: ApCoreEvent[] = [];
    emitter.subscribe({
      eventPattern: "apcore.registry.module_registered",
      onEvent: (event: ApCoreEvent) => { events.push(event); },
    });
    const detach = attachEventEmitter(emitter, { registry });
    try {
      const context = new Context("trace-1", "agent-99", [], null, new Identity("agent-99", "agent", ["executor"]));
      await registry.register(
        "ephemeral.counter",
        { ...module(), annotations: { requiresApproval: true } },
        undefined,
        undefined,
        { context },
      );
      await emitter.flush();
      expect(events).toHaveLength(1);
      expect(events[0].data).toMatchObject({
        module_id: "ephemeral.counter",
        namespace_class: "ephemeral",
        caller_id: "agent-99",
        identity: { id: "agent-99", type: "agent", roles: ["executor"] },
      });
    } finally {
      detach();
      await emitter.shutdown();
    }
  });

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

  it("glob_subscription_registry", async () => {
    const testCase = CASES.get("glob_subscription_registry");
    const events = await drive(testCase.subscription_pattern, testCase.trigger_sequence);
    expect(events.map((event) => event.eventType)).toEqual(testCase.expected.received_event_types);
  });

  it.each(["health_threshold_canonical", "glob_subscription_health", "glob_does_not_match_other_subsystem"])(
    "%s",
    async (id) => {
      const testCase = CASES.get(id);
      const emitter = new EventEmitter();
      const events: ApCoreEvent[] = [];
      emitter.subscribe({
        eventPattern: testCase.subscription_pattern ?? "*",
        onEvent: (event) => { events.push(event); },
      });
      const alerts = new ThresholdAlertObserver({
        threshold: {
          errorRateThreshold: 0.1,
          clearThreshold: 0.05,
          latencyMsThreshold: 5000.0,
          minSamples: 100,
        },
        windowSize: 100,
        onAlert: (ev: AlertEvent) => {
          const eventType =
            ev.state === "recovered"
              ? "apcore.health.recovered"
              : ev.metric === "latency_ms"
                ? "apcore.health.latency_threshold_exceeded"
                : "apcore.health.error_threshold_exceeded";
          emitter.emit({
            eventType,
            moduleId: ev.moduleId,
            timestamp: new Date().toISOString(),
            severity: ev.state === "recovered" ? "info" : "warn",
            data: {
              module_id: ev.moduleId,
              threshold: ev.threshold,
              ...(ev.metric === "error_rate" ? { error_rate: ev.value } : { p99_latency_ms: ev.value }),
            },
          });
        },
      });
      try {
        for (const trigger of testCase.trigger_sequence ?? [testCase.trigger]) {
          const moduleId: string = trigger.target_id;
          switch (trigger.action) {
            case "platform_notify.error_threshold_crossed": {
              const errors = Math.round((trigger.error_rate ?? 0.15) * 100);
              for (let index = 0; index < 100; index += 1) {
                alerts.recordOutcome(moduleId, { isError: index < errors, durationMs: 10 });
              }
              break;
            }
            case "platform_notify.latency_threshold_crossed":
              for (let index = 0; index < 100; index += 1) {
                alerts.recordOutcome(moduleId, { isError: false, durationMs: trigger.p99_latency_ms ?? 6000 });
              }
              break;
            case "platform_notify.recovered":
              for (let index = 0; index < 100; index += 1) {
                alerts.recordOutcome(moduleId, { isError: false, durationMs: 10 });
              }
              break;
            default:
              throw new Error(`Unexpected health trigger ${trigger.action}`);
          }
          await emitter.flush();
        }
        const expected = testCase.expected;
        if (expected.received_event_types) {
          expect(events.map((event) => event.eventType)).toEqual(expected.received_event_types);
        }
        for (const wanted of expected.events ?? []) {
          const matches = events.filter((event) => event.eventType === wanted.event_type);
          expect(matches).toHaveLength(1);
          const event = matches[0]!;
          expect({ module_id: event.moduleId, ...event.data }).toMatchObject(wanted.data_contains ?? {});
          for (const [key, floor] of Object.entries(wanted.data_at_least ?? {})) {
            expect(event.data[key]).toBeGreaterThanOrEqual(floor as number);
          }
        }
        for (const forbidden of expected.forbidden_event_types ?? []) {
          expect(events.some((event) => event.eventType === forbidden)).toBe(false);
        }
      } finally {
        await emitter.shutdown();
      }
    },
  );
});
