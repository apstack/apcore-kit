import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  Context,
  DenyAllAuthorizer,
  ErrorCodeRegistry,
  ModuleNotFoundError,
  ModuleReloadConflictError,
  Registry,
  ReloadFailedError,
  SchemaValidationError,
  UsageCollector,
  createIdentity,
} from "apcore-js";
import {
  ConfigKeyRestrictedError,
  ContextLogger,
  InMemoryAuditStore,
  ManifestFullModule,
  ManifestModule,
  ManifestSearchModule,
  MetricsCollector,
  NoopUsageExporter,
  OPS_ERROR_CODES,
  PeriodicUsageExporter,
  RedactionConfig,
  ReloadModule,
  ToggleFeatureModule,
  ToggleState,
  UpdateConfigModule,
  isModuleDisabled,
  registerOpsErrorCodes,
  registerSysModules,
  renderPrometheusMetrics,
} from "apcore-kit/ops";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CONFORMANCE_CONFIG = path.resolve(__dirname, "../../../conformance/config");
const CONFORMANCE_OPS = path.resolve(__dirname, "../../../conformance/ops");

function makeNoopModule() {
  return {
    description: "Noop",
    inputSchema: { type: "object", properties: {} },
    outputSchema: { type: "object", properties: {} },
    execute: () => ({}),
  };
}

describe("apcore-kit/ops host layer", () => {
  it("registers official ops error codes via Core host-authorized ErrorCodeRegistry", () => {
    const fixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_CONFIG, "official_layer_error_codes.json"), "utf8"),
    );
    const opsCase = fixture.cases.find((c: { layer_id: string }) => c.layer_id === "ops");

    const { registry, authority } = ErrorCodeRegistry.withAuthority();
    const token = authority.issue("ops");
    registerOpsErrorCodes(registry, token);

    const registered = registry.allCodes;
    for (const code of opsCase.expected_codes as string[]) {
      expect(OPS_ERROR_CODES).toContain(code);
      expect(registered.has(code)).toBe(true);
    }
  });

  it("satisfies in_memory_update_config.json without writing files", () => {
    const fixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_OPS, "in_memory_update_config.json"), "utf8"),
    );
    const backing: Record<string, unknown> = { executor: { default_timeout: 30_000 } };
    const mod = new UpdateConfigModule(backing);

    for (const tc of fixture.cases) {
      if (tc.expected.error_code) {
        expect(() => mod.execute(tc.input)).toThrow(ConfigKeyRestrictedError);
        try {
          mod.execute(tc.input);
        } catch (err) {
          expect((err as { code: string }).code).toBe(tc.expected.error_code);
        }
      } else {
        const res = mod.execute(tc.input);
        expect(res.success).toBe(tc.expected.success);
        expect(res.new_value).toBe(tc.expected.new_value);
        if (tc.expected.key !== undefined) expect(res.key).toBe(tc.expected.key);
      }
    }
  });

  it("satisfies toggle_state_isolation.json", () => {
    const fixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_OPS, "toggle_state_isolation.json"), "utf8"),
    );
    for (const tc of fixture.test_cases) {
      const registries: Record<string, Registry> = {};
      const states: Record<string, ToggleState> = {};
      const modules: Record<string, ToggleFeatureModule> = {};
      for (const inst of tc.instances as string[]) {
        registries[inst] = new Registry();
        registries[inst]!.register("executor.math.add", makeNoopModule());
        registries[inst]!.register("executor.math.sub", makeNoopModule());
        states[inst] = new ToggleState();
        modules[inst] = new ToggleFeatureModule(registries[inst]!, states[inst]!);
      }
      for (const op of tc.operations) {
        if (op.action === "disable") {
          modules[op.instance]!.execute({ module_id: op.module_id, enabled: false, reason: "test" });
        } else if (op.action === "enable") {
          modules[op.instance]!.execute({ module_id: op.module_id, enabled: true, reason: "test" });
        } else if (op.action === "reload") {
          registries[op.instance]!.unregister("executor.math.add");
          registries[op.instance]!.register("executor.math.add", makeNoopModule());
        }
      }
      for (const [inst, expectedDisabled] of Object.entries<string[]>(tc.expected_disabled)) {
        for (const mid of ["executor.math.add", "executor.math.sub"]) {
          expect(isModuleDisabled(mid, states[inst]!)).toBe(expectedDisabled.includes(mid));
        }
      }
    }
  });

  it("satisfies reload_path_filter.json", async () => {
    const fixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_OPS, "reload_path_filter.json"), "utf8"),
    );
    const okReloader = {
      async reload(_mid: string) {
        return { outcome: "reloaded" as const };
      },
    };
    for (const tc of fixture.test_cases) {
      const reg = new Registry();
      for (const mid of tc.registered_modules as string[]) {
        reg.register(mid, makeNoopModule());
      }
      const auditStore = new InMemoryAuditStore();
      const mod = new ReloadModule(reg, { reloader: okReloader, auditStore });
      if (tc.expected.error_code) {
        await expect(mod.execute(tc.input)).rejects.toThrow(
          tc.expected.error_code === "MODULE_RELOAD_CONFLICT"
            ? ModuleReloadConflictError
            : SchemaValidationError,
        );
      } else {
        const res = await mod.execute(tc.input);
        expect(res.success).toBe(tc.expected.success);
        expect("error" in res).toBe(false);
        if ("module_id" in tc.input) {
          expect(res.module_id).toBe(tc.input.module_id);
          expect("reloaded_modules" in res).toBe(false);
          expect(new Set([res.module_id as string])).toEqual(new Set(tc.expected.reloaded_modules_set));
        } else {
          expect(res.module_id).toBeNull();
          expect(new Set(res.reloaded_modules as string[])).toEqual(new Set(tc.expected.reloaded_modules_set));
        }
        if (tc.expected.audit_target_module_ids_set) {
          const entries = auditStore.query();
          expect(new Set(entries.map((e) => e.targetModuleId))).toEqual(
            new Set(tc.expected.audit_target_module_ids_set),
          );
          const cids = new Set(entries.map((e) => e.correlationId));
          expect(cids.size).toBe(1);
          expect([...cids][0]).not.toBe("");
        }
      }
    }
  });

  it("satisfies contextual_audit.json", async () => {
    const fixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_OPS, "contextual_audit.json"), "utf8"),
    );
    const okReloader = {
      async reload(_mid: string) {
        return { outcome: "reloaded" as const };
      },
    };
    for (const tc of fixture.test_cases) {
      const reg = new Registry();
      reg.register("risky.module", makeNoopModule());
      reg.register("executor.email.send", makeNoopModule());
      const events: Array<{ eventType: string; data: Record<string, unknown> }> = [];
      const emitter = {
        emit(evt: { eventType: string; data: Readonly<Record<string, unknown>> }) {
          events.push({ eventType: evt.eventType, data: { ...evt.data } });
        },
      };
      const auditStore = tc.audit_store === null ? null : new InMemoryAuditStore();

      const identSpec = tc.context.identity;
      let identity = undefined;
      if (identSpec) {
        const attrs: Record<string, unknown> = {};
        for (const [k, v] of Object.entries(identSpec)) {
          if (k !== "id" && k !== "type" && k !== "roles") attrs[k] = v;
        }
        identity = createIdentity(identSpec.id, identSpec.type, identSpec.roles ?? [], attrs);
      }
      const ctx = new Context(
        "0123456789abcdef0123456789abcdef",
        tc.context.caller_id ?? null,
        [],
        null,
        identity ?? null,
      );

      if (tc.module_id === "system.control.update_config") {
        const mod = new UpdateConfigModule({ executor: { default_timeout: 30_000 } }, { auditStore, emitter });
        mod.execute(tc.input, ctx);
      } else if (tc.module_id === "system.control.toggle_feature") {
        const mod = new ToggleFeatureModule(reg, new ToggleState(), { auditStore, emitter });
        const toggleRes = mod.execute(tc.input, ctx);
        expect(Object.keys(toggleRes).sort()).toEqual(["enabled", "module_id", "success"]);
      } else if (tc.module_id === "system.control.reload_module") {
        const mod = new ReloadModule(reg, { reloader: okReloader, auditStore, emitter });
        const reloadRes = await mod.execute(tc.input, ctx);
        expect(reloadRes.success).toBe(true);
        expect(reloadRes.module_id).toBe(tc.input.module_id);
        expect("reloaded_modules" in reloadRes).toBe(false);
        expect("error" in reloadRes).toBe(false);
      }

      expect(events).toHaveLength(1);
      const evt = events[0]!;
      expect(evt.eventType).toBe(tc.expected.event_type);
      for (const [k, v] of Object.entries(tc.expected.data_contains ?? {})) {
        expect(evt.data[k]).toEqual(v);
      }
      for (const forbidden of (tc.expected.data_must_not_contain_keys ?? []) as string[]) {
        expect(forbidden in evt.data).toBe(false);
      }
      for (const forbiddenIdent of (tc.expected.identity_must_not_contain_keys ?? []) as string[]) {
        const identObj = (evt.data.identity ?? {}) as Record<string, unknown>;
        expect(forbiddenIdent in identObj).toBe(false);
      }
    }
  });

  it("renders Prometheus metrics, protects ContextLogger correlation fields, runs UsageExporter, and registers 10 sys modules", async () => {
    const fixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_OPS, "prometheus_metrics.json"), "utf8"),
    );
    const state = fixture.test_cases[0].input.collector_state;
    const collector = new MetricsCollector();
    for (let i = 0; i < state.apcore_module_calls_total; i++) {
      collector.recordCall("demo.op", { status: "success" });
    }
    for (let i = 0; i < state.apcore_module_errors_total; i++) {
      collector.recordError("demo.op", "MODULE_EXECUTE_ERROR");
    }
    for (const obs of state.apcore_module_duration_seconds_observations as number[]) {
      collector.observeDuration("demo.op", obs);
    }
    const text = renderPrometheusMetrics(collector);
    for (const metricName of fixture.test_cases[0].expected.output_contains as string[]) {
      expect(text).toContain(metricName);
    }

    // ContextLogger
    const logger = new ContextLogger({
      redaction: new RedactionConfig({ regexPatterns: [/sk-[a-z0-9]+/i] }),
    });
    const ctx = new Context("0123456789abcdef0123456789abcdef", "ops-user");
    const logged = logger.info("msg", { api_secret: "s3cr3t", note: "sk-live123", safe: "ok" }, ctx);
    expect(logged.trace_id).toBe(ctx.traceId);
    expect(logged.caller_id).toBe("ops-user");
    expect(logged.api_secret).toBe("***REDACTED***");
    expect(logged.note).toBe("***REDACTED***");
    expect(logged.safe).toBe("ok");

    // UsageExporter
    const noop = new NoopUsageExporter();
    noop.export({ modules: [] });
    noop.shutdown();

    const usage = new UsageCollector();
    usage.recordCall("executor.math.add", { isError: false, durationMs: 12 });
    usage.recordCall("executor.math.add", { isError: false, durationMs: 8 });
    const exported: Record<string, unknown>[] = [];
    let shutdownCalls = 0;
    const periodic = new PeriodicUsageExporter(
      usage,
      {
        export(s) {
          exported.push(s);
        },
        shutdown() {
          shutdownCalls++;
        },
      },
      { intervalSeconds: 0.02 },
    );
    periodic.start();
    await new Promise((r) => setTimeout(r, 75));
    await periodic.stop();
    await periodic.stop();
    expect(exported.length).toBeGreaterThanOrEqual(2);
    expect(shutdownCalls).toBe(1);

    // registerSysModules
    const reg = new Registry();
    const ids = await registerSysModules(reg);
    expect(ids).toHaveLength(10);
    expect(ids).toContain("system.control.update_config");
    expect(ids).toContain("system.control.toggle_feature");
    expect(ids).toContain("system.control.reload_module");
  });

  it("enforces prototype-pollution rejection, nested sensitive redaction, manifest visibility, and reloader truthiness", async () => {
    const backing: Record<string, unknown> = {
      example: {
        profile: {
          name: "North",
          members: [{ member_code: "sample-a", api_token: "tok-old" }],
        },
      },
    };
    const auditStore = new InMemoryAuditStore();
    const events: Array<{ eventType: string; data: Record<string, unknown> }> = [];
    const emitter = {
      emit(evt: { eventType: string; data: Readonly<Record<string, unknown>> }) {
        events.push({ eventType: evt.eventType, data: { ...evt.data } });
      },
    };
    const uc = new UpdateConfigModule(backing, {
      auditStore,
      emitter,
      sensitiveKeys: ["example.profile.members.member_code"],
    });

    // Prototype pollution and apcore.* restricted namespace segments MUST be rejected
    expect(() => uc.execute({ key: "__proto__.polluted", value: true })).toThrow(ConfigKeyRestrictedError);
    expect(() => uc.execute({ key: "safe.constructor.prototype.x", value: 1 })).toThrow(ConfigKeyRestrictedError);
    expect(() => uc.execute({ key: "apcore.acl.default_effect", value: "allow" })).toThrow(ConfigKeyRestrictedError);
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();

    // Nested redaction in response, audit, and emitted event
    const res = uc.execute({
      key: "example.profile",
      value: {
        name: "South",
        members: [{ member_code: "sample-b", api_token: "tok-new" }],
      },
    });
    expect(res.old_value).toEqual({
      name: "North",
      members: [{ member_code: "***REDACTED***", api_token: "***REDACTED***" }],
    });
    expect(res.new_value).toEqual({
      name: "South",
      members: [{ member_code: "***REDACTED***", api_token: "***REDACTED***" }],
    });
    expect(auditStore.query()[0]!.change.new_value).toEqual(res.new_value);
    expect(events[0]!.data.new_value).toEqual(res.new_value);

    // Manifest visibility filtering & canonical wire shapes
    const reg = new Registry();
    reg.register("secret.mod", makeNoopModule());
    const deny = new DenyAllAuthorizer();
    expect(new ManifestSearchModule(reg, deny).execute({})).toEqual({ items: [], next_cursor: null });
    expect(new ManifestFullModule(reg, deny).execute({})).toEqual({
      project_name: "apcore",
      module_count: 0,
      modules: [],
    });
    expect(() => new ManifestModule(reg, deny).execute({ module_id: "secret.mod" })).toThrow(ModuleNotFoundError);

    // ReloadModule without a reloader MUST fail with ReloadFailedError and emit zero events
    const reloadEvents: unknown[] = [];
    const reloadMod = new ReloadModule(reg, {
      reloader: null,
      emitter: {
        emit(e) {
          reloadEvents.push(e);
        },
      },
    });
    await expect(reloadMod.execute({ module_id: "secret.mod" })).rejects.toThrow(ReloadFailedError);
    expect(reloadEvents).toHaveLength(0);

    // ReloadModule refuses system.* self-reload
    const okReload = new ReloadModule(reg, {
      reloader: {
        async reload() {
          return { outcome: "reloaded" };
        },
      },
    });
    await expect(okReload.execute({ module_id: "system.control.reload_module" })).rejects.toThrow();
  });
});
