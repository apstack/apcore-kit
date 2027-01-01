import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi } from "vitest";
import Ajv2020 from "ajv/dist/2020.js";
import {
  AllowAllAuthorizer,
  Context,
  InMemoryAuditSink,
  InMemoryApprovalHandler,
  Registry,
  createAnnotations,
  createIdentity,
} from "apcore-js";
import { createApp } from "apcore-kit/app";
import { Config } from "apcore-kit/config";
import {
  HealthModule,
  HealthSummaryModule,
  InMemoryAuditStore,
  ManifestFullModule,
  ManifestModule,
  MetricsCollector,
  ReloadModule,
  SysModuleRegistrationError,
  ToggleFeatureModule,
  ToggleState,
  UpdateConfigModule,
  UsageCollector,
  registerSysModules,
  renderPrometheusMetrics,
} from "apcore-kit/ops";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const FIXTURE = JSON.parse(
  fs.readFileSync(
    path.resolve(__dirname, "../../../conformance/ops/system_modules_hardening.json"),
    "utf8",
  ),
);
const CASES = new Map<string, any>(FIXTURE.test_cases.map((c: any) => [c.id, c]));

function identityContext(id: string, type: string): Context {
  return Context.create(createIdentity(id, type));
}

function schema(name: string) {
  return JSON.parse(fs.readFileSync(path.resolve(__dirname, `../../../schemas/${name}.schema.json`), "utf8"));
}

function module(id: string) {
  return {
    description: id,
    inputSchema: { type: "object", properties: {} },
    outputSchema: { type: "object", properties: {} },
    execute: () => ({}),
  };
}

describe("system_modules_hardening.json Kit cases", () => {
  it("first_config_update_has_null_old_value", () => {
    const tc = CASES.get("first_config_update_has_null_old_value");
    const mod = new UpdateConfigModule({});
    expect(mod.execute(tc.action.input)).toMatchObject(tc.expected);
  });

  it.each(["config_update_rejects_empty_path", "config_update_rejects_persisted_toggle_keys"])("%s", (id) => {
    const tc = CASES.get(id);
    const config = tc.setup ? { extensions: { root: tc.setup.initial_root } } : {};
    const emit = vi.fn();
    const mod = new UpdateConfigModule(config, { emitter: { emit } });
    expect(() => mod.execute(tc.action.input)).toThrowError(
      expect.objectContaining({ code: tc.expected.error_code }),
    );
    expect(mod.getValue(tc.action.input.key)).toBe(tc.expected.effective_value);
    expect(emit).toHaveBeenCalledTimes(tc.expected.update_events);
  });

  it("config_update_redacts_configured_keys", () => {
    const tc = CASES.get("config_update_redacts_configured_keys");
    const audit = new InMemoryAuditStore();
    const mod = new UpdateConfigModule(
      { example: { profile: tc.setup.initial_value } },
      { sensitiveKeys: tc.setup.sensitive_keys, auditStore: audit },
    );
    expect(mod.execute(tc.action.input)).toMatchObject({
      old_value: tc.expected.old_value,
      new_value: tc.expected.new_value,
    });
    expect(audit.query()[0]?.change).toMatchObject(tc.expected);
  });

  it("audit_entry_records_actor", () => {
    const tc = CASES.get("audit_entry_records_actor");
    const audit = new InMemoryAuditStore();
    const mod = new UpdateConfigModule({}, { auditStore: audit });
    mod.execute(tc.action.input, identityContext(tc.action.context_identity.id, tc.action.context_identity.type));
    const entries = audit.query();
    expect(entries).toHaveLength(tc.expected.audit_entries_count);
    expect(entries[0]).toMatchObject({
      action: tc.expected.audit_entry.action,
      targetModuleId: tc.expected.audit_entry.target_module_id,
      actorId: tc.expected.audit_entry.actor_id,
      actorType: tc.expected.audit_entry.actor_type,
    });
    if (tc.expected.timestamp_present) expect(entries[0]?.timestamp).not.toBe("");
    if (tc.expected.trace_id_present) expect(entries[0]?.traceId).not.toBe("");
  });

  it("audit_entry_records_change", () => {
    const tc = CASES.get("audit_entry_records_change");
    const registry = new Registry();
    registry.register(tc.setup.initial_module_state.module_id, module(tc.setup.initial_module_state.module_id));
    const state = new ToggleState();
    const audit = new InMemoryAuditStore();
    const mod = new ToggleFeatureModule(registry, state, { auditStore: audit });
    mod.execute(tc.action.input, identityContext(tc.action.context_identity.id, tc.action.context_identity.type));
    const entries = audit.query();
    expect(entries).toHaveLength(tc.expected.audit_entries_count);
    expect(entries[0]).toMatchObject({
      action: tc.expected.audit_entry.action,
      targetModuleId: tc.expected.audit_entry.target_module_id,
      actorId: tc.expected.audit_entry.actor_id,
      actorType: tc.expected.audit_entry.actor_type,
      change: tc.expected.audit_entry.change,
    });
  });

  it("manifest_full_project_name_defaults_to_apcore", () => {
    const tc = CASES.get("manifest_full_project_name_defaults_to_apcore");
    const registry = new Registry();
    const out = new ManifestFullModule(registry).execute();
    expect(out.project_name).toBe(tc.expected.project_name);
  });

  it("health_summary_project_name_agrees_with_manifest_full", () => {
    const tc = CASES.get("health_summary_project_name_agrees_with_manifest_full");
    const registry = new Registry();
    const health = new HealthModule(registry);
    const out = new HealthSummaryModule(health, registry).execute();
    expect(out.project).toEqual({name:tc.expected.project_name, version:null});
  });

  it("system_modules_declare_open_world_false", async () => {
    const tc = CASES.get("system_modules_declare_open_world_false");
    const registry = new Registry();
    const ids = await registerSysModules(registry);
    const systemIds = ids.filter((id) => id.startsWith("system."));
    expect(systemIds.length).toBeGreaterThanOrEqual(tc.expected.at_least);
    for (const id of systemIds) {
      const definition = registry.getDefinition(id);
      expect(definition?.annotations?.openWorld, id).toBe(tc.expected.every_value);
    }
  });

  it("manifest_responses_follow_canonical_schema", async () => {
    const tc = CASES.get("manifest_responses_follow_canonical_schema");
    const registry = new Registry();
    const id = tc.setup.module_id;
    await registry.register(id, module(id), null, { dependencies: [tc.setup.dependency] });
    await registerSysModules(registry);

    const validator = new Ajv2020({ strict: false });
    const entrySchema = schema("sys-manifest-module");
    validator.addSchema(entrySchema);
    const single = new ManifestModule(registry).execute({ module_id: id });
    expect(validator.validate(entrySchema.$id, single), JSON.stringify(validator.errors)).toBe(true);
    expect(single).toMatchObject(tc.expected.entry);

    const full = new ManifestFullModule(registry).execute({ prefix: id, include_schemas: false, include_source_paths: false });
    expect(validator.validate(schema("sys-manifest-full"), full), JSON.stringify(validator.errors)).toBe(true);
    expect(full).toMatchObject({ module_count: 1, modules: [{ ...tc.expected.entry, ...tc.expected.suppressed_fields }] });
  });

  it.each([true, false])("manifest unions live and declared governance annotations when declared is %s", async (declared) => {
    const registry = new Registry();
    const name = "fixture.governance";
    const registered = {
      ...module(name),
      annotations: createAnnotations({ requiresApproval: !declared, destructive: !declared }),
    };
    await registry.register(name, registered, null, { annotations: { requires_approval: declared, destructive: declared } });
    expect(registry.getDefinition(name)?.annotations?.requiresApproval).toBe(declared);
    const single = new ManifestModule(registry).execute({ module_id: name });
    const full = new ManifestFullModule(registry).execute({ prefix: name });
    const annotations = { requires_approval: true, destructive: true };
    expect(single).toMatchObject({ annotations });
    expect(full).toMatchObject({ modules: [{ annotations }] });
  });

  it("config_update_changes_default_execution_timeout", async () => {
    const tc = CASES.get("config_update_changes_default_execution_timeout");
    const config = new Config();
    config.set("executor.default_timeout", tc.setup.initial_default_timeout_ms);
    const app = await createApp({ config, authorizer: new AllowAllAuthorizer(), auditSink: new InMemoryAuditSink(),
      approvalHandler: new InMemoryApprovalHandler("approved"), registerSysModules: true, enableAsyncTasks: false, enableEvents: false, enableMetrics: false,
      schemasDir: "." });
    try {
      await app.registry.register("fixture.timeout", {
        ...module("Fixture"),
        execute: async () => {
          await new Promise((resolve) => setTimeout(resolve, tc.setup.probe_duration_ms));
          return {};
        },
      });
      await expect(app.executor.call("system.control.update_config", tc.action.input)).resolves.toMatchObject({ success: tc.expected.call_success });
      await expect(app.executor.call("fixture.timeout", {})).rejects.toMatchObject({ code: tc.expected.probe_error_code });
    } finally {
      await app.close();
    }
  });

  it("prometheus_usage_exports_calls_total", () => {
    const tc = CASES.get("prometheus_usage_exports_calls_total");
    const usage = new UsageCollector({ maxRecordsPerBucket: 10_000 });
    for (const data of tc.setup.usage_collector_data) {
      for (const [status, count] of Object.entries(data.status_breakdown)) {
        for (let index = 0; index < Number(count); index++) usage.record(data.module_id, "host", 1, status === "success");
      }
    }
    const result = renderPrometheusMetrics(new MetricsCollector(), usage);
    for (const fragment of tc.expected.metrics_endpoint_contains) expect(result).toContain(fragment);
  });

  it.each(["reload_with_path_filter", "reload_module_id_and_filter_conflict"])("%s", async (id) => {
    const tc = CASES.get(id);
    const registry = new Registry();
    for (const name of tc.setup?.registered_modules ?? []) await registry.register(name, module(name));
    const reload = vi.fn(async (_name: string) => ({ outcome: "reloaded" }));
    const ops = new ReloadModule(registry, { reloader: { reload } });
    if (!tc.expected.call_success) {
      await expect(ops.execute(tc.action.input)).rejects.toMatchObject({ code: tc.expected.error_code,
        message: expect.stringContaining(tc.expected.error_message_contains) });
      expect(reload).not.toHaveBeenCalled();
      return;
    }
    await expect(ops.execute(tc.action.input)).resolves.toMatchObject({ success: true, reloaded_modules: tc.expected.reloaded_modules });
    expect(reload.mock.calls.map(([name]) => name).sort()).toEqual([...tc.expected.reloaded_modules].sort());
    for (const name of tc.expected.not_reloaded) expect(reload.mock.calls.map(([actual]) => actual)).not.toContain(name);
  });

  it.each(["startup_fail_on_error_true_raises", "startup_fail_on_error_false_continues"])("%s", async (id) => {
    const tc = CASES.get(id);
    const registry = new Registry();
    const failure = tc.setup.simulated_failure;
    const failingModule = module(failure.module_id);
    await registry.registerInternal(failure.module_id, failingModule);
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      const registration = registerSysModules(registry, { failOnError: tc.action.params.fail_on_error });
      if (tc.expected.raises) {
        await expect(registration).rejects.toBeInstanceOf(SysModuleRegistrationError);
        await expect(registration).rejects.toMatchObject({ code: tc.expected.error_code,
          message: expect.stringContaining(tc.expected.error_includes_module_id) });
      } else {
        const registered = await registration;
        expect(registered.includes("system.manifest.full")).toBe(tc.expected.remaining_modules_registered);
        expect(registered).not.toContain(failure.module_id);
        expect(log).toHaveBeenCalledWith(expect.stringContaining(failure.module_id));
      }
    } finally {
      log.mockRestore();
    }
  });

  it("preserves registration error options through the public ops entry", () => {
    const cause = new Error("registry unavailable");
    const error = new SysModuleRegistrationError("system.health.summary", undefined, { cause, traceId: "trace" });
    expect(error).toMatchObject({
      code: "SYS_MODULE_REGISTRATION_FAILED",
      cause,
      traceId: "trace",
      retryable: false,
    });
  });

  it.each(["error_rate_threshold_moves_only_the_healthy_boundary", "the_error_boundary_stays_at_the_table_value"])("%s", async (id) => {
    const tc = CASES.get(id);
    const registry = new Registry();
    const observed = tc.action.observed;
    const name = observed.module_id;
    await registry.register(name, module(name));
    const metricsCollector = new MetricsCollector();
    for (let index = 0; index < observed.total_calls; index++) {
      const failed = index < observed.error_calls;
      metricsCollector.recordCall(name, failed ? { status: "error", errorCode: "PROBE" } : { status: "success" });
    }
    const health = new HealthModule(registry, { metricsCollector });
    const registryWithHealth = new HealthSummaryModule(health, registry);
    expect(registryWithHealth.execute(tc.action.input)).toMatchObject({ modules: [{ module_id: name, status: tc.expected.module_status }] });
  });
});

it("checks measured health and filtered summaries against both canonical schemas", async () => {
  const fx = JSON.parse(fs.readFileSync(path.resolve(__dirname, "../../../conformance/ops/health_contract.json"), "utf8"));
  const registry = new Registry();
  const metricsCollector = new MetricsCollector();
  const toggleState = new ToggleState();
  for (const row of fx.observations) {
    await registry.register(row.module_id, module(row.module_id));
    if (row.disabled) toggleState.disable(row.module_id);
    for (let i = 0; i < row.calls; i++) {
      metricsCollector.recordCall(row.module_id, i < row.errors
        ? { status: "error", errorCode: row.omit_error_code ? undefined : "PROBE" }
        : { status: "success" });
    }
    for (const code of row.error_events ?? []) metricsCollector.recordError(row.module_id, code);
  }
  const detail = new HealthModule(registry, {metricsCollector, toggleState});
  const summary = new HealthSummaryModule(detail, registry, fx.project.name, fx.project.version);
  const ajv = new Ajv2020({strict:false});
  expect(detail.outputSchema).toEqual(schema("sys-health-module"));
  expect(summary.outputSchema).toEqual(schema("sys-health-summary"));
  const checkDetail = ajv.compile(detail.outputSchema);
  const checkSummary = ajv.compile(summary.outputSchema);
  for (const expected of fx.details) {
    const actual = detail.execute({module_id:expected.module_id});
    expect(checkDetail(actual)).toBe(true);
    expect(actual).toEqual(expected);
  }
  for (const tc of fx.test_cases) {
    const actual = summary.execute(tc.input);
    expect(checkSummary(actual)).toBe(true);
    expect(actual).toEqual(tc.expected);
  }
});
