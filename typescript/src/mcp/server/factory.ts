/**
 * MCPServerFactory - Creates and configures MCP Server instances.
 *
 * Responsible for:
 * - Creating low-level MCP Server instances with capabilities
 * - Building MCP Tool objects from apcore module descriptors
 * - Registering tools/list and tools/call request handlers
 */

import { requireExactRuntime } from "../../internal/exact-numbers.js";
import { observeStdioWork } from "./stdio-output.js";
import { Server as ModernMcpServer, type JSONObject } from "@modelcontextprotocol/server";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { registerApplicationHandler, type ApplicationServer, type HandlerExtra } from "./handler-registration.js";
import { MultiRoundContinuations, rejectUnexpectedMultiRound, type MultiRoundOptions } from "./multi-round.js";
import { observeStructuredProtocol, supportsStructuredOutput, addStructuredOutput } from "./structured-output.js";
import {
  ListToolsRequestSchema,
  CallToolRequestSchema,
  ErrorCode,
  McpError,
  ListResourcesRequestSchema,
  ReadResourceRequestSchema,
  ListResourceTemplatesRequestSchema,
} from "@modelcontextprotocol/sdk/types.js";
import type {
  Tool,
  CallToolResult,
  Resource,
  ResourceTemplate,
  ReadResourceResult,
} from "@modelcontextprotocol/sdk/types.js";

import { ARTIFACT_URI_PREFIX, projectArtifactLinks, type ArtifactOutputDeclaration, type MCPArtifactStore } from "../artifacts.js";
import { getCurrentIdentity } from "../auth/storage.js";
import { AnnotationMapper } from "../adapters/annotations.js";
import type { Registry, ModuleDescriptor, JsonSchema } from "../types.js";
import type { ExecutionRouter } from "./router.js";
import type { HandleCallExtra } from "./router.js";
import { buildTraceparent } from "./trace-context.js";
import { APCORE_META_TOOL_PREFIX, AsyncTaskBridge, META_TOOL_NAMES } from "./async-task-bridge.js";
import { ApprovalBridge } from "./approval-bridge.js";
import { approvalPrincipal, isApprovalResumeToken } from "../adapters/approval.js";
import { enableApprovalReplies, type ApprovalReplyCapture, type PendingApprovalReply } from "../approval-reply.js";
import {
  isMarkdownAvailable,
  primeMarkdownToolkit,
  renderModuleMarkdownSync,
} from "../markdown.js";
import {
  isSystemReadModule,
  parseSystemResourceUri,
  systemResourceAcceptsQueryParam,
  systemResourceUri,
  systemResourceUriTemplate,
  SYSTEM_STATIC_RESOURCE_MODULES,
  SYSTEM_TEMPLATE_RESOURCE_MODULES,
} from "./system-surface.js";
import type { ManagementSurfaces } from "./system-surface.js";
export type { ManagementSurfaces } from "./system-surface.js";

/** Metadata keys for AI intent annotations appended to tool descriptions. */
const AI_INTENT_KEYS = ["x-when-to-use", "x-when-not-to-use", "x-common-mistakes", "x-workflow-hints"] as const;

/**
 * Vendor identifier for the `system.*` management-surface MCP extension
 * (apstack/apcore-mcp#16, phase A — SEP-2133 unofficial extension).
 * Stable from first publication per SEP-2133.
 */
const MANAGEMENT_EXTENSION_ID = "org.apstack/management";
const APPROVAL_PREFLIGHT_EXTENSION_ID = "org.apstack/approval-preflight";

/**
 * PROTOCOL_SPEC version advertised alongside the management extension.
 * Sourced from `apcore/PROTOCOL_SPEC.md` ("> Version: 1.30.0") at the time
 * this was written — update alongside that document.
 */
const MANAGEMENT_EXTENSION_PROTOCOL_VERSION = "1.30.0";

/** Options for filtering when building tools from a registry. */
export interface BuildToolsOptions {
  tags?: string[] | null;
  prefix?: string | null;
  /** Retained for compatibility; MCP schemas always preserve the runtime contract. */
  strict?: boolean;
  registry?: Registry;
}

/** Options for building a single MCP tool. */
export interface BuildToolOptions {
  /** Retained for compatibility; MCP schemas always preserve the runtime contract. */
  strict?: boolean;
  /** Retained for compatibility; OpenAI strict schema export is not used by MCP. */
  registry?: Registry;
}

/** Constructor options for {@link MCPServerFactory}. */
export interface MCPServerFactoryOptions {
  /**
   * When `true`, MCP `Tool.description` is rendered as canonical
   * apcore-toolkit Markdown (title, description, parameters, returns,
   * behavior table, tags, examples) instead of the plain one-line
   * description. LLMs select tools primarily from this string —
   * Markdown packs more decision-relevant signal per token.
   *
   * Callers MUST `await MCPServerFactory.prepare()` before invoking
   * `buildTool`/`buildTools` so the toolkit module is primed; without
   * priming, the factory falls back to the plain description with a
   * one-time warning.
   */
  richDescription?: boolean;
  artifactStore?: MCPArtifactStore;
  multiRound?: MultiRoundOptions;
}

function outputSchemaForTool(descriptor: ModuleDescriptor): Tool["outputSchema"] {
  return descriptor.outputSchema.type === "object" && !AsyncTaskBridge.isAsyncModuleDescriptor(descriptor)
    ? descriptor.outputSchema as Tool["outputSchema"]
    : undefined;
}

export class MCPServerFactory {
  private readonly _annotationMapper: AnnotationMapper;
  private readonly _richDescription: boolean;
  private readonly _artifactStore: MCPArtifactStore | undefined;
  private readonly _multiRound: MultiRoundContinuations | undefined;
  private readonly _toolSources = new WeakMap<Tool, { moduleId: string; versionHint?: string }>();
  private _warnedToolkitMissing = false;

  constructor(options: MCPServerFactoryOptions = {}) {
    this._annotationMapper = new AnnotationMapper();

    this._richDescription = options.richDescription ?? false;
    this._artifactStore = options.artifactStore;
    this._multiRound = options.multiRound ? new MultiRoundContinuations(options.multiRound) : undefined;
  }

  /**
   * Asynchronously prime the apcore-toolkit module so subsequent
   * synchronous `buildTool`/`buildTools` calls can render Markdown
   * descriptions. Safe (and cheap) to call when `richDescription` is
   * disabled — just a no-op probe.
   *
   * Returns whether the Toolkit Markdown formatter loaded successfully.
   */
  static async prepare(): Promise<boolean> {
    return primeMarkdownToolkit();
  }

  /** Whether this factory renders `Tool.description` as Markdown. */
  get richDescription(): boolean {
    return this._richDescription;
  }

  /**
   * Create a low-level MCP Server instance.
   *
   * @param name - Server name (default: "apcore-mcp")
   * @param version - Server version (default: "0.1.0")
   * @returns A configured Server instance with tools capability
   */
  createServer(
    name: string = "apcore-mcp",
    version: string = "0.1.0",
    managementSurfaces?: ManagementSurfaces | null,
    asyncBridge?: AsyncTaskBridge | null,
  ): Server {
    const server = new Server({ name, version }, { capabilities: this._capabilities(name, managementSurfaces, asyncBridge) });
    observeStructuredProtocol(server);
    observeStdioWork(server);
    return server;
  }

  /** Create a server to serve one modern HTTP exchange. */
  createModernServer(
    name: string,
    version: string,
    managementSurfaces?: ManagementSurfaces | null,
    asyncBridge?: AsyncTaskBridge | null,
  ): ModernMcpServer {
    return new ModernMcpServer({ name, version }, {
      capabilities: this._capabilities(name, managementSurfaces, asyncBridge),
      inputRequired: this._multiRound ? { maxRounds: this._multiRound.maxRounds } : undefined,
      requestState: {
        verify: token => {
          if (!this._multiRound) throw new Error("No multi-round operation configured");
          this._multiRound.verifyState(token);
        },
      },
    });
  }

  private async _preflight(
    method: "tools/call" | "resources/read",
    key: string,
    params: Record<string, unknown>,
    extra: HandlerExtra,
    target?: readonly [moduleId: string, version: string | null],
  ) {
    if (this._multiRound?.has(method, key)) {
      return this._multiRound.run(method, key, params, getCurrentIdentity(), extra, target);
    }
    rejectUnexpectedMultiRound(extra);
  }

  private _capabilities(
    name: string,
    managementSurfaces?: ManagementSurfaces | null,
    asyncBridge?: AsyncTaskBridge | null,
  ) {
    // [D10-002] Cross-language parity: the spec mandates a non-empty name
    // no longer than 255 chars. Python and Rust both throw on violation
    // before constructing the underlying Server.
    if (!name || name.length > 255) {
      throw new Error(
        `Server name must be non-empty and ≤255 chars, got ${name?.length ?? 0}`,
      );
    }
    // Advertise listChanged: true so MCP clients receive
    // notifications/tools/list_changed and notifications/resources/list_changed
    // when the registry mutates at runtime. Python's build_init_options and
    // Rust's MCPServerFactory::build_init_options both set this to true;
    // the TS factory previously passed empty objects, breaking dynamic-tool
    // registration on TS-hosted servers. [A-D-004]
    const capabilities: {
      tools: { listChanged: boolean };
      resources: { listChanged: boolean };
      extensions?: Record<string, JSONObject>;
    } = {
      tools: { listChanged: true },
      resources: { listChanged: true },
    };
    const extensions: Record<string, JSONObject> = {};

    // apstack/apcore-mcp#16 phase A: advertise the unofficial
    // `org.apstack/management` extension (SEP-2133) ONLY when at
    // least one management surface is actually reachable. `surfaces` lists
    // only the ones that are true — a server MUST NOT advertise a surface
    // with nothing registered under it. This is metadata only: a client
    // that ignores it still reaches every management resource/tool through
    // ordinary `resources/read` / `tools/call`, subject only to ACL and
    // approval (the extension is not a gate — PROTOCOL_SPEC §6.6.3).
    if (managementSurfaces) {
      const surfaces = (
        ["health", "usage", "manifest", "control"] as const
      ).filter((key) => managementSurfaces[key]);
      if (surfaces.length > 0) {
        extensions[MANAGEMENT_EXTENSION_ID] = {
          surfaces,
          protocolVersion: MANAGEMENT_EXTENSION_PROTOCOL_VERSION,
        };
      }
    }
    if (asyncBridge?.supportsPreview) {
      extensions[APPROVAL_PREFLIGHT_EXTENSION_ID] = {
        toolListApproval: "static",
        previewTool: META_TOOL_NAMES.PREVIEW,
      };
    }
    if (Object.keys(extensions).length > 0) capabilities.extensions = extensions;

    return capabilities;
  }

  /**
   * Build an MCP Tool object from an apcore module descriptor.
   *
   * Maps descriptor fields to MCP Tool format:
   * - name = descriptor.moduleId
   * - description = descriptor.description
   * - inputSchema = independent copy of the runtime input schema
   * - annotations = mapped from AnnotationMapper with camelCase keys
   */
  buildTool(descriptor: ModuleDescriptor, _options?: BuildToolOptions): Tool {
    if (!descriptor.moduleId || typeof descriptor.moduleId !== "string") {
      throw new Error("ModuleDescriptor.moduleId is required and must be a string");
    }
    // Reject reserved __apcore_ prefix at the symbol boundary, not just
    // the bulk path. Direct callers (extensions, plugins, tests) would
    // otherwise produce a poisoned Tool that shadows the async-task
    // meta-tools. Python rejects at this same boundary; TS now does too.
    // [A-D-009]
    if (descriptor.moduleId.startsWith(APCORE_META_TOOL_PREFIX)) {
      throw new Error(
        `Reserved module id: "${descriptor.moduleId}". Module ids starting with ` +
          `"${APCORE_META_TOOL_PREFIX}" are reserved for apcore-mcp meta-tools.`,
      );
    }
    if (descriptor.description !== undefined && descriptor.description !== null && typeof descriptor.description !== "string") {
      throw new Error("ModuleDescriptor.description must be a string");
    }

    // NOTE: TypeScript uses AnnotationMapper.toMcpAnnotations() directly,
    // while Python uses SchemaExporter.export_mcp() for the same mapping.
    // Both produce identical output. If annotation logic changes, update both paths.
    const mcpAnnotations = this._annotationMapper.toMcpAnnotations(
      descriptor.annotations,
    );

    // Preserve the runtime input contract. OpenAI strict projection changes
    // optionality/nullability and must not be used for MCP discovery.
    requireExactRuntime(descriptor);
    const sourceSchema = descriptor.inputSchema ?? {};
    if (typeof sourceSchema !== "object" || Array.isArray(sourceSchema)) {
      throw new Error("MCP input schema must be an object");
    }
    const convertedSchema: JsonSchema = structuredClone(sourceSchema);
    if (Object.keys(convertedSchema).length === 0) convertedSchema.properties = {};
    const rootType = convertedSchema.type;
    const validTypes = ["object", "array", "string", "number", "integer", "boolean", "null"];
    const objectUnion = Array.isArray(rootType) && rootType.includes("object")
      && rootType.every(member => typeof member === "string" && validTypes.includes(member))
      && new Set(rootType).size === rootType.length;
    if (rootType !== undefined && rootType !== "object" && !objectUnion) {
      throw new Error("MCP input schema must allow an object root");
    }
    convertedSchema.type = "object";

    const hasApproval = this._annotationMapper.hasRequiresApproval(descriptor.annotations);

    // Resolve display overlay fields (§5.13)
    const metadata = descriptor.metadata ?? {};
    const display = (metadata.display as Record<string, unknown>) ?? {};
    const mcpDisplay = (display.mcp as Record<string, unknown>) ?? {};

    const toolName: string = (mcpDisplay.alias as string) || descriptor.moduleId;
    // Description resolution chain:
    //   1. Operator-typed `display.mcp.description` (hard override).
    //   2. apcore-toolkit `formatModule({ style: "markdown" })` when
    //      `richDescription` is on AND the toolkit is primed — packs
    //      structured tool metadata (parameters, returns, behavior
    //      table, examples) into the description string the LLM reads.
    //   3. Plain `descriptor.description`.
    let description: string;
    if (mcpDisplay.description) {
      description = mcpDisplay.description as string;
    } else if (this._richDescription && isMarkdownAvailable()) {
      const md = renderModuleMarkdownSync(descriptor);
      description = md ?? descriptor.description;
    } else {
      if (this._richDescription && !isMarkdownAvailable() && !this._warnedToolkitMissing) {
        this._warnedToolkitMissing = true;
        console.warn(
          "MCPServerFactory: richDescription=true but the Toolkit formatter is not " +
            "available. Call `await MCPServerFactory.prepare()` during startup. " +
            "Falling back to plain descriptions.",
        );
      }
      description = descriptor.description;
    }

    // Append guidance if present (AI usage hints)
    const guidance = mcpDisplay.guidance as string | undefined;
    if (guidance) {
      description = `${description}\n\nGuidance: ${guidance}`;
    }

    // Append legacy x- AI intent metadata for backward compatibility
    const intentParts: string[] = [];
    for (const key of AI_INTENT_KEYS) {
      const val = metadata[key];
      if (val && typeof val === "string") {
        const label = key.replace("x-", "").replace(/-/g, " ").replace(/\b\w/g, c => c.toUpperCase());
        intentParts.push(`${label}: ${val}`);
      }
    }
    if (intentParts.length > 0) {
      description += "\n\n" + intentParts.join("\n");
    }

    const tool: Tool = {
      name: toolName,
      description,
      inputSchema: convertedSchema as Tool["inputSchema"],
      annotations: {
        readOnlyHint: mcpAnnotations.readOnlyHint,
        destructiveHint: mcpAnnotations.destructiveHint,
        idempotentHint: mcpAnnotations.idempotentHint,
        openWorldHint: mcpAnnotations.openWorldHint,
      },
    };

    const outputSchema = outputSchemaForTool(descriptor);
    if (outputSchema !== undefined) tool.outputSchema = structuredClone(outputSchema);

    const hasStreaming = descriptor.annotations?.streaming === true;

    if (hasApproval || hasStreaming) {
      const meta: Record<string, unknown> = {};
      if (hasApproval) {
        meta.requiresApproval = true;
      }
      if (hasStreaming) {
        meta.streaming = true;
      }
      (tool as Tool & { _meta?: Record<string, unknown> })._meta = meta;
    }

    const hint = metadata.versionHint;
    this._toolSources.set(tool, {
      moduleId: descriptor.moduleId,
      versionHint: typeof hint === "string" ? hint : undefined,
    });
    return tool;
  }

  /**
   * Build an array of MCP Tool objects from all modules in a registry.
   *
   * Iterates over registry.list(), gets each definition, and builds tools.
   * Skips modules that return null definitions or throw errors (with console.warn).
   *
   * Reserved: module ids starting with `__apcore_` collide with the async
   * task bridge meta-tool namespace and are rejected with a console.error.
   *
   * Read-only `system.*` management modules (`system.health.*`,
   * `system.usage.*`, `system.manifest.*`) are excluded — PROTOCOL_SPEC
   * §6.6.2 classifies them as Observability/Introspection resources, not
   * tools (apstack/apcore-mcp#15). They are served instead via
   * {@link registerResourceHandlers}. `system.control.*` write modules are
   * unaffected and still become tools.
   */
  buildTools(registry: Registry, options?: BuildToolsOptions): Tool[] {
    const tools: Tool[] = [];
    const moduleIds = registry.list({
      tags: options?.tags ?? null,
      prefix: options?.prefix ?? null,
    });

    for (const moduleId of moduleIds) {
      if (isSystemReadModule(moduleId)) {
        continue;
      }
      if (moduleId.startsWith(APCORE_META_TOOL_PREFIX)) {
        throw new Error(
          `Reserved module id "${moduleId}" — ids prefixed with ` +
            `"${APCORE_META_TOOL_PREFIX}" are reserved for apcore-mcp meta-tools.`,
        );
      }
      try {
        const descriptor = registry.getDefinition(moduleId);
        if (descriptor === null) {
          console.warn(
            `Skipping module "${moduleId}": getDefinition returned null`,
          );
          continue;
        }
        tools.push(this.buildTool(descriptor, { strict: options?.strict, registry }));
      } catch (error) {
        console.warn(
          `Skipping module "${moduleId}": ${error instanceof Error ? error.message : String(error)}`,
        );
      }
    }

    return tools;
  }

  /**
   * Merge the four async-task meta-tools onto an existing tool list. Called
   * after `buildTools()` when an `AsyncTaskBridge` is active so meta-tools
   * are advertised via `tools/list`.
   */
  attachAsyncMetaTools(tools: Tool[], bridge: AsyncTaskBridge | undefined): Tool[] {
    if (!bridge || !bridge.enabled) return tools;
    const metaTools = bridge.buildMetaTools().map((mt) => ({
      name: mt.name,
      description: mt.description,
      inputSchema: mt.inputSchema as Tool["inputSchema"],
      annotations: {
        readOnlyHint: false,
        destructiveHint: false,
        idempotentHint: true,
        openWorldHint: false,
      },
    })) as Tool[];
    return [...tools, ...metaTools];
  }

  /**
   * Register resources/list, resources/templates/list, and resources/read
   * handlers for both documented modules and the `system.*` management
   * surface.
   *
   * - resources/list: `docs://{module_id}` for every module with a
   *   non-null `documentation` field, PLUS `apcore://{module_id}` for the
   *   three parameterless read-only management modules
   *   ({@link SYSTEM_STATIC_RESOURCE_MODULES}) — only when registered.
   * - resources/templates/list: `apcore://{module_id}/{module_id_param}`
   *   for the three per-module read-only management modules
   *   ({@link SYSTEM_TEMPLATE_RESOURCE_MODULES}) — only when registered,
   *   and only registered at all when at least one is present.
   * - resources/read: resolves `docs://` through the caller-aware backend,
   *   and `apcore://` management URIs by parsing the module id + params
   *   ({@link parseSystemResourceUri}) and calling `router.handleCall()` —
   *   the SAME ACL/approval/audit pipeline as `tools/call`. Management
   *   resources are NEVER read by calling the module or a collector
   *   directly (apstack/apcore-mcp-typescript#9): that would bypass
   *   ACL, approval and audit.
   *
   * @param server - The MCP Server to register handlers on
   * @param registry - Registry to discover modules with documentation and
   *   management modules
   * @param router - Required to serve `apcore://system.*` resources (they
   *   are module invocations); omit only when no `system.*` read module is
   *   registered — attempting to read one without a router throws.
   */
  registerResourceHandlers(
    server: ApplicationServer,
    registry: Registry,
    router?: ExecutionRouter,
  ): void {
    if (!(server instanceof ModernMcpServer)) observeStdioWork(server);
    // Build a map of module_id -> documentation for modules with docs
    const docsMap = new Map<string, string>();
    const moduleIds = registry.list();

    for (const moduleId of moduleIds) {
      try {
        const descriptor = registry.getDefinition(moduleId);
        if (descriptor?.documentation) {
          docsMap.set(moduleId, descriptor.documentation);
        }
      } catch {
        // Skip modules that throw errors
      }
    }

    // `system.*` management surface — classification is by module_id ONLY
    // (no separate switch/env var), over the same canonical id set
    // isSystemReadModule() removes from `tools/list`, so the two can never
    // disagree about which modules leave one surface for the other. A module
    // id is included here iff registry.list() actually returned it, so
    // `sys_modules.enabled = false` (nothing registered) yields none of
    // this, exactly like the docs:// resources above.
    const registeredIds = new Set(moduleIds);
    const staticResourceIds: string[] = SYSTEM_STATIC_RESOURCE_MODULES.filter((id) =>
      registeredIds.has(id),
    );
    const templateResourceIds: string[] = SYSTEM_TEMPLATE_RESOURCE_MODULES.filter((id) =>
      registeredIds.has(id),
    );
    const allSystemResourceIds = new Set<string>([...staticResourceIds, ...templateResourceIds]);

    // Handle resources/list requests
    registerApplicationHandler(server, "resources/list", ListResourcesRequestSchema, async () => {
      const resources: Resource[] = [];
      const resolve = router?.discoveryResolver?.();
      for (const moduleId of docsMap.keys()) {
        if (resolve && !resolve(moduleId)?.documentation) continue;
        resources.push({
          uri: `docs://${moduleId}`,
          name: `${moduleId} documentation`,
          mimeType: "text/plain",
        });
      }
      for (const moduleId of staticResourceIds) {
        resources.push({
          uri: systemResourceUri(moduleId),
          name: moduleId,
          mimeType: "application/json",
        });
      }
      return { resources };
    });

    // Handle resources/templates/list requests — only registered when at
    // least one per-module management module is present, so a client that
    // never enables system modules sees no templates capability surprise.
    if (templateResourceIds.length > 0) {
      registerApplicationHandler(server, "resources/templates/list", ListResourceTemplatesRequestSchema, async () => {
        const resourceTemplates: ResourceTemplate[] = templateResourceIds.map((moduleId) => ({
          uriTemplate: systemResourceUriTemplate(moduleId),
          name: moduleId,
          mimeType: "application/json",
        }));
        return { resourceTemplates };
      });
    }

    // Handle resources/read requests
    registerApplicationHandler(server, "resources/read", ReadResourceRequestSchema, async (request, extra) => {
      const uri = request.params.uri;
      const artifactStore = this._artifactStore;
      if (artifactStore && uri.startsWith(ARTIFACT_URI_PREFIX)) {
        const read = () => artifactStore.read(uri, getCurrentIdentity());
        let artifact = read();
        if (artifact === null) throw new McpError(ErrorCode.InvalidParams, "Artifact not found");
        const round = await this._preflight("resources/read", uri, request.params, extra);
        if (round && "resultType" in round) return round;
        if (round) artifact = read();
        if (!artifact) throw new McpError(ErrorCode.InvalidParams, "Artifact not found");
        return { contents: [{ uri, ...artifact }] };
      }


      // apcore://system.* management resources — dispatch through the
      // ExecutionRouter so ACL, approval, audit events, and redaction all
      // apply exactly as they do for tools/call.
      const parsed = parseSystemResourceUri(uri);
      if (parsed !== null) {
        if (!allSystemResourceIds.has(parsed.moduleId)) {
          throw new Error(`Resource not found: ${uri}`);
        }
        if (!router) {
          throw new Error(
            `Cannot read management resource "${uri}": registerResourceHandlers() ` +
              "was not given an ExecutionRouter.",
          );
        }

        const isTemplateModule = templateResourceIds.includes(parsed.moduleId);
        const hasModuleIdParam = typeof parsed.args.module_id === "string";
        if (isTemplateModule && !hasModuleIdParam) {
          throw new Error(
            `Resource URI "${uri}" is missing the required "module_id" path segment`,
          );
        }
        if (!isTemplateModule && hasModuleIdParam) {
          throw new Error(`Resource URI "${uri}" does not accept a module_id path segment`);
        }
        const unsupportedParams = Object.keys(parsed.args).filter((key) => {
          if (key === "module_id") return false;
          return !systemResourceAcceptsQueryParam(parsed.moduleId, key);
        });
        if (unsupportedParams.length > 0) {
          throw new Error(
            `Resource URI "${uri}" has unsupported parameter(s): ${unsupportedParams.join(", ")}`,
          );
        }

        const resolve = this._multiRound?.has("resources/read", uri) ? router.discoveryResolver?.() : undefined;
        const callable = resolve?.(parsed.moduleId);
        if (resolve && !callable) throw new McpError(ErrorCode.InvalidParams, "Resource not found");
        const round = await this._preflight("resources/read", uri, request.params, extra,
          [parsed.moduleId, callable?.version ?? null]);
        if (round && "resultType" in round) return round;

        // Forward the authenticated identity (when present) so ACL
        // `conditions` (identity_types/roles) evaluate the same way they
        // would for an equivalent tools/call. Mirrors the identity
        // propagation in registerHandlers()'s CallToolRequestSchema path.
        const handleCallExtra: HandleCallExtra = {
          signal: extra?.signal,
          sessionId: (extra as { sessionId?: string } | undefined)?.sessionId,
        };
        try {
          const { getCurrentIdentity } = await import("../auth/storage.js");
          const identity = getCurrentIdentity();
          if (identity !== null) {
            (handleCallExtra as HandleCallExtra & { identity?: unknown }).identity = identity;
          }
        } catch {
          // auth module not available — skip silently (auth is optional).
        }

        const [content, isError] = await router.handleCall(
          parsed.moduleId,
          parsed.args,
          handleCallExtra,
        );
        if (isError) {
          throw new Error(content[0]?.text ?? `Failed to read resource: ${uri}`);
        }
        const result: ReadResourceResult = {
          contents: [
            {
              uri,
              text: content[0]?.text ?? "",
              mimeType: "application/json",
            },
          ],
        };
        return result;
      }

      // docs://{module_id}
      const prefix = "docs://";
      if (!uri.startsWith(prefix)) {
        throw new Error(`Unsupported URI scheme: ${uri}`);
      }
      const moduleId = uri.slice(prefix.length);
      const resolve = router?.discoveryResolver?.();
      const descriptor = docsMap.has(moduleId) ? resolve?.(moduleId) : undefined;
      let documentation = resolve ? descriptor?.documentation : docsMap.get(moduleId);
      if (!documentation) {
        throw new Error(`Resource not found: ${uri}`);
      }
      const round = await this._preflight("resources/read", uri, request.params, extra,
        [moduleId, descriptor?.version ?? null]);
      if (round && "resultType" in round) return round;
      if (round && resolve) documentation = resolve(moduleId)?.documentation;
      if (!documentation) throw new Error(`Resource not found: ${uri}`);
      const result: ReadResourceResult = {
        contents: [
          {
            uri,
            text: documentation,
            mimeType: "text/plain",
          },
        ],
      };
      return result;
    });
  }

  private _visibleTools(
    tools: readonly Tool[],
    resolve?: (moduleId: string, versionHint?: string) => ModuleDescriptor | null,
  ): Tool[] {
    const visible: Tool[] = [];
    for (const tool of tools) {
      const source = this._toolSources.get(tool);
      const moduleId = source?.moduleId ?? tool.name;
      let listed = tool;
      if (resolve && (source || !tool.name.startsWith(APCORE_META_TOOL_PREFIX))) {
        const descriptor = resolve(moduleId, source?.versionHint);
        if (descriptor === null) continue;
        try {
          // Keep the registered MCP name while projecting the live definition.
          listed = { ...this.buildTool(descriptor), name: tool.name };
        } catch {
          // A replacement may no longer have an MCP-compatible schema.
          continue;
        }
      }
      if (moduleId !== listed.name) {
        // Describe the exact canonical target used by the aliased tools/call
        // after the caller-specific visibility check above.
        listed = { ...listed, _meta: { ...listed._meta, apcore: { moduleId } } };
      }
      visible.push(listed);
    }
    return visible;
  }

  /**
   * Register tools/list and tools/call request handlers on a Server instance.
   *
   * @param server - The MCP Server to register handlers on
   * @param tools - Array of MCP Tool objects to serve
   * @param router - ExecutionRouter to handle tool call execution
   * @param options - Optional extra options; `asyncTaskBridge` adds meta-tools
   *                  and routes meta-tool calls to the bridge (mirrors Python's
   *                  `register_handlers(server, tools, router, async_bridge)`).
   *                  [D11-014]
   */
  registerHandlers(
    server: ApplicationServer,
    tools: Tool[],
    router: ExecutionRouter,
    options?: { asyncTaskBridge?: AsyncTaskBridge; approvalBridge?: ApprovalBridge },
  ): void {
    const legacy = server instanceof ModernMcpServer ? undefined : server;
    if (legacy) {
      observeStructuredProtocol(legacy);
      observeStdioWork(legacy);
    }
    // [D11-014] If asyncTaskBridge is provided, extend tools list with meta-tools.
    const bridge = options?.asyncTaskBridge;
    const approvalBridge = options?.approvalBridge?.available ? options.approvalBridge : undefined;
    if (approvalBridge) enableApprovalReplies(server);
    let allTools: Tool[] = bridge ? this.attachAsyncMetaTools(tools, bridge) : tools;

    // Append approval bridge meta-tools if present.
    if (approvalBridge) {
      allTools = [...allTools, ...approvalBridge.buildMetaTools()];
    }

    // Handle tools/list requests
    registerApplicationHandler(server, "tools/list", ListToolsRequestSchema, async (_request, extra) => {
      const resolve = router.discoveryResolver?.();
      const visibleTools = this._visibleTools(allTools, resolve);
      const structured = legacy ? supportsStructuredOutput(legacy, extra) : (extra.protocolVersion ?? "") >= "2025-06-18";
      const listedTools = structured ? visibleTools : visibleTools.map(tool => {
        const { outputSchema: _outputSchema, ...legacyTool } = tool;
        return legacyTool;
      });
      return { tools: listedTools };
    });

    // Handle tools/call requests
    registerApplicationHandler(server, "tools/call", CallToolRequestSchema, async (request, extra) => {
      const { name, arguments: args } = request.params;
      // Unknown tools are protocol errors. Check before execution so a known
      // tool's missing internal dependency remains a tool execution failure.
      const tool = allTools.find(candidate => candidate.name === name);
      if (!tool) {
        throw new McpError(ErrorCode.InvalidParams, `Unknown tool: ${name}`);
      }
      const moduleId = this._toolSources.get(tool)?.moduleId ?? name;
      let toolArgs = (args ?? {}) as Record<string, unknown>;

      let responseTool = tool;
      let artifactDeclaration: ArtifactOutputDeclaration | undefined;
      const elicitation = legacy?.getClientCapabilities?.()?.elicitation;
      const sendRequest = !legacy || (elicitation !== undefined &&
        (elicitation.form !== undefined || elicitation.url === undefined)) ? extra.sendRequest : undefined;
      const notify = extra?.sendNotification;
      // Build HandleCallExtra from MCP SDK extra
      const handleCallExtra: HandleCallExtra = {
        onOutputDescriptor(descriptor) {
          responseTool = { ...tool, outputSchema: outputSchemaForTool(descriptor) };
        },
        onArtifactDeclaration: this._artifactStore ? (declaration) => { artifactDeclaration = declaration; } : undefined,
        signal: extra?.signal,
        sendNotification: notify
          ? (notification: Record<string, unknown>) =>
              notify(notification as any)
          : undefined,
        sendRequest,
        _meta: extra?._meta
          ? { progressToken: extra._meta.progressToken }
          : undefined,
        // [A-D-018] Forward the transport's per-session id so the bridge
        // can record it for cancelSessionTasks() on transport disconnect.
        sessionId: (extra as { sessionId?: string } | undefined)?.sessionId,
      };

      const reqMeta = (request.params as { _meta?: Record<string, unknown> })._meta;
      if (reqMeta && Object.hasOwn(reqMeta, "approvalId")) {
        const token = reqMeta["approvalId"];
        if (!approvalBridge || ApprovalBridge.isMetaTool(name) || !isApprovalResumeToken(token)) {
          throw new McpError(ErrorCode.InvalidParams, "Invalid or unsupported approval resume metadata");
        }
        handleCallExtra.approvalResumeToken = token;
      }
      if (Object.hasOwn(toolArgs, "_approval_token")) {
        throw new McpError(ErrorCode.InvalidParams, "Use request metadata for approval resumption");
      }
      const apcoreMeta = reqMeta?.["apcore"] as { version?: string; idempotency_key?: string } | undefined;
      if (apcoreMeta?.version || typeof apcoreMeta?.idempotency_key === "string") {
        handleCallExtra._meta = {
          ...(handleCallExtra._meta ?? {}),
          apcore: { version: apcoreMeta.version, idempotency_key: apcoreMeta.idempotency_key },
        };
      }

      // F-042: W3C trace_context ↔ MCP `_meta.traceparent` inbound propagation.
      // Prefer request params `_meta.traceparent`; fall back to transport extra.
      const rawTraceparent =
        (reqMeta?.["traceparent"] as string | undefined) ??
        (extra?._meta as { traceparent?: string } | undefined)?.traceparent;
      if (typeof rawTraceparent === "string" && rawTraceparent.length > 0) {
        handleCallExtra._meta = {
          ...(handleCallExtra._meta ?? {}),
          traceparent: rawTraceparent,
        };
      }

      // [A-D-014] Auth-identity propagation: thread the authenticated
      // identity from the AsyncLocalStorage (set by AuthMiddleware) into
      // the call extra so the router can attach it to the apcore Context.
      // Mirrors Python's factory pattern (factory.py:232-234) which reads
      // auth_identity_var.get() and forwards into extra["identity"].
      const identity = getCurrentIdentity();
      if (identity !== null) {
        handleCallExtra.identity = identity;
      }

      if (handleCallExtra.approvalResumeToken || name.startsWith(APCORE_META_TOOL_PREFIX)) {
        rejectUnexpectedMultiRound(extra);
      } else if (this._multiRound?.has("tools/call", name)) {
        const resolve = router.discoveryResolver?.();
        const callable = resolve?.(moduleId, apcoreMeta?.version);
        if (resolve && !callable) throw new McpError(ErrorCode.InvalidParams, "Unknown tool");
        const round = await this._preflight("tools/call", name, { ...request.params, arguments: toolArgs }, extra,
          [moduleId, callable?.version ?? null]);
        if (round && "resultType" in round) return round;
        if (round?.arguments) toolArgs = round.arguments;
      } else {
        rejectUnexpectedMultiRound(extra);
      }

      // Dispatch to approval bridge meta-tool if applicable (AFTER async bridge,
      // BEFORE the async-hint route in router.handleCall).
      if (approvalBridge && ApprovalBridge.isMetaTool(name)) {
        const principal = approvalPrincipal(handleCallExtra.identity);
        const [apContent, apIsError] = await approvalBridge.handleMetaTool(name, toolArgs, principal);
        const apTextContents = apContent.map(c => ({ type: "text" as const, text: c.text }));
        return { content: apTextContents, ...(apIsError ? { isError: true } : {}) };
      }

      const reply: ApprovalReplyCapture | undefined = approvalBridge
        ? { moduleId, confirmed: false, provider: approvalBridge.replyProvider }
        : undefined;
      handleCallExtra.approvalReply = reply;
      let approval: PendingApprovalReply | undefined;
      let audit: Parameters<NonNullable<HandleCallExtra["onAudit"]>>[0] | undefined;
      handleCallExtra.onAudit = (metadata) => { audit = metadata; };
      let callResult: Awaited<ReturnType<ExecutionRouter["handleCall"]>>;
      try {
        callResult = await router.handleCall(moduleId, toolArgs, handleCallExtra);
        if (reply?.confirmed) approval = reply.candidate;
      } finally {
        if (reply) delete reply.candidate;
      }
      const [content, isError, traceId] = callResult;
      const textContents = content.map(c => ({ type: "text" as const, text: c.text }));

      // Tool execution failures are successful JSON-RPC responses carrying
      // isError. Throwing here turns them into protocol-level internal errors.
      if (isError) {
        return {
          content: textContents,
          isError: true,
          ...(approval || audit ? { _meta: { apcore: { ...audit, ...(approval ? { approval } : {}) } } } : {}),
        };
      }

      const result: CallToolResult & { _meta?: Record<string, unknown> } = {
        content: textContents,
        ...(audit ? { _meta: { apcore: audit } } : {}),
      };

      // F-042 outbound: attach `_meta.traceparent` so downstream MCP callers
      // can continue the same W3C trace chain. We emit it whenever we have a
      // traceId (i.e. a context was created) — the client can then thread it
      // into any follow-up tool invocations.
      if (traceId) {
        result._meta = {
          ...(result._meta ?? {}),
          traceparent: buildTraceparent(traceId),
        };
      }

      const structured = legacy ? supportsStructuredOutput(legacy, extra) : (extra.protocolVersion ?? "") >= "2025-06-18";
      if (!structured) return result;
      const projected = addStructuredOutput(result, responseTool);
      if (this._artifactStore && identity && !projected.isError && projected.structuredContent && responseTool.outputSchema) {
        projected.content.push(...projectArtifactLinks(
          this._artifactStore, projected.structuredContent, responseTool.outputSchema, identity, artifactDeclaration,
        ));
      }
      return projected;
    });
  }
}
