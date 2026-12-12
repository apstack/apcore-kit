import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  Context,
  ErrorCodeRegistry,
  Middleware,
  createAnnotations,
  createIdentity,
  type ModuleDescriptor,
} from "apcore-js";
import {
  ACL,
  ACLAuthorizer,
  CONFIG_ERROR_CODES,
  Config,
  MiddlewareFactoryRegistry,
  PipelineConfigurationError,
  StrategyNotFoundError,
  buildStrategyFromConfig,
  compilePipelineConfig,
  registerConfigErrorCodes,
} from "apcore-kit/config";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CONFORMANCE_CONFIG = path.resolve(__dirname, "../../../conformance/config");

describe("apcore-kit/config host layer", () => {
  it("registers official config error codes via Core host-authorized ErrorCodeRegistry", () => {
    const fixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_CONFIG, "official_layer_error_codes.json"), "utf8"),
    );
    const configCase = fixture.cases.find((c: { layer_id: string }) => c.layer_id === "config");

    const { registry, authority } = ErrorCodeRegistry.withAuthority();
    const token = authority.issue("config");
    registerConfigErrorCodes(registry, token);

    const registered = registry.allCodes;
    for (const code of configCase.expected_codes as string[]) {
      expect(CONFIG_ERROR_CODES).toContain(code);
      expect(registered.has(code)).toBe(true);
    }

    // Untrusted module cannot claim reserved prefixes
    expect(() => registry.register("mod.rogue", new Set(["CONFIG_CUSTOM_ROGUE"]))).toThrow();
  });

  it("satisfies mcp_pipeline_convergence.json conformance fixture", () => {
    const fixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_CONFIG, "mcp_pipeline_convergence.json"), "utf8"),
    );
    for (const tc of fixture.cases) {
      const inp = tc.input;
      const expected = tc.expected;
      if (!expected.ok) {
        try {
          compilePipelineConfig(inp.pipeline_config, {
            governed: inp.governed,
            prebuiltExecutorPresent: inp.prebuilt_executor_present,
          });
          expect.unreachable(`Expected error ${expected.error_code} for case ${tc.id}`);
        } catch (err) {
          if (expected.error_code === "STRATEGY_NOT_FOUND") {
            expect(err).toBeInstanceOf(StrategyNotFoundError);
          } else {
            expect(err).toBeInstanceOf(PipelineConfigurationError);
          }
          expect((err as { code: string }).code).toBe(expected.error_code);
        }
      } else {
        const res = compilePipelineConfig(inp.pipeline_config, {
          governed: inp.governed,
          prebuiltExecutorPresent: inp.prebuilt_executor_present,
        });
        if (expected.warnings_count !== undefined) {
          expect(res.warnings.length).toBe(expected.warnings_count);
        }
        if (expected.prebuilt_precedence !== undefined) {
          expect(res.prebuiltPrecedence).toBe(expected.prebuilt_precedence);
        }
        if (expected.strategy_name !== undefined) {
          expect(res.strategy.name).toBe(expected.strategy_name);
        }
      }
    }

    const built = buildStrategyFromConfig({ strategy: "standard" }, { governed: true });
    expect(built.name).toBe("standard");
  });

  it("enforces two-phase ACLAuthorizer and visibility checks", async () => {
    const acl = new ACL({
      rules: [
        {
          callers: ["role:analyst"],
          targets: ["math.*"],
          effect: "allow",
          conditions: { roles: ["analyst"], arguments: { has_none_of: ["forbidden"] } },
        },
        {
          callers: ["role:admin"],
          targets: ["admin.*"],
          effect: "allow",
        },
      ],
      defaultEffect: "deny",
    });
    const authorizer = new ACLAuthorizer(acl);

    const analystCtx = new Context(
      "0123456789abcdef0123456789abcdef",
      "role:analyst",
      [],
      null,
      createIdentity("alice", "user", ["analyst"]),
    );
    const guestCtx = new Context(
      "fedcba9876543210fedcba9876543210",
      "role:guest",
      [],
      null,
      createIdentity("bob", "user", ["guest"]),
    );

    const mathDesc = {
      moduleId: "math.add",
      name: "math.add",
      description: "Add",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
    } as unknown as ModuleDescriptor;
    const adminDesc = {
      moduleId: "admin.purge",
      name: "admin.purge",
      description: "Purge",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
    } as unknown as ModuleDescriptor;

    // Phase 1: argument-scoped rule returns allow_conditional
    const pre = await authorizer.authorize({
      moduleId: "math.add",
      moduleVersion: "1.0.0",
      annotations: createAnnotations({}),
      context: analystCtx,
      phase: "pre_execute",
      inputs: null,
      canonicalArgsDigest: null,
      callerId: analystCtx.callerId,
    });
    expect(pre.verdict).toBe("allow_conditional");

    // Phase 2: allowed argument key passes; disallowed argument key denies
    const postOk = await authorizer.authorize({
      moduleId: "math.add",
      moduleVersion: "1.0.0",
      annotations: createAnnotations({}),
      context: analystCtx,
      phase: "post_validation",
      inputs: { x: 42 },
      canonicalArgsDigest: null,
      callerId: analystCtx.callerId,
    });
    expect(postOk.verdict).toBe("allow");

    const postDeny = await authorizer.authorize({
      moduleId: "math.add",
      moduleVersion: "1.0.0",
      annotations: createAnnotations({}),
      context: analystCtx,
      phase: "post_validation",
      inputs: { forbidden: true },
      canonicalArgsDigest: null,
      callerId: analystCtx.callerId,
    });
    expect(postDeny.verdict).toBe("deny");

    // Visibility checks
    expect(authorizer.checkVisibility("math.add", mathDesc, analystCtx)).toMatchObject({
      visible: true,
      accessHint: "conditional",
    });
    expect(authorizer.checkVisibility("admin.purge", adminDesc, guestCtx)).toMatchObject({
      visible: false,
      accessHint: "denied",
    });
  });

  it("supports decoupled MiddlewareFactoryRegistry and Config bus defaults", () => {
    class DummyMiddleware extends Middleware {
      readonly tag: string;
      constructor(tag: string) {
        super(50);
        this.tag = tag;
      }
    }

    const reg = new MiddlewareFactoryRegistry();
    reg.register("dummy", (params) => new DummyMiddleware(String(params.tag ?? "default")));
    expect(reg.listTypes()).toEqual(["dummy"]);

    const chain = reg.buildChain([{ type: "dummy", tag: "alpha" }]);
    expect(chain).toHaveLength(1);
    expect((chain[0] as DummyMiddleware).tag).toBe("alpha");
    expect(() => reg.build({ type: "missing" })).toThrow();

    const cfg = new Config({ version: "2.1.0", project: { name: "demo" } });
    expect(cfg.get("project.name")).toBe("demo");
    expect(cfg.get("executor.default_timeout")).toBe(30_000);
  });

  it("evaluates canonical arguments predicates (has_key, has_all_keys, has_none_of), delegation scopes ceiling, and approval", async () => {
    const acl = new ACL({
      rules: [
        {
          callers: ["role:ops"],
          targets: ["db.query"],
          effect: "allow",
          approval: "required",
          conditions: {
            arguments: { has_key: ["query"], has_none_of: ["drop_table"] },
            scopes: ["db:read"],
          },
        },
        {
          callers: ["role:ops"],
          targets: ["db.export"],
          effect: "allow",
          conditions: {
            arguments: { has_all_keys: ["format", "table"] },
            scopes: ["db:read"],
          },
        },
      ],
      defaultEffect: "deny",
    });
    const authorizer = new ACLAuthorizer(acl);

    const parent = createIdentity("user-1", "user", ["ops"], {}, { scopes: ["db:read", "db:write"] });
    const delegate = createIdentity("agent-1", "agent", ["ops"], {}, { scopes: ["db:read"], onBehalfOf: parent });
    const limitedParent = createIdentity("user-2", "user", ["ops"], {}, { scopes: ["other:read"] });
    const limitedDelegate = createIdentity("agent-2", "agent", ["ops"], {}, { scopes: ["other:read"], onBehalfOf: limitedParent });

    const okCtx = new Context("0123456789abcdef0123456789abcdef", "role:ops", [], null, delegate);
    const badScopeCtx = new Context("fedcba9876543210fedcba9876543210", "role:ops", [], null, limitedDelegate);

    // Valid delegated scope + valid args -> require_approval
    const okDecision = await authorizer.authorize({
      moduleId: "db.query",
      moduleVersion: "1.0.0",
      annotations: createAnnotations({}),
      context: okCtx,
      phase: "post_validation",
      inputs: { query: "SELECT 1" },
      canonicalArgsDigest: null,
      callerId: "role:ops",
    });
    expect(okDecision.verdict).toBe("require_approval");
    expect(okDecision.approvalRequired).toBe(true);

    // Forbidden key -> deny
    const dropDecision = await authorizer.authorize({
      moduleId: "db.query",
      moduleVersion: "1.0.0",
      annotations: createAnnotations({}),
      context: okCtx,
      phase: "post_validation",
      inputs: { query: "SELECT 1", drop_table: true },
      canonicalArgsDigest: null,
      callerId: "role:ops",
    });
    expect(dropDecision.verdict).toBe("deny");

    // Parent lacks db:read -> delegation intersection ceiling denies
    const scopeDenied = await authorizer.authorize({
      moduleId: "db.query",
      moduleVersion: "1.0.0",
      annotations: createAnnotations({}),
      context: badScopeCtx,
      phase: "post_validation",
      inputs: { query: "SELECT 1" },
      canonicalArgsDigest: null,
      callerId: "role:ops",
    });
    expect(scopeDenied.verdict).toBe("deny");

    // has_all_keys check
    const exportOk = await authorizer.authorize({
      moduleId: "db.export",
      moduleVersion: "1.0.0",
      annotations: createAnnotations({}),
      context: okCtx,
      phase: "post_validation",
      inputs: { format: "csv", table: "orders" },
      canonicalArgsDigest: null,
      callerId: "role:ops",
    });
    expect(exportOk.verdict).toBe("allow");

    const exportMiss = await authorizer.authorize({
      moduleId: "db.export",
      moduleVersion: "1.0.0",
      annotations: createAnnotations({}),
      context: okCtx,
      phase: "post_validation",
      inputs: { format: "csv" },
      canonicalArgsDigest: null,
      callerId: "role:ops",
    });
    expect(exportMiss.verdict).toBe("deny");

    // P0: scope-enabled identity MUST be denied by first matching unscoped allow AND by default_effect='allow'
    const unscopedAcl = new ACL({
      rules: [
        { callers: ["role:ops"], targets: ["open.*"], effect: "allow" },
        { callers: ["role:ops"], targets: ["open.*"], effect: "allow", conditions: { scopes: ["db:read"] } },
      ],
      defaultEffect: "allow",
    });
    expect(unscopedAcl.checkAccess("role:ops", "open.read", okCtx, {}).access).toBe("deny");
    expect(unscopedAcl.checkAccess("role:ops", "other.read", okCtx, {}).access).toBe("deny");

    // P0: leading `$not` pattern array negation (`acl_evaluation.json`)
    const notAcl = new ACL({
      rules: [{ callers: ["$not", "banned_user"], targets: ["*"], effect: "allow" }],
      defaultEffect: "deny",
    });
    expect(notAcl.checkAccess("good_user", "any").access).toBe("allow");
    expect(notAcl.checkAccess("banned_user", "any").access).toBe("deny");

    // P0: whole-tree precheck prevents sibling short-circuit from masking malformed condition
    const malformedDenyAcl = new ACL({
      rules: [
        {
          callers: ["*"],
          targets: ["*"],
          effect: "deny",
          conditions: { $or: [{ roles: ["nonexistent_role"] }, { bogus_predicate: 123 }] },
        },
      ],
      defaultEffect: "allow",
    });
    expect(malformedDenyAcl.checkAccess("user-a", "any").access).toBe("deny");

    // P0: unevaluable approval:required rule preserves pending approval onto later fallback allow rule
    const pendingApprovalAcl = new ACL({
      rules: [
        {
          callers: ["role:ops"],
          targets: ["pay.*"],
          effect: "allow",
          approval: "required",
          conditions: { arguments: { has_key: ["amount"] } },
        },
        {
          callers: ["role:ops"],
          targets: ["pay.*"],
          effect: "allow",
        },
      ],
      defaultEffect: "deny",
    });
    const pendingRes = pendingApprovalAcl.checkAccess("role:ops", "pay.charge", Context.create(), null);
    expect(pendingRes.access).toBe("allow");
    expect(pendingRes.approvalRequired).toBe(true);

    // P1: pipeline.configure fail-fast rejects unknown step & unknown fields naming all offending keys
    expect(() =>
      compilePipelineConfig({
        strategy: "standard",
        configure: { nonexistent_step: { timeout_ms: 500 } },
      } as never),
    ).toThrow(/nonexistent_step/);
    expect(() =>
      compilePipelineConfig({
        strategy: "standard",
        configure: { input_validation: { requires: ["context"], provides: ["x"] } },
      } as never),
    ).toThrow(/provides.*requires|requires.*provides/);

    // P1: Config.pathTypedKeys matches canonical fixture
    const pathFixture = JSON.parse(
      fs.readFileSync(path.join(CONFORMANCE_CONFIG, "config_path_typed_keys.json"), "utf8"),
    );
    expect(Config.pathTypedKeys()).toEqual(new Set(pathFixture.path_typed_keys));
  });
});
