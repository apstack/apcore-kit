import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { Context, Registry, createIdentity } from "apcore-js";
import {
  HealthModule,
  HealthSummaryModule,
  InMemoryAuditStore,
  ManifestFullModule,
  ToggleFeatureModule,
  ToggleState,
  UpdateConfigModule,
  registerSysModules,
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
  const ctx = Context.create();
  ctx.identity = createIdentity(id, type);
  return ctx;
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

  it.skip("config_update_rejects_empty_path :: Kit restricts extensions.* before value validation", () => {
    expect(CASES.has("config_update_rejects_empty_path")).toBe(true);
  });

  it("config_update_rejects_persisted_toggle_keys", () => {
    const tc = CASES.get("config_update_rejects_persisted_toggle_keys");
    const mod = new UpdateConfigModule({});
    expect(() => mod.execute(tc.action.input)).toThrowError(
      expect.objectContaining({ code: tc.expected.error_code }),
    );
  });

  it("config_update_redacts_configured_keys", () => {
    const tc = CASES.get("config_update_redacts_configured_keys");
    const mod = new UpdateConfigModule(
      { example: { profile: tc.setup.initial_value } },
      { sensitiveKeys: tc.setup.sensitive_keys },
    );
    expect(mod.execute(tc.action.input)).toMatchObject({
      old_value: tc.expected.old_value,
      new_value: tc.expected.new_value,
    });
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
    expect(out.project_name).toBe(tc.expected.project_name);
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

  it.skip("reload/startup/threshold/rust-only cases are covered elsewhere or need unsupported surfaces", () => {
    const unsupported = [
      "manifest_responses_follow_canonical_schema",
      "config_update_changes_default_execution_timeout",
      "prometheus_usage_exports_calls_total",
      "reload_with_path_filter",
      "reload_module_id_and_filter_conflict",
      "startup_fail_on_error_true_raises",
      "startup_fail_on_error_false_continues",
      "rust_register_returns_result",
      "error_rate_threshold_moves_only_the_healthy_boundary",
      "the_error_boundary_stays_at_the_table_value",
    ];
    expect(unsupported.every((id) => CASES.has(id))).toBe(true);
  });
});
