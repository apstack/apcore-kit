/**
 * APCore Kit `app` host composition layer (`APCoreApp` / `createApp`).
 *
 * Explicitly composes `apcore-js` (Core) with optional Kit host layers
 * (`config`, `runtime`, `ops`, `toolkit`) without introducing any
 * `config <-> runtime` or `ops <-> toolkit` dependency edge.
 *
 * Strictly obeys the 0.3 DAG: ZERO imports from `packs`, `mcp`, `a2a`, or `cli`.
 */

import type { Server } from 'node:http';
import {
  AssemblyConfigError,
  BoundEntry,
  compileBoundEntry,
  ErrorCodes,
  ErrorCodeRegistry,
  Executor,
  InvalidInputError,
  isDiscardingAuditSink,
  ModuleError,
  Registry,
  type AdmissionGuard,
  type ApprovalAuditCoordinator,
  type ApprovalHandler,
  type AuditDeclaration,
  type AuditFailurePolicy,
  type AuditSink,
  type Authorizer,
  type Clock,
  type Context,
  type EntrySpec,
  type InvocationOutcome,
  type LifecycleOperation,
  type LifecycleReport,
  type OutcomeObserver,
  type RegistryOptions,
  type ResourceFactory,
  type ShutdownOptions,
  type UnitOfWorkFactory,
} from 'apcore-js';
import { createNodeLifecycleCallbacks } from '../internal/node-lifecycle.js';
import { UsageCollector, UsageObserver } from '../ops/usage.js';
import {
  ACL,
  ACLAuthorizer,
  Config,
  compileExecutorSettings,
  registerConfigErrorCodes,
  type ACLOptions,
  type ConfigLoadOptions,
} from '../config/index.js';
import {
  AsyncTaskManager,
  EventEmitter,
  ManagedReloader,
  attachEventEmitter,
  registerRuntimeErrorCodes,
  type AsyncTaskManagerOptions,
  type CandidateLoader,
  type ManagedReloaderOptions,
  type ObservableCoreTarget,
} from '../runtime/index.js';
import {
  ContextLogger,
  InMemoryAuditStore,
  LoggingObserver,
  MetricsCollector,
  MetricsObserver,
  NoopUsageExporter,
  RedactionConfig,
  ToggleState,
  registerOpsErrorCodes,
  registerSysModules,
  renderPrometheusMetrics,
  type AuditStore,
  type ContextLoggerOptions,
  type UsageExporter,
} from '../ops/index.js';
import {
  BindingLoader,
  SchemaLoader,
  createPrometheusServer,
  registerToolkitErrorCodes,
  type PrometheusServerOptions,
} from '../toolkit/index.js';

export type OfficialKitLayer = 'config' | 'runtime' | 'ops' | 'toolkit';

function validateWaitTimeout(value: number | undefined): void {
  if (value !== undefined && (!Number.isInteger(value) || value < 0 || value > 2_147_483_647)) {
    throw new InvalidInputError('Lifecycle wait timeout must be an integer in 0..2147483647');
  }
}

async function waitForCompletion(
  completion: Promise<unknown>, timeoutMs?: number, signal?: AbortSignal,
): Promise<boolean> {
  signal?.throwIfAborted();
  if (timeoutMs === undefined && signal === undefined) {
    await completion;
    return true;
  }
  return new Promise<boolean>((resolve, reject) => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const cleanup = (): void => {
      if (timer !== undefined) clearTimeout(timer);
      signal?.removeEventListener('abort', abort);
    };
    const abort = (): void => {
      cleanup();
      reject(signal?.reason);
    };
    signal?.addEventListener('abort', abort, { once: true });
    if (timeoutMs !== undefined) timer = setTimeout(() => { cleanup(); resolve(false); }, timeoutMs);
    void completion.then(() => { cleanup(); resolve(true); }, (error: unknown) => { cleanup(); reject(error); });
  });
}

/**
 * Attach an `EventEmitter` to a Core `Registry` observer hook.
 */
export function attachRegistryObserver(
  emitter: EventEmitter,
  registry: ObservableCoreTarget,
): () => void {
  return attachEventEmitter(emitter, { registry });
}

/**
 * Attach an `EventEmitter` to a Core `Executor` observer hook.
 */
export function attachExecutorObserver(
  emitter: EventEmitter,
  executor: ObservableCoreTarget,
): () => void {
  return attachEventEmitter(emitter, { executor });
}

export interface CreateAppOptions {
  /** Prebuilt `Config` or options to load one via `Config.load(...)`. */
  config?: Config | ConfigLoadOptions;
  /** Prebuilt `Authorizer` (e.g., `ACL`) or `ACLOptions` to build an `ACL`. */
  authorizer?: Authorizer | ACLOptions | null;
  /** Prebuilt `ACL` instance (mutually exclusive with `authorizer`, explicit `acl.root`, `discoverAcl`). */
  acl?: ACL | null;
  /** Explicitly opt into `./acl` discovery (fails closed if missing). Default: `false`. */
  discoverAcl?: boolean;
  /** Declarative audit mode (`'omitted'`, `'disabled'`, `'required'`, `'best_effort'`). */
  audit?: AuditDeclaration;
  /** Prebuilt `Registry` or `RegistryOptions`. */
  registry?: Registry | RegistryOptions;
  /** Snapshot-bound unified three-method ApprovalHandler for the governed executor. */
  approvalHandler?: ApprovalHandler;
  /** Optional `AuditSink` passed to `Executor`. */
  auditSink?: AuditSink;
  /** Audit failure policy (`'fail_closed'` or `'fail_open'`). */
  auditFailurePolicy?: AuditFailurePolicy;
  /** Step 8 pure-memory AdmissionGuards (e.g. CircuitBreakerGuard). */
  admissionGuards?: readonly AdmissionGuard[];
  /** Step 9 managed ResourceFactories. */
  resourceFactories?: readonly ResourceFactory[];
  /** Step 9 optional UnitOfWorkFactory (non-streaming unary calls only). */
  unitOfWorkFactory?: UnitOfWorkFactory;
  /** Step 11 read-only OutcomeObservers. */
  outcomeObservers?: readonly OutcomeObserver[];
  /** Optional ApprovalAuditCoordinator for required pending approval audit gate. */
  approvalAuditCoordinator?: ApprovalAuditCoordinator;
  /** Optional monotonic Clock (e.g. FakeClock). */
  clock?: Clock;
  /** Enable zero-config local mode (no ACL/config/audit I/O). */
  localZeroConfig?: boolean;
  /** Explicitly disable audit writes (valid only in local/public explicit policies). */
  auditDisabled?: boolean;
  /** Enable `AsyncTaskManager` (default: `false`). */
  enableAsyncTasks?: boolean;
  /** Options forwarded to `AsyncTaskManager`. */
  asyncTaskOptions?: AsyncTaskManagerOptions;
  /** Optional candidate loader to wire `ManagedReloader`. */
  candidateLoader?: CandidateLoader;
  /** Additional options for `ManagedReloader` (excluding `candidateLoader`). */
  reloaderOptions?: Omit<ManagedReloaderOptions, 'candidateLoader'>;
  /** Enable in-memory `EventEmitter` attached to Registry and Executor (default: `false`). */
  enableEvents?: boolean;
  /** Register `ops` system modules into `Registry` (default: `false`, or `true` when `sys_modules.enabled` is declared true). */
  registerSysModules?: boolean;
  /** Include control-plane system modules (`toggle_feature`, `update_config`, `reload_module`). Default: `true`. */
  includeControlSysModules?: boolean;
  /** Enable `MetricsCollector` + `MetricsObserver` (default: `false`). */
  enableMetrics?: boolean;
  /** Enable `UsageCollector` + `UsageObserver` (default: `false`, or `true` when `sys_modules.usage.enabled` is declared true). */
  enableUsage?: boolean;
  /** Optional `UsageExporter` (defaults to `NoopUsageExporter`). */
  usageExporter?: UsageExporter;
  /** Enable `ContextLogger` + `LoggingObserver` (default: `false`). */
  enableContextLogging?: boolean;
  /** Options for `ContextLogger`. */
  contextLoggerOptions?: ContextLoggerOptions;
  /** Optional `AuditStore` for `ops` system modules (defaults to `InMemoryAuditStore`). */
  auditStore?: AuditStore;
  /** Optional `ToggleState` for `ops` system modules. */
  toggleState?: ToggleState;
  /**
   * When `true` or an options object, composes `ops`'s `renderPrometheusMetrics`
   * callback into `toolkit`'s `createPrometheusServer`.
   */
  prometheusServer?: boolean | Omit<PrometheusServerOptions, 'renderMetrics'>;
  /** Optional schemas directory for `SchemaLoader`. */
  schemasDir?: string | null;
  /** Which official Kit layers to register error codes for (default: all four). */
  enabledLayers?: readonly OfficialKitLayer[];
}

export interface APCoreAppComponents {
  readonly errorCodeRegistry: ErrorCodeRegistry;
  readonly config: Config;
  readonly authorizer: Authorizer | null;
  readonly registry: Registry;
  readonly executor: Executor;
  readonly eventEmitter: EventEmitter | null;
  readonly asyncTaskManager: AsyncTaskManager | null;
  readonly reloader: ManagedReloader | null;
  readonly metricsCollector: MetricsCollector | null;
  readonly usageCollector: UsageCollector | null;
  readonly usageExporter: UsageExporter;
  readonly contextLogger: ContextLogger | null;
  readonly auditStore: AuditStore;
  readonly toggleState: ToggleState;
  readonly bindingLoader: BindingLoader;
  readonly schemaLoader: SchemaLoader;
  readonly sysModules: readonly string[];
  readonly prometheusServer: Server | null;
}

interface MutableExtensionConfig {
  normalizers?: Array<(moduleId: string, inputs: Record<string, unknown>, context: Context) => Record<string, unknown>>;
  admissionGuards?: AdmissionGuard[];
  resourceFactories?: ResourceFactory[];
  unitOfWorkFactory?: UnitOfWorkFactory | null;
  outcomeObservers?: OutcomeObserver[];
}

function mutableExtensionConfig(executor: Executor): MutableExtensionConfig {
  return (executor as unknown as { governedConfig: MutableExtensionConfig }).governedConfig;
}

function validateAndSortExtensionGraph(executor: Executor, requireDependencies: boolean): void {
  const cfg = mutableExtensionConfig(executor);
  const factories = [...(cfg.resourceFactories ?? [])];
  const uow = cfg.unitOfWorkFactory ?? null;
  const seen = new Map<string, ResourceFactory>();
  const depsMap = new Map<string, string[]>();
  for (const fac of factories) {
    const kname = fac.injectKey.name;
    if (seen.has(kname)) {
      throw new ModuleError('CONFIG_INVALID', `Duplicate InjectKey '${kname}' registered in app.use()`);
    }
    seen.set(kname, fac);
    depsMap.set(kname, (fac.dependsOn ?? []).map((d) => d.name));
  }
  if (uow !== null) {
    const uname = uow.injectKey.name;
    if (seen.has(uname)) {
      throw new ModuleError('CONFIG_INVALID', `Duplicate InjectKey '${uname}' for UnitOfWorkFactory in app.use()`);
    }
    for (const dep of uow.dependsOn ?? []) {
      if (dep.name === uname) {
        throw new ModuleError('CONFIG_INVALID', `Cyclic dependency on InjectKey '${dep.name}' for UnitOfWorkFactory`);
      }
    }
  }
  if (requireDependencies) {
    for (const fac of factories) {
      for (const dep of fac.dependsOn ?? []) {
        if (!seen.has(dep.name)) {
          throw new ModuleError('CONFIG_INVALID', `Missing ResourceFactory dependency '${dep.name}'`);
        }
      }
    }
    if (uow !== null) {
      for (const dep of uow.dependsOn ?? []) {
        if (!seen.has(dep.name)) {
          throw new ModuleError('CONFIG_INVALID', `Missing UnitOfWorkFactory dependency '${dep.name}'`);
        }
      }
    }
  }
  const visiting = new Set<string>();
  const visited = new Set<string>();
  const ordered: ResourceFactory[] = [];
  const dfs = (name: string): void => {
    if (visiting.has(name)) {
      throw new ModuleError('CONFIG_INVALID', `Cyclic ResourceFactory dependency detected involving '${name}'`);
    }
    if (visited.has(name) || !seen.has(name)) return;
    visiting.add(name);
    for (const dep of depsMap.get(name) ?? []) {
      if (seen.has(dep)) dfs(dep);
    }
    visiting.delete(name);
    visited.add(name);
    ordered.push(seen.get(name)!);
  };
  for (const name of seen.keys()) dfs(name);
  cfg.resourceFactories = ordered;
}

function mergeUniqueExtension<T>(registered: readonly T[] | undefined, explicit: readonly T[] | undefined): T[] {
  const merged: T[] = [];
  for (const item of [...(registered ?? []), ...(explicit ?? [])]) {
    if (!merged.includes(item)) merged.push(item);
  }
  return merged;
}

/**
 * Full-stack APCore host application container returned by {@link createApp}.
 */
export class APCoreApp {
  readonly errorCodeRegistry: ErrorCodeRegistry;
  readonly config: Config;
  readonly authorizer: Authorizer | null;
  readonly registry: Registry;
  readonly executor: Executor;
  readonly eventEmitter: EventEmitter | null;
  readonly asyncTaskManager: AsyncTaskManager | null;
  readonly reloader: ManagedReloader | null;
  readonly metricsCollector: MetricsCollector | null;
  readonly usageCollector: UsageCollector | null;
  readonly usageExporter: UsageExporter;
  readonly contextLogger: ContextLogger | null;
  readonly auditStore: AuditStore;
  readonly toggleState: ToggleState;
  readonly bindingLoader: BindingLoader;
  readonly schemaLoader: SchemaLoader;
  readonly sysModules: readonly string[];
  readonly prometheusServer: Server | null;

  private readonly _detachObservers: Array<() => void>;
  private _shutdownOperation: LifecycleOperation | undefined;
  private _eventFlushTimeoutMs = 5_000;
  private _closeOperation: Promise<void> | undefined;
  private _taskShutdownOperation: Promise<void> | undefined;
  private _extensionsFrozen = false;

  constructor(components: APCoreAppComponents, detachObservers: Array<() => void>) {
    this.errorCodeRegistry = components.errorCodeRegistry;
    this.config = components.config;
    this.authorizer = components.authorizer;
    this.registry = components.registry;
    this.executor = components.executor;
    this.eventEmitter = components.eventEmitter;
    this.asyncTaskManager = components.asyncTaskManager;
    this.reloader = components.reloader;
    this.metricsCollector = components.metricsCollector;
    this.usageCollector = components.usageCollector;
    this.usageExporter = components.usageExporter;
    this.contextLogger = components.contextLogger;
    this.auditStore = components.auditStore;
    this.toggleState = components.toggleState;
    this.bindingLoader = components.bindingLoader;
    this.schemaLoader = components.schemaLoader;
    this.sysModules = components.sysModules;
    this.prometheusServer = components.prometheusServer;
    this._detachObservers = detachObservers;
  }

  private _validateExtensionGraph(): void {
    validateAndSortExtensionGraph(this.executor, false);
  }

  private _freezeExtensions(): void {
    if (this._extensionsFrozen) return;
    validateAndSortExtensionGraph(this.executor, true);
    this._extensionsFrozen = true;
  }

  /** @internal Mark the app as having started execution so extensions freeze. */
  _markExecutionStarted(): void {
    this._extensionsFrozen = true;
  }

  /**
   * Register and compile a typed extension into its fixed Core Executor slot (WR-09).
   * Rejects legacy Middleware, duplicate committers, duplicate/cyclic InjectKeys,
   * unknown objects, and post-execution mutation.
   */
  use(extension: unknown): this {
    if (this._extensionsFrozen || this.executor.activeAttemptsCount > 0) {
      throw new ModuleError('CONFIG_INVALID', 'Cannot register extensions via app.use() after execution or binding has started');
    }
    if (extension === null || extension === undefined) {
      throw new ModuleError('CONFIG_INVALID', 'Unsupported null/undefined extension for app.use()');
    }
    const obj = extension as Record<string, unknown>;
    if (
      typeof obj['beforeCall'] === 'function' ||
      typeof obj['afterCall'] === 'function' ||
      typeof obj['onError'] === 'function' ||
      typeof obj['before_call'] === 'function' ||
      typeof obj['after_call'] === 'function' ||
      typeof obj['on_error'] === 'function'
    ) {
      throw new ModuleError(
        'CONFIG_INVALID',
        'Legacy Middleware is retired in 0.3; use typed Normalizer, AdmissionGuard, ResourceFactory, UnitOfWorkFactory, or OutcomeObserver with app.use()',
      );
    }
    const cfg = (this.executor as unknown as { governedConfig: Record<string, unknown> }).governedConfig as {
      normalizers: Array<(moduleId: string, inputs: Record<string, unknown>, context: Context) => Record<string, unknown>>;
      admissionGuards?: AdmissionGuard[];
      resourceFactories?: ResourceFactory[];
      unitOfWorkFactory?: UnitOfWorkFactory | null;
      outcomeObservers?: OutcomeObserver[];
    };
    if (obj['injectKey'] !== undefined && typeof obj['begin'] === 'function') {
      if (cfg.unitOfWorkFactory != null) {
        throw new ModuleError('CONFIG_INVALID', 'Duplicate UnitOfWorkFactory registered via app.use(); at most one committer is allowed');
      }
      const prev = cfg.unitOfWorkFactory;
      cfg.unitOfWorkFactory = extension as UnitOfWorkFactory;
      try {
        this._validateExtensionGraph();
      } catch (err) {
        cfg.unitOfWorkFactory = prev;
        throw err;
      }
      return this;
    }
    if (obj['injectKey'] !== undefined && typeof obj['open'] === 'function') {
      const prev = [...(cfg.resourceFactories ?? [])];
      cfg.resourceFactories = [...prev, extension as ResourceFactory];
      try {
        this._validateExtensionGraph();
      } catch (err) {
        cfg.resourceFactories = prev;
        throw err;
      }
      return this;
    }
    if (typeof obj['acquire'] === 'function') {
      cfg.admissionGuards = [...(cfg.admissionGuards ?? []), extension as AdmissionGuard];
      return this;
    }
    if (typeof obj['observe'] === 'function') {
      cfg.outcomeObservers = [...(cfg.outcomeObservers ?? []), extension as OutcomeObserver];
      return this;
    }
    if (typeof obj['normalize'] === 'function') {
      const norm = obj['normalize'] as (moduleId: string, inputs: Record<string, unknown>, context: Context) => Record<string, unknown>;
      cfg.normalizers = [...(cfg.normalizers ?? []), (mid, inp, ctx) => norm.call(extension, mid, inp, ctx)];
      return this;
    }
    if (typeof extension === 'function') {
      cfg.normalizers = [...(cfg.normalizers ?? []), extension as (moduleId: string, inputs: Record<string, unknown>, context: Context) => Record<string, unknown>];
      return this;
    }
    throw new ModuleError(
      'CONFIG_INVALID',
      'Unsupported extension for app.use(); expected Normalizer, AdmissionGuard, ResourceFactory, UnitOfWorkFactory, or OutcomeObserver',
    );
  }

  /** Structured 0.35 invocation returning a five-dimension InvocationOutcome. */
  async invoke(
    moduleId: string,
    inputs: Record<string, unknown> = {},
    context?: Context,
    versionHint?: string | null,
    options?: { invocationId?: string },
  ): Promise<InvocationOutcome<Record<string, unknown>>> {
    this._freezeExtensions();
    return this.executor.invoke(moduleId, inputs, context, versionHint, options);
  }

  /** Compile an explicit per-entry Core BoundEntry validating real runtime components. */
  bind(
    entrySpec: EntrySpec,
    opts: {
      auditSink?: AuditSink | null;
      authorizer?: Authorizer | null;
      hostVerifier?: Authorizer | null;
      identitySource?: unknown;
      approvalHandler?: ApprovalHandler | null;
      approvalAuditCoordinator?: ApprovalAuditCoordinator | null;
      admissionGuards?: readonly AdmissionGuard[];
      resourceFactories?: readonly ResourceFactory[];
      unitOfWorkFactory?: UnitOfWorkFactory;
      outcomeObservers?: readonly OutcomeObserver[];
      clock?: Clock | null;
    } = {},
  ): BoundEntry {
    this._freezeExtensions();
    const mode = entrySpec.mode ?? 'local';
    const effectiveAuthorizer =
      opts.authorizer !== undefined
        ? opts.authorizer
        : mode === 'public'
          ? null
          : this.authorizer;
    const registered = mutableExtensionConfig(this.executor);
    const bound = compileBoundEntry(
      this.registry,
      entrySpec,
      Executor as unknown as new (o: Record<string, unknown>) => never,
      {
        auditSink: opts.auditSink ?? null,
        authorizer: effectiveAuthorizer,
        hostVerifier: opts.hostVerifier ?? null,
        identitySource: opts.identitySource,
        approvalHandler: opts.approvalHandler ?? null,
        approvalAuditCoordinator: opts.approvalAuditCoordinator ?? null,
        admissionGuards: mergeUniqueExtension(registered.admissionGuards, opts.admissionGuards),
        resourceFactories: mergeUniqueExtension(registered.resourceFactories, opts.resourceFactories),
        unitOfWorkFactory: opts.unitOfWorkFactory ?? registered.unitOfWorkFactory ?? undefined,
        outcomeObservers: mergeUniqueExtension(registered.outcomeObservers, opts.outcomeObservers),
        clock: opts.clock ?? null,
      },
    );
    const boundExecutor = bound.executor as unknown as Executor;
    const boundCfg = (bound.executor as unknown as { governedConfig?: MutableExtensionConfig }).governedConfig;
    if (boundCfg) {
      if (registered.normalizers && registered.normalizers.length > 0) {
        boundCfg.normalizers = [...registered.normalizers];
      }
      validateAndSortExtensionGraph(boundExecutor, true);
    }
    return bound;
  }

  /** Zero-config local application (PG-01): zero ACL probing, zero auto sysModules, audit_status='disabled'. */
  static async local(options: Pick<
    CreateAppOptions,
    'registry' | 'admissionGuards' | 'resourceFactories' | 'unitOfWorkFactory' | 'outcomeObservers' | 'clock'
  > = {}): Promise<APCoreApp> {
    return createApp({
      ...options,
      localZeroConfig: true,
      auditDisabled: true,
    });
  }

  /**
   * Render Prometheus exposition text from `ops`'s `MetricsCollector` and
   * Core's `UsageCollector`.
   */
  renderPrometheusMetrics(): string {
    if (!this.metricsCollector) return '';
    return renderPrometheusMetrics(this.metricsCollector, this.usageCollector);
  }

  /**
   * Create a Prometheus HTTP server using `toolkit`'s callback-based
   * `createPrometheusServer` bound to this app's `ops` Prometheus renderer.
   */
  createPrometheusServer(
    options: Omit<PrometheusServerOptions, 'renderMetrics'> = {},
  ): Server {
    return createPrometheusServer({
      ...options,
      renderMetrics: () => this.renderPrometheusMetrics(),
    });
  }

  /** Release host resources. Use shutdown() to drain the registry. */
  async close(): Promise<void> {
    const callbackError = this.eventEmitter?.waitError();
    if (callbackError) throw callbackError;
    if (this._shutdownOperation) {
      await this._shutdownOperation.wait();
      return;
    }
    this._closeOperation ??= this._closeResources();
    await this._closeOperation;
  }

  startShutdown(options: ShutdownOptions = {}): LifecycleOperation {
    if (options === null || typeof options !== 'object' || Array.isArray(options)) {
      throw new InvalidInputError('Shutdown options must be an object');
    }
    const { eventFlushTimeoutMs, ...registryOptions } = options;
    validateWaitTimeout(eventFlushTimeoutMs);
    if (this._shutdownOperation && eventFlushTimeoutMs !== undefined && eventFlushTimeoutMs !== this._eventFlushTimeoutMs) {
      throw new InvalidInputError('eventFlushTimeoutMs conflicts with the active app shutdown');
    }
    const source = this.registry.startShutdown(registryOptions);
    if (this._shutdownOperation) return this._shutdownOperation;

    this._eventFlushTimeoutMs = eventFlushTimeoutMs ?? this._eventFlushTimeoutMs;
    const emitter = this._closeOperation ? null : this.eventEmitter;
    // Stop owned task admission immediately so draining cannot wait for work
    // whose cancellation would otherwise happen only after the registry drain.
    void this._stopTasks().catch(() => {});
    let terminal: LifecycleReport | undefined;
    const completion = this._finishShutdown(source, emitter).then((report) => { terminal = report; });
    const snapshot = (): LifecycleReport => terminal ?? Object.freeze({
      ...source.snapshot(),
      status: 'pending',
      eventFlush: emitter ? 'pending' : 'not_applicable',
    });
    this._shutdownOperation = Object.freeze({
      snapshot,
      wait: async (timeoutMs?: number, signal?: AbortSignal): Promise<LifecycleReport> => {
        validateWaitTimeout(timeoutMs);
        signal?.throwIfAborted();
        if (timeoutMs === 0 || terminal !== undefined) return snapshot();
        const callbackError = emitter?.waitError();
        if (callbackError) throw callbackError;
        this.registry.assertLifecycleWaitAllowed();
        await waitForCompletion(completion, timeoutMs, signal);
        return snapshot();
      },
    });
    return this._shutdownOperation;
  }

  async shutdown(options?: ShutdownOptions): Promise<LifecycleReport> {
    return this.startShutdown(options).wait();
  }

  private async _finishShutdown(source: LifecycleOperation, emitter: EventEmitter | null): Promise<LifecycleReport> {
    const report = await source.wait();
    let eventFlush: LifecycleReport['eventFlush'] = 'not_applicable';
    let error = report.error;
    let failed = false;
    if (emitter) {
      try {
        emitter.emit({
          eventType: 'apcore.client.shutdown_resources_completed',
          moduleId: 'system',
          timestamp: new Date().toISOString(),
          severity: report.status === 'completed' ? 'info' : 'error',
          data: {
            operation_id: report.operationId,
            registry_outcome: report.status,
            forced_count: report.modules.filter((row) => row.outcome === 'forced_removed').length,
            failure_count: report.modules.filter((row) => row.outcome === 'failed').length,
          },
        });
        eventFlush = await waitForCompletion(emitter.shutdown(), this._eventFlushTimeoutMs) ? 'completed' : 'timeout';
      } catch (failure) {
        failed = true;
        eventFlush = 'timeout';
        error ??= {
          code: failure instanceof ModuleError ? failure.code : ErrorCodes.GENERAL_INTERNAL_ERROR,
          phase: 'event_flush',
        };
      }
    }
    try {
      await (this._closeOperation ?? this._releaseResources());
    } catch (failure) {
      failed = true;
      error ??= {
        code: failure instanceof ModuleError ? failure.code : ErrorCodes.GENERAL_INTERNAL_ERROR,
        phase: 'shutdown',
      };
    }
    return Object.freeze({ ...report, status: failed ? 'failed' : report.status, eventFlush, error });
  }

  private _stopTasks(): Promise<void> {
    return this._taskShutdownOperation ??= Promise.resolve().then(() => this.asyncTaskManager?.shutdown());
  }

  private async _closeResources(): Promise<void> {
    void this._stopTasks().catch(() => {});
    try {
      await this.eventEmitter?.shutdown();
    } finally {
      await this._releaseResources();
    }
  }

  private async _releaseResources(): Promise<void> {
    const prometheusServer = this.prometheusServer;
    const results = await Promise.allSettled([
      this._stopTasks(),
      ...this._detachObservers.splice(0).map((detach) => Promise.resolve().then(detach)),
      Promise.resolve().then(() => this.usageExporter.shutdown()),
      prometheusServer?.listening && new Promise<void>((resolveClose, rejectClose) => {
        prometheusServer.close((err) => (err ? rejectClose(err) : resolveClose()));
      }),
    ]);
    const failed = results.find((result) => result.status === 'rejected');
    if (failed) throw failed.reason;
  }
}

function isAuthorizer(value: unknown): value is Authorizer {
  return (
    value !== null &&
    typeof value === 'object' &&
    typeof (value as Record<string, unknown>)['authorize'] === 'function'
  );
}

/**
 * Assemble a full-stack `APCoreApp` wiring Core + `config`, `runtime`, `ops`,
 * and `toolkit` layers with trusted `ErrorCodeRegistry` authority registration.
 */
export async function createApp(options: CreateAppOptions = {}): Promise<APCoreApp> {
  const { approvalHandler } = options;
  if (approvalHandler !== undefined && (
    typeof approvalHandler.requestApproval !== 'function' ||
    typeof approvalHandler.verifyApproval !== 'function' ||
    typeof approvalHandler.consumeApproval !== 'function'
  )) {
    throw new TypeError('App approvalHandler must implement ApprovalHandler (requestApproval, verifyApproval, consumeApproval)');
  }

  // 1. Mint OfficialLayerTokens via Core's trusted authority bootstrap and
  //    register error codes for all enabled Kit layers.
  const { registry: errorCodeRegistry, authority } = ErrorCodeRegistry.withAuthority();
  const enabledLayers: readonly OfficialKitLayer[] = options.enabledLayers ?? [
    'config',
    'runtime',
    'ops',
    'toolkit',
  ];
  for (const layer of enabledLayers) {
    const token = authority.issue(layer);
    switch (layer) {
      case 'config':
        registerConfigErrorCodes(errorCodeRegistry, token);
        break;
      case 'runtime':
        registerRuntimeErrorCodes(errorCodeRegistry, token);
        break;
      case 'ops':
        registerOpsErrorCodes(errorCodeRegistry, token);
        break;
      case 'toolkit':
        registerToolkitErrorCodes(errorCodeRegistry, token);
        break;
    }
  }

  // 2. Audit truth table (PG-05)
  if (isDiscardingAuditSink(options.auditSink)) {
    throw new AssemblyConfigError(
      'Discarding audit sinks (including NoopAuditSink) are not valid audit sinks',
      'audit_sink',
    );
  }
  const sinkPresent = options.auditSink != null;
  let effectiveAuditDecl: AuditDeclaration;
  if (options.audit !== undefined) {
    if (options.auditDisabled === true && options.audit !== 'disabled') {
      throw new AssemblyConfigError('Conflicting audit and auditDisabled options', 'audit');
    }
    if (options.auditDisabled === false && options.audit === 'disabled') {
      throw new AssemblyConfigError("Conflicting audit='disabled' and auditDisabled=false", 'audit');
    }
    effectiveAuditDecl = options.audit;
  } else if (options.auditDisabled === true) {
    effectiveAuditDecl = 'disabled';
  } else if (options.auditDisabled === false) {
    effectiveAuditDecl = options.auditFailurePolicy === 'fail_open' ? 'best_effort' : 'required';
  } else {
    effectiveAuditDecl = 'omitted';
  }

  let effectiveAuditDisabled: boolean;
  let effectiveAuditFailurePolicy: AuditFailurePolicy = options.auditFailurePolicy ?? 'fail_closed';
  if (effectiveAuditDecl === 'omitted') {
    effectiveAuditDisabled = !sinkPresent;
  } else if (effectiveAuditDecl === 'disabled') {
    if (sinkPresent) {
      throw new AssemblyConfigError(
        "audit='disabled' conflicts with an explicitly configured auditSink",
        'audit',
      );
    }
    effectiveAuditDisabled = true;
  } else if (effectiveAuditDecl === 'required') {
    if (!sinkPresent) {
      throw new AssemblyConfigError(
        "audit='required' requires a real (non-discarding) auditSink",
        'audit_sink',
      );
    }
    effectiveAuditDisabled = false;
    effectiveAuditFailurePolicy = 'fail_closed';
  } else if (effectiveAuditDecl === 'best_effort') {
    if (!sinkPresent) {
      throw new AssemblyConfigError(
        "audit='best_effort' requires a real (non-discarding) auditSink",
        'audit_sink',
      );
    }
    effectiveAuditDisabled = false;
    effectiveAuditFailurePolicy = 'fail_open';
  } else {
    throw new AssemblyConfigError(`Unknown audit declaration: ${String(effectiveAuditDecl)}`, 'audit');
  }

  // 3. Config & Authorizer / ACL source resolution (PG-01, PG-04, AP-02)
  const config =
    options.config instanceof Config
      ? options.config
      : options.config !== undefined
        ? Config.load(options.config)
        : new Config({});

  const declaredAclRoot = config.getConfigured<string>('acl.root');
  const explicitAclRoot =
    typeof declaredAclRoot === 'string' && declaredAclRoot.trim() !== '' ? declaredAclRoot : null;

  const declaredAuthSources: string[] = [];
  if (options.authorizer !== undefined && options.authorizer !== null) declaredAuthSources.push('provider');
  if (options.acl !== undefined && options.acl !== null) declaredAuthSources.push('acl');
  if (explicitAclRoot !== null) declaredAuthSources.push('root');
  if (options.discoverAcl === true) declaredAuthSources.push('discovery');

  if (declaredAuthSources.length > 1) {
    throw new AssemblyConfigError(
      `Conflicting authorization sources: ${declaredAuthSources.join(', ')}`,
      'authorizer',
    );
  }

  let authorizer: Authorizer | null = null;
  if (options.authorizer !== undefined && options.authorizer !== null) {
    authorizer = isAuthorizer(options.authorizer)
      ? options.authorizer
      : new ACLAuthorizer(new ACL(options.authorizer));
  } else if (options.acl !== undefined && options.acl !== null) {
    authorizer = new ACLAuthorizer(options.acl);
  } else if (explicitAclRoot !== null) {
    const discovered = ACL.discover(config);
    if (discovered === null) {
      throw new AssemblyConfigError(
        `Configured acl.root '${explicitAclRoot}' does not contain a valid ACL policy file`,
        'acl.root',
      );
    }
    authorizer = new ACLAuthorizer(discovered);
  } else if (options.discoverAcl === true) {
    const discovered = ACL.discover(config);
    if (discovered === null) {
      throw new AssemblyConfigError(
        'Explicit ACL discovery enabled (discoverAcl=true) but no valid ACL policy found',
        'discoverAcl',
      );
    }
    authorizer = new ACLAuthorizer(discovered);
  }

  const effectiveLocalZeroConfig =
    options.localZeroConfig !== undefined ? options.localZeroConfig : authorizer === null;

  // 4. Registry
  const registry =
    options.registry instanceof Registry
      ? options.registry
      : new Registry({
        ...options.registry,
        lifecycleCallbacks: options.registry?.lifecycleCallbacks ?? createNodeLifecycleCallbacks(),
      });

  // 5. Reject retired runtime pipeline / middleware config keys with CONFIG_INVALID (§3.2).
  // Only a key the host actually declared is retired. Namespace defaults must
  // not trigger the check, and an explicit empty array or null is still a
  // declaration: a user who wrote the key at all is using the retired surface.
  for (const [retiredKey, replacement] of [
    ['mcp.pipeline', 'Core fixed 11-step governed pipeline with AdmissionGuard / ResourceFactory / OutcomeObserver'],
    ['mcp.middleware', 'typed extensions: admissionGuards (CircuitBreakerGuard), OuterRetryDriver, resourceFactories, outcomeObservers'],
    ['pipeline', 'Core fixed 11-step governed pipeline with AdmissionGuard / ResourceFactory / OutcomeObserver'],
    ['middleware', 'typed extensions: admissionGuards (CircuitBreakerGuard), OuterRetryDriver, resourceFactories, outcomeObservers'],
  ] as const) {
    if (config.getConfigured(retiredKey) !== undefined) {
      throw new ModuleError(
        'CONFIG_INVALID',
        `Retired configuration key '${retiredKey}' is not supported in APCore Kit 0.3. Use ${replacement} instead.`,
      );
    }
  }

  // 6. Ops observability collectors & Step 11 OutcomeObservers (opt-in; zero-arg local defaults off)
  const allObservers: OutcomeObserver[] = [...(options.outcomeObservers ?? [])];
  const enableMetrics = options.enableMetrics ?? false;
  const metricsCollector = enableMetrics ? new MetricsCollector() : null;
  if (metricsCollector) {
    allObservers.push(new MetricsObserver(metricsCollector));
  }

  const declaredUsage = config.getConfigured<boolean>('sys_modules.usage.enabled') === true;
  const enableUsage = options.enableUsage ?? declaredUsage;
  const usageCollector = enableUsage ? new UsageCollector() : null;
  if (usageCollector) {
    allObservers.push(new UsageObserver(usageCollector));
  }

  const contextLogger = options.enableContextLogging
    ? new ContextLogger({
        ...options.contextLoggerOptions,
        redaction: options.contextLoggerOptions?.redaction ?? RedactionConfig.fromConfig(config),
      })
    : null;
  if (contextLogger) {
    allObservers.push(new LoggingObserver(contextLogger));
  }

  // Validate settings at startup. Governed calls capture a fresh snapshot.
  compileExecutorSettings(config);
  const executor = new Executor({
    registry,
    settingsProvider: () => compileExecutorSettings(config),
    authorizer: authorizer ?? undefined,
    approvalHandler,
    auditSink: options.auditSink,
    auditFailurePolicy: effectiveAuditFailurePolicy,
    admissionGuards: options.admissionGuards,
    resourceFactories: options.resourceFactories,
    unitOfWorkFactory: options.unitOfWorkFactory,
    outcomeObservers: allObservers,
    approvalAuditCoordinator: options.approvalAuditCoordinator,
    clock: options.clock,
    localZeroConfig: effectiveLocalZeroConfig,
    auditDisabled: effectiveAuditDisabled,
  });
  validateAndSortExtensionGraph(executor, true);

  // 8. Runtime EventEmitter attached via Core Observer hooks
  const detachObservers: Array<() => void> = [];
  const enableEvents = options.enableEvents ?? false;
  const eventEmitter = enableEvents
    ? new EventEmitter(createNodeLifecycleCallbacks())
    : null;
  if (eventEmitter) {
    detachObservers.push(
      attachRegistryObserver(eventEmitter, registry as unknown as ObservableCoreTarget),
    );
    detachObservers.push(
      attachExecutorObserver(eventEmitter, executor as unknown as ObservableCoreTarget),
    );
  }

  // 9. Runtime AsyncTaskManager & ManagedReloader
  const enableAsyncTasks = options.enableAsyncTasks ?? false;
  const asyncTaskManager = enableAsyncTasks
    ? new AsyncTaskManager(executor, options.asyncTaskOptions)
    : null;

  const reloader = options.candidateLoader
    ? new ManagedReloader(registry, options.candidateLoader, options.reloaderOptions)
    : null;

  // 10. Ops sys_modules & UsageExporter
  const auditStore = options.auditStore ?? new InMemoryAuditStore();
  const toggleState = options.toggleState ?? new ToggleState();
  const usageExporter = options.usageExporter ?? new NoopUsageExporter();

  const declaredSysModules = config.getConfigured<boolean>('sys_modules.enabled') === true;
  let sysModules: string[] = [];
  if (options.registerSysModules ?? declaredSysModules) {
    sysModules = await registerSysModules(registry, {
      config,
      authorizer: authorizer ?? undefined,
      metricsCollector,
      usageCollector,
      auditStore,
      toggleState,
      emitter: eventEmitter,
      reloader,
      includeControl: options.includeControlSysModules ?? true,
    });
  }

  // 11. Toolkit loaders + Prometheus server callback composition
  const bindingLoader = new BindingLoader();
  const schemasDir = options.schemasDir ?? config.resolvePath('schema.root') ?? './schemas';
  const schemaLoader = new SchemaLoader({ get: (key, fallback) => config.get(key, fallback) }, schemasDir);

  let prometheusServer: Server | null = null;
  if (options.prometheusServer) {
    const serverOpts =
      typeof options.prometheusServer === 'object' ? options.prometheusServer : {};
    prometheusServer = createPrometheusServer({
      ...serverOpts,
      renderMetrics: () =>
        metricsCollector ? renderPrometheusMetrics(metricsCollector, usageCollector) : '',
    });
  }

  const app = new APCoreApp(
    {
      errorCodeRegistry,
      config,
      authorizer,
      registry,
      executor,
      eventEmitter,
      asyncTaskManager,
      reloader,
      metricsCollector,
      usageCollector,
      usageExporter,
      contextLogger,
      auditStore,
      toggleState,
      bindingLoader,
      schemaLoader,
      sysModules,
      prometheusServer,
    },
    detachObservers,
  );
  app.executor.addObserver(() => {
    app._markExecutionStarted();
  });
  return app;
}
