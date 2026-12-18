/**
 * APCore Kit `runtime` layer: AsyncTaskManager, resilience middlewares, minimal
 * in-memory EventEmitter, and ManagedReloader.
 *
 * Depends strictly on `apcore-js` (Core) — zero `config`, `ops`, `toolkit`, `packs`,
 * `app`, or caller surface imports.
 */

export {
  RUNTIME_ERROR_CODE,
  RUNTIME_ERROR_CODES,
  RUNTIME_ERROR_RECOVERY_METADATA,
  registerRuntimeErrorCodes,
} from "./errors.js";

export {
  DEFAULT_EVENT_RETRY,
  EventEmitter,
  attachEventEmitter,
  computeEventRetryDelayMs,
  matchGlobA25,
} from "./events.js";
export type {
  ApCoreEvent,
  EventRetryConfig,
  EventSubscriber,
  ObservableCoreTarget,
} from "./events.js";

export {
  CircuitBreakerState,
} from "./middleware.js";
export type {
  CircuitBreakerOptions,
  RetryConfig,
} from "./middleware.js";

export { AsyncTaskManager, InMemoryTaskStore, TaskRetryConfig, TaskStatus } from "./async-task.js";
export type { AsyncTaskManagerOptions, ExecutorProtocol, ReaperHandle, TaskInfo, TaskStore, TaskSubmitOptions } from "./async-task.js";

export { ManagedReloader } from "./reloader.js";
export type {
  CandidateLoader,
  ManagedReloaderOptions,
  ModuleReloader,
  OnDrainAborted,
  ReloadOutcome,
  ReloadResult,
  ReloadTimeoutPolicy,
} from "./reloader.js";

export { CircuitBreakerOpenError, TaskLimitExceededError, TaskStoreError } from "./errors.js";

export {
  CircuitBreakerGuard,
  OuterRetryDriver,
  shouldRetryOutcome,
} from "./resilience.js";
export type {
  CircuitBreakerGuardOptions,
  OuterRetryConfig,
} from "./resilience.js";
