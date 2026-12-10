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
  ErrorCodeRegistry,
  Executor,
  Registry,
  type ApprovalHandler,
  type AuditSink,
  type Authorizer,
  type ExecutionStrategy,
  type Middleware,
  type RegistryOptions,
} from 'apcore-js';
import {
  UsageCollector,
  UsageMiddleware,
} from 'apcore-js/perception';
import {
  ACL,
  ACLAuthorizer,
  Config,
  MiddlewareFactoryRegistry,
  compilePipelineConfig,
  registerConfigErrorCodes,
  type ACLOptions,
  type ConfigLoadOptions,
  type MiddlewareConfigEntry,
  type PipelineConfigInput,
} from '../config/index.js';
import {
  AsyncTaskManager,
  EventEmitter,
  ManagedReloader,
  attachEventEmitter,
  builtinMiddlewareFactories,
  registerRuntimeErrorCodes,
  type AsyncTaskManagerOptions,
  type CandidateLoader,
  type ManagedReloaderOptions,
  type ObservableCoreTarget,
} from '../runtime/index.js';
import {
  ContextLogger,
  InMemoryAuditStore,
  MetricsCollector,
  MetricsMiddleware,
  NoopUsageExporter,
  ObsLoggingMiddleware,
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
  type SchemaConfigLike,
} from '../toolkit/index.js';

export type OfficialKitLayer = 'config' | 'runtime' | 'ops' | 'toolkit';

/**
 * Register all dependency-free runtime middleware factories (`circuit_breaker`,
 * `retry`, `logging`) into a `config` `MiddlewareFactoryRegistry`.
 */
export function registerBuiltinMiddlewareFactories(
  registry: MiddlewareFactoryRegistry,
): MiddlewareFactoryRegistry {
  for (const [name, factory] of Object.entries(builtinMiddlewareFactories())) {
    registry.register(name, factory);
  }
  return registry;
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
  /** Prebuilt `Registry` or `RegistryOptions`. */
  registry?: Registry | RegistryOptions;
  /** Optional `ApprovalHandler` passed to `Executor`. */
  approvalHandler?: ApprovalHandler;
  /** Optional `AuditSink` passed to `Executor`. */
  auditSink?: AuditSink;
  /** Optional `MiddlewareFactoryRegistry`; builtin runtime factories are registered automatically. */
  middlewareFactoryRegistry?: MiddlewareFactoryRegistry;
  /** Declarative middleware entries compiled through `MiddlewareFactoryRegistry`. */
  middlewareConfig?: readonly MiddlewareConfigEntry[];
  /** Additional middleware instances appended to the `Executor`. */
  middlewares?: readonly Middleware[];
  /** Declarative pipeline config compiled via `compilePipelineConfig`. */
  pipelineConfig?: PipelineConfigInput | null;
  /** Whether to compile pipeline config in Governed Assembly Mode (default: `true`). */
  governed?: boolean;
  /** Enable `AsyncTaskManager` (default: `true`). */
  enableAsyncTasks?: boolean;
  /** Options forwarded to `AsyncTaskManager`. */
  asyncTaskOptions?: AsyncTaskManagerOptions;
  /** Optional candidate loader to wire `ManagedReloader`. */
  candidateLoader?: CandidateLoader;
  /** Additional options for `ManagedReloader` (excluding `candidateLoader`). */
  reloaderOptions?: Omit<ManagedReloaderOptions, 'candidateLoader'>;
  /** Enable in-memory `EventEmitter` attached to Registry and Executor (default: `true`). */
  enableEvents?: boolean;
  /** Register `ops` system modules into `Registry` (default: `true`). */
  registerSysModules?: boolean;
  /** Include control-plane system modules (`toggle_feature`, `update_config`, `reload_module`). Default: `true`. */
  includeControlSysModules?: boolean;
  /** Enable `MetricsCollector` + `MetricsMiddleware` (default: `true`). */
  enableMetrics?: boolean;
  /** Enable `UsageCollector` + `UsageMiddleware` (default: `true`). */
  enableUsage?: boolean;
  /** Optional `UsageExporter` (defaults to `NoopUsageExporter`). */
  usageExporter?: UsageExporter;
  /** Enable `ContextLogger` + `ObsLoggingMiddleware` (default: `false`). */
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
  readonly strategy: ExecutionStrategy | null;
  readonly pipelineWarnings: readonly string[];
  readonly middlewareFactoryRegistry: MiddlewareFactoryRegistry;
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

/**
 * Full-stack APCore host application container returned by {@link createApp}.
 */
export class APCoreApp {
  readonly errorCodeRegistry: ErrorCodeRegistry;
  readonly config: Config;
  readonly authorizer: Authorizer | null;
  readonly registry: Registry;
  readonly executor: Executor;
  readonly strategy: ExecutionStrategy | null;
  readonly pipelineWarnings: readonly string[];
  readonly middlewareFactoryRegistry: MiddlewareFactoryRegistry;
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

  constructor(components: APCoreAppComponents, detachObservers: Array<() => void>) {
    this.errorCodeRegistry = components.errorCodeRegistry;
    this.config = components.config;
    this.authorizer = components.authorizer;
    this.registry = components.registry;
    this.executor = components.executor;
    this.strategy = components.strategy;
    this.pipelineWarnings = components.pipelineWarnings;
    this.middlewareFactoryRegistry = components.middlewareFactoryRegistry;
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

  /**
   * Render Prometheus exposition text from `ops`'s `MetricsCollector` and
   * Core's `UsageCollector`.
   */
  renderPrometheusMetrics(): string {
    if (!this.metricsCollector) return '';
    return renderPrometheusMetrics(this.metricsCollector);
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

  /**
   * Detach observers and close any managed Prometheus HTTP listener.
   */
  async close(): Promise<void> {
    for (const detach of this._detachObservers) {
      detach();
    }
    this._detachObservers.length = 0;

    if (this.prometheusServer && this.prometheusServer.listening) {
      await new Promise<void>((resolveClose, rejectClose) => {
        this.prometheusServer!.close((err) => (err ? rejectClose(err) : resolveClose()));
      });
    }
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

  // 2. Config & Authorizer (ACL)
  const config =
    options.config instanceof Config
      ? options.config
      : Config.load(options.config ?? {});

  let authorizer: Authorizer | null = null;
  if (options.authorizer === null) {
    authorizer = null;
  } else if (options.authorizer !== undefined) {
    authorizer = isAuthorizer(options.authorizer)
      ? options.authorizer
      : new ACLAuthorizer(new ACL(options.authorizer));
  } else {
    authorizer = new ACLAuthorizer(new ACL({ defaultEffect: 'deny' }));
  }

  // 3. Registry
  const registry =
    options.registry instanceof Registry
      ? options.registry
      : new Registry(options.registry);

  // 4. MiddlewareFactoryRegistry (config) <- builtinMiddlewareFactories (runtime)
  const middlewareFactoryRegistry =
    options.middlewareFactoryRegistry ?? new MiddlewareFactoryRegistry();
  registerBuiltinMiddlewareFactories(middlewareFactoryRegistry);

  const middlewares: Middleware[] = [];
  if (options.middlewareConfig && options.middlewareConfig.length > 0) {
    middlewares.push(...middlewareFactoryRegistry.buildChain(options.middlewareConfig));
  }

  // 5. Ops observability collectors & middlewares
  const enableMetrics = options.enableMetrics ?? true;
  const metricsCollector = enableMetrics ? new MetricsCollector() : null;
  if (metricsCollector) {
    middlewares.push(new MetricsMiddleware(metricsCollector));
  }

  const enableUsage = options.enableUsage ?? true;
  const usageCollector = enableUsage ? new UsageCollector() : null;
  if (usageCollector) {
    middlewares.push(new UsageMiddleware(usageCollector));
  }

  const contextLogger = options.enableContextLogging
    ? new ContextLogger(options.contextLoggerOptions)
    : null;
  if (contextLogger) {
    middlewares.push(new ObsLoggingMiddleware(contextLogger));
  }

  if (options.middlewares && options.middlewares.length > 0) {
    middlewares.push(...options.middlewares);
  }

  // 6. Optional declarative pipeline compilation (config)
  let strategy: ExecutionStrategy | null = null;
  let pipelineWarnings: readonly string[] = [];
  const rawPipeline =
    options.pipelineConfig !== undefined
      ? options.pipelineConfig
      : (config.get('pipeline', null) as PipelineConfigInput | null);

  if (rawPipeline && typeof rawPipeline === 'object') {
    const compiled = compilePipelineConfig(rawPipeline, {
      governed: options.governed ?? true,
    });
    strategy = compiled.strategy;
    pipelineWarnings = compiled.warnings;
  }

  // 7. Executor
  const executor = new Executor({
    registry,
    config,
    authorizer: authorizer ?? undefined,
    approvalHandler: options.approvalHandler,
    auditSink: options.auditSink,
    middlewares,
    strategy: strategy ?? undefined,
  });

  // 8. Runtime EventEmitter attached via Core Observer hooks
  const detachObservers: Array<() => void> = [];
  const enableEvents = options.enableEvents ?? true;
  const eventEmitter = enableEvents ? new EventEmitter() : null;
  if (eventEmitter) {
    detachObservers.push(
      attachRegistryObserver(eventEmitter, registry as unknown as ObservableCoreTarget),
    );
    detachObservers.push(
      attachExecutorObserver(eventEmitter, executor as unknown as ObservableCoreTarget),
    );
  }

  // 9. Runtime AsyncTaskManager & ManagedReloader
  const enableAsyncTasks = options.enableAsyncTasks ?? true;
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

  let sysModules: string[] = [];
  if (options.registerSysModules ?? true) {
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
  const schemaLoader = new SchemaLoader(config as unknown as SchemaConfigLike, options.schemasDir);

  let prometheusServer: Server | null = null;
  if (options.prometheusServer) {
    const serverOpts =
      typeof options.prometheusServer === 'object' ? options.prometheusServer : {};
    prometheusServer = createPrometheusServer({
      ...serverOpts,
      renderMetrics: () =>
        metricsCollector ? renderPrometheusMetrics(metricsCollector) : '',
    });
  }

  return new APCoreApp(
    {
      errorCodeRegistry,
      config,
      authorizer,
      registry,
      executor,
      strategy,
      pipelineWarnings,
      middlewareFactoryRegistry,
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
}
