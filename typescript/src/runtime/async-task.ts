/** Background module execution and asynchronous task persistence. */

import { randomUUID } from 'node:crypto';
import {
  ACLDeniedError,
  Context,
  ErrorCodes,
  Executor,
  InvalidInputError,
  ModuleError,
  type CancelToken,
} from 'apcore-js';
import { RUNTIME_ERROR_CODE, TaskLimitExceededError } from './errors.js';
import { invocationAuditMetadata, type InvocationAuditMetadata } from '../internal/audit-metadata.js';
import { waitForBackoff } from './backoff.js';

export enum TaskStatus {
  PENDING = 'pending',
  RUNNING = 'running',
  COMPLETED = 'completed',
  FAILED = 'failed',
  CANCELLED = 'cancelled',
}

const TERMINAL_STATUSES = new Set([TaskStatus.COMPLETED, TaskStatus.FAILED, TaskStatus.CANCELLED]);

export interface TaskInfo {
  readonly taskId: string;
  readonly moduleId: string;
  readonly status: TaskStatus;
  readonly ownerCallerId?: string | null;
  readonly audit?: InvocationAuditMetadata;
  readonly submittedAt: number;
  readonly startedAt: number | null;
  readonly completedAt: number | null;
  readonly result: Record<string, unknown> | null;
  readonly error: string | null;
  readonly retryCount: number;
  readonly maxRetries: number;
  /** Whether `result` was projected for redaction before persistence. */
  readonly resultProjected?: boolean;
}

/**
 * Pluggable task storage backend.
 *
 * Spec D-17 (apcore v0.22.0): every method MUST be asynchronous so that
 * Redis-, SQL-, and other I/O-backed stores can be plugged in without
 * blocking the event loop. `InMemoryTaskStore` exposes async signatures
 * even though its operations are CPU-only — uniform shape lets stores
 * compose generically. Supersedes the partially-sync contract that
 * existed in apcore-typescript through v0.21.x.
 */
export interface TaskStore {
  save(task: TaskInfo): Promise<void>;
  get(taskId: string): Promise<TaskInfo | null>;
  list(status?: TaskStatus): Promise<TaskInfo[]>;
  delete(taskId: string): Promise<void>;
  listExpired(beforeTimestamp: number): Promise<TaskInfo[]>;
}

export class InMemoryTaskStore implements TaskStore {
  private readonly _data: Map<string, TaskInfo> = new Map();

  async save(task: TaskInfo): Promise<void> {
    this._data.set(task.taskId, structuredClone(task));
  }

  async get(taskId: string): Promise<TaskInfo | null> {
    return this._data.get(taskId) ?? null;
  }

  async list(status?: TaskStatus): Promise<TaskInfo[]> {
    const all = [...this._data.values()];
    return status ? all.filter(t => t.status === status) : all;
  }

  async delete(taskId: string): Promise<void> {
    this._data.delete(taskId);
  }

  async listExpired(beforeTimestamp: number): Promise<TaskInfo[]> {
    return [...this._data.values()].filter(
      t => TERMINAL_STATUSES.has(t.status) && t.completedAt !== null && t.completedAt < beforeTimestamp,
    );
  }
}

export class TaskRetryConfig {
  readonly maxRetries: number;
  readonly retryDelayMs: number;
  readonly backoffMultiplier: number;
  readonly maxRetryDelayMs: number;

  constructor(options: {
    maxRetries?: number;
    retryDelayMs?: number;
    backoffMultiplier?: number;
    maxRetryDelayMs?: number;
  } = {}) {
    this.maxRetries = options.maxRetries ?? 0;
    this.retryDelayMs = options.retryDelayMs ?? 1000;
    this.backoffMultiplier = options.backoffMultiplier ?? 2;
    this.maxRetryDelayMs = options.maxRetryDelayMs ?? 60_000;
    if (!Number.isSafeInteger(this.maxRetries) || this.maxRetries < 0) {
      throw new InvalidInputError("maxRetries must be a non-negative integer");
    }
    if (![this.retryDelayMs, this.backoffMultiplier, this.maxRetryDelayMs].every(
      (value) => Number.isFinite(value) && value >= 0,
    ) || this.maxRetryDelayMs > 2_147_483_647) {
      throw new InvalidInputError("Invalid task retry backoff");
    }
  }

  computeDelayMs(attempt: number): number {
    if (this.retryDelayMs === 0) return 0;
    return Math.min(this.retryDelayMs * this.backoffMultiplier ** attempt, this.maxRetryDelayMs);
  }
}

export interface TaskSubmitOptions {
  context?: Context | null;
  onTaskAllocated?: (taskId: string) => void;
  retry?: TaskRetryConfig;
  /**
   * Optional per-attempt factory returning a projector applied to a successful
   * module result before it is persisted. The factory runs after the task
   * transitions to RUNNING, so it captures the producing registration.
   */
  projectResult?: () =>
    | ((result: Record<string, unknown>) => Record<string, unknown>)
    | undefined;
}

export interface ReaperHandle {
  stop(): Promise<void>;
}

interface InternalTask {
  cancelled: boolean;
  // D-18 (apcore v0.22.0): the same CancelToken is wired into the per-attempt
  // child Context so `cancel()` produces a real AbortSignal abort at the next
  // Web-API await point inside the executing module — not merely a cooperative
  // flag.
  cancelToken: CancelToken;
  worker?: Promise<void>;
}

export interface ExecutorProtocol {
  callAsync(
    moduleId: string,
    inputs?: Record<string, unknown>,
    context?: Context,
  ): Promise<Record<string, unknown>>;
}

export interface AsyncTaskManagerOptions {
  store?: TaskStore;
  maxConcurrent?: number;
  maxTasks?: number;
}

/**
 * Manages background execution of modules via Promises.
 *
 * Uses a simple counter-based concurrency limiter instead of a semaphore.
 */
export class AsyncTaskManager {
  readonly supportsTaskAllocationCallback = true;
  /** Whether the task store was created exclusively for this manager. */
  readonly ownsPrivateTaskStore: boolean;
  private readonly _executor: ExecutorProtocol;
  private readonly _store: TaskStore;
  private readonly _maxConcurrent: number;
  private readonly _maxTasks: number;
  private readonly _internal: Map<string, InternalTask> = new Map();
  private readonly _workers: Set<Promise<void>> = new Set();
  private readonly _taskTransitions = new Map<string, Promise<void>>();
  private readonly _pendingTerminals = new Map<string, TaskInfo>();
  private _runningCount: number = 0;
  private readonly _waitQueue: Array<() => void> = [];
  private _reaper: ReaperHandle | null = null;
  private _closed = false;
  /**
   * Admission serializer for {@link submit} (mirrors apcore-python's
   * `_admission_lock` and apcore-rust's `admission_lock`). A single-threaded
   * event loop needs no mutex primitive — chaining the critical section onto
   * one promise is enough to make "count the active tasks, then persist the
   * PENDING record" atomic with respect to other submits.
   */
  private _admitChain: Promise<unknown> = Promise.resolve();

  constructor(executor: ExecutorProtocol, options?: AsyncTaskManagerOptions);
  constructor(options: AsyncTaskManagerOptions & { executor: ExecutorProtocol });
  constructor(
    executorOrOptions: ExecutorProtocol | (AsyncTaskManagerOptions & { executor: ExecutorProtocol }),
    options: AsyncTaskManagerOptions = {},
  ) {
    const opts = 'executor' in executorOrOptions ? executorOrOptions : options;
    this._executor = 'executor' in executorOrOptions ? executorOrOptions.executor : executorOrOptions;
    this.ownsPrivateTaskStore = opts.store == null;
    this._store = opts.store ?? new InMemoryTaskStore();
    this._maxConcurrent = opts.maxConcurrent ?? 100;
    this._maxTasks = opts.maxTasks ?? 1000;
    if (![this._maxConcurrent, this._maxTasks].every(value => Number.isSafeInteger(value) && value > 0)) {
      throw new InvalidInputError('maxConcurrent and maxTasks must be positive integers');
    }
  }

  get store(): TaskStore {
    return this._store;
  }

  /**
   * Submit a module for background execution.
   *
   * Returns the generated task_id. Async to satisfy the cross-SDK protocol contract.
   */
  async submit(
    moduleId: string,
    inputs: Record<string, unknown> = {},
    contextOrOptions?: Context | TaskSubmitOptions,
  ): Promise<string> {
    const opts = contextOrOptions && !('traceId' in contextOrOptions) ? contextOrOptions : undefined;
    const context = contextOrOptions && 'traceId' in contextOrOptions ? contextOrOptions : opts?.context;
    const taskId = `task-${randomUUID()}`;
    const retry = opts?.retry ?? null;
    const projectResult = opts?.projectResult;
    const info: TaskInfo = {
      taskId,
      moduleId,
      ownerCallerId: context?.callerId ?? context?.identity?.id ?? null,
      status: TaskStatus.PENDING,
      submittedAt: Date.now() / 1000,
      startedAt: null,
      completedAt: null,
      result: null,
      error: null,
      retryCount: 0,
      maxRetries: retry?.maxRetries ?? 0,
    };

    // Check capacity and persist the PENDING record atomically. Both steps
    // await, and without the admission serializer a second submit interleaves
    // between them: at `maxTasks: 1` with an empty store, two concurrent
    // submits both observed active=0 and both persisted, leaving two PENDING
    // tasks under a cap of one and never raising TaskLimitExceededError.
    // apcore-python holds `_admission_lock` across the same pair and
    // apcore-rust holds `admission_lock`.
    //
    // A-D-AT-01 (apcore v0.22.0): max_tasks counts active (PENDING|RUNNING)
    // tasks only — completed/failed/cancelled tasks remain in `_internal` for
    // bookkeeping but must not count toward the live concurrency cap. Mirrors
    // Python `_ACTIVE_STATUSES` filter.
    await this._admit(async () => {
      if (this._closed) throw new InvalidInputError("Task manager is shut down");
      const active = await this._countActiveTasks();
      if (active >= this._maxTasks) {
        throw new TaskLimitExceededError(this._maxTasks);
      }
      opts?.onTaskAllocated?.(taskId);
      try {
        await this._store.save(info);
      } catch (error) {
        try { await this._store.delete(taskId); } catch { /* preserve the admission failure */ }
        throw error;
      }

      const scope = (context ?? Context.create()).deriveCancellationScope();
      const internal: InternalTask = { cancelled: false, cancelToken: scope.cancelToken };
      this._internal.set(taskId, internal);
      this._enqueue(taskId, moduleId, inputs, scope.context, retry, internal, scope.dispose, projectResult);
    });
    return taskId;
  }

  /**
   * Return the TaskInfo for a task, or null if not found.
   */
  async getStatus(taskId: string, callerId?: string | null): Promise<TaskInfo | null> {
    if (this._pendingTerminals.has(taskId)) {
      await this._transition(taskId, () => this._flushTerminal(taskId));
    }
    const info = await this._store.get(taskId);
    if (!info) return null;
    this._assertOwner(info, callerId);
    return structuredClone(info);
  }

  /**
   * Return the result of a completed task.
   *
   * Throws if the task is not found or not in COMPLETED status.
   */
  async getResult(taskId: string, callerId?: string | null): Promise<Record<string, unknown>> {
    const info = await this.getStatus(taskId, callerId);
    if (!info) {
      throw new Error(`Task not found: ${taskId}`);
    }
    if (info.status !== TaskStatus.COMPLETED) {
      throw new Error(`Task ${taskId} is not completed (status=${info.status})`);
    }
    return info.result!;
  }

  /**
   * Cancel a running or pending task.
   *
   * Returns true if the task was successfully marked as cancelled.
   *
   * D-18 (v0.22.0): calling `cancel()` aborts the running executor invocation
   * via the CancelToken's underlying AbortSignal — modules performing standard
   * Web-API I/O (`fetch`, `setTimeout`, Web Streams) participate in real abort.
   */
  async cancel(taskId: string, callerId?: string | null): Promise<boolean> {
    const transition = await this._transition(taskId, async () => {
      const info = await this._store.get(taskId);
      if (info) this._assertOwner(info, callerId);
      if (this._pendingTerminals.has(taskId)) {
        // Module execution already produced a terminal outcome that is only
        // awaiting storage recovery. Attempt one flush, but never rewrite the
        // outcome as CANCELLED or drop the pending snapshot.
        try {
          await this._flushTerminal(taskId);
        } catch {
          // Keep the pending terminal snapshot for the next recovery pass.
        }
        return { cancelled: false } as const;
      }
      if (!info || (info.status !== TaskStatus.PENDING && info.status !== TaskStatus.RUNNING)) {
        return { cancelled: false } as const;
      }

      // Commit the cancellation before stopping the worker. If the store
      // rejects the write, the worker can still publish its terminal result.
      await this._store.save({ ...info, status: TaskStatus.CANCELLED, completedAt: Date.now() / 1000 });
      this._pendingTerminals.delete(taskId);

      // Shared stores can hold active tasks with no local worker to signal.
      const internal = this._internal.get(taskId);
      if (internal) {
        internal.cancelled = true;
        internal.cancelToken.cancel();
      }

      return { cancelled: true, worker: internal?.worker } as const;
    });
    if (transition.cancelled) await transition.worker;
    return transition.cancelled;
  }

  private _assertOwner(info: TaskInfo, callerId?: string | null): void {
    if (callerId != null && info.ownerCallerId != null && info.ownerCallerId !== callerId) {
      throw new ACLDeniedError(callerId, info.moduleId, {
        details: { task_id: info.taskId, reason: `Caller '${callerId}' does not own task '${info.taskId}'` },
      });
    }
  }

  /**
   * Return all tasks, optionally filtered by status.
   */
  async listTasks(status?: string): Promise<TaskInfo[]> {
    const items = await this._store.list(status as TaskStatus | undefined);
    this._retryPendingTerminals();
    return items.map(item => structuredClone(item));
  }

  /**
   * Remove terminal-state tasks older than maxAgeSeconds seconds.
   *
   * Returns the number of tasks removed.
   */
  async cleanup(maxAgeSeconds: number = 3600): Promise<number> {
    if (!Number.isFinite(maxAgeSeconds) || maxAgeSeconds < 0) {
      throw new InvalidInputError("maxAgeSeconds must be finite and non-negative");
    }
    const threshold = Date.now() / 1000 - maxAgeSeconds;
    let removed = 0;

    for (const task of await this.listTasks()) {
      if (!TERMINAL_STATUSES.has(task.status)) continue;
      const refTime = task.completedAt ?? task.submittedAt;
      if (refTime <= threshold) {
        await this._store.delete(task.taskId);
        this._internal.delete(task.taskId);
        removed++;
      }
    }

    return removed;
  }

  /**
   * Cancel all pending and running tasks and wait for them to settle.
   */
  async shutdown(): Promise<void> {
    this._closed = true;
    // Stop the reaper BEFORE anything else, matching apcore-python
    // (`await self.stop_reaper()`) and apcore-rust (`self.stop_reaper()`), both
    // of which do it as their first statement. This used to run after the
    // cancellations had settled, which leaks no timer — the throw comes later —
    // but does leave a sweep able to fire *during* the cancel loop and delete
    // records the loop is walking. The window is real whenever shutdown is slow:
    // a remote store, a large task set, or D-122's best-effort loop grinding
    // through a backend that is failing every write.
    if (this._reaper) {
      await this._reaper.stop();
    }
    await this._admitChain;

    // Physical workers remain owned even after terminal records are reclaimed.
    const workers = [...this._workers];
    for (const internal of this._internal.values()) {
      internal.cancelled = true;
      internal.cancelToken.cancel();
    }
    const cancels: Promise<boolean>[] = [];
    let listFailure: { error: unknown } | undefined;
    try {
      for (const task of await this._store.list()) {
        if ((task.status === TaskStatus.PENDING || task.status === TaskStatus.RUNNING) &&
            !this._pendingTerminals.has(task.taskId)) {
          cancels.push(this.cancel(task.taskId));
        }
      }
    } catch (error) {
      listFailure = { error };
    }
    const outcomes = await Promise.allSettled(cancels);
    await Promise.allSettled(workers);
    const finalizeFailures: unknown[] = [];
    for (const taskId of [...this._pendingTerminals.keys()]) {
      try {
        await this._transition(taskId, () => this._flushTerminal(taskId, true));
      } catch (error) {
        finalizeFailures.push(error);
      }
    }
    const failedCancel = outcomes.find((outcome) => outcome.status === 'rejected');
    if (listFailure !== undefined) throw listFailure.error;
    if (failedCancel?.status === 'rejected') throw failedCancel.reason;
    if (finalizeFailures.length > 0) throw finalizeFailures[0];
  }

  /**
   * Run `critical` with exclusive access to the submit admission section.
   *
   * Each call chains onto the previous one, so the check-then-save pair runs
   * to completion before the next submit starts its own check. A rejected
   * critical section (typically {@link TaskLimitExceededError}) must not
   * poison the chain for later submits, so the chain itself continues from a
   * settled promise whose outcome is discarded — the rejection is still
   * delivered to this caller through the returned promise.
   */
  private _admit<T>(critical: () => Promise<T>): Promise<T> {
    const run = this._admitChain.then(critical, critical);
    this._admitChain = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }

  /** Serialize read/check/write transitions for one task in this manager. */
  private _transition<T>(taskId: string, transition: () => Promise<T>): Promise<T> {
    const run = (this._taskTransitions.get(taskId) ?? Promise.resolve()).then(transition);
    const release = (): void => {
      if (this._taskTransitions.get(taskId) === tail) this._taskTransitions.delete(taskId);
    };
    const tail = run.then(release, release);
    this._taskTransitions.set(taskId, tail);
    return run;
  }

  /** Retry a transient write without replaying the module invocation. */
  private _saveRunnerState(
    taskId: string,
    internal: InternalTask,
    update: (current: TaskInfo) => TaskInfo,
  ): Promise<TaskInfo | null> {
    return this._transition(taskId, async () => {
      if (internal.cancelled) return null;
      // Re-read for changes submitted by other managers. A shared backend
      // would need conditional writes to serialize across manager instances.
      const current = await this._store.get(taskId);
      if (internal.cancelled || current === null || TERMINAL_STATUSES.has(current.status)) return null;
      const info = update(current);
      try {
        await this._store.save(info);
      } catch {
        const latest = await this._store.get(taskId);
        if (internal.cancelled || latest === null || TERMINAL_STATUSES.has(latest.status)) return null;
        await this._store.save(info);
      }
      return internal.cancelled ? null : info;
    });
  }

  private async _recordRunnerFailure(taskId: string, internal: InternalTask, error: unknown): Promise<void> {
    try {
      await this._saveRunnerState(taskId, internal, (current) => ({
        ...current,
        status: TaskStatus.FAILED,
        completedAt: Date.now() / 1000,
        error: error instanceof Error ? error.message : String(error),
      }));
    } catch (storeError) {
      console.warn(`[apcore:async-task] Could not persist failure for '${taskId}':`, storeError);
    }
  }

  /** Retain a completed attempt's result across store errors. */
  private async _publishTerminal(info: TaskInfo, internal: InternalTask): Promise<void> {
    if (internal.cancelled && !(info.status === TaskStatus.CANCELLED && info.audit)) return;
    // Record the determined outcome synchronously: a cancellation arriving
    // before this publish reaches the transition queue must already observe
    // the pending terminal instead of overwriting it.
    this._pendingTerminals.set(info.taskId, info);
    await this._transition(info.taskId, async () => {
      try {
        try {
          await this._flushTerminal(info.taskId);
        } catch {
          // The write may have committed despite the error. Re-read first.
          await this._flushTerminal(info.taskId);
        }
      } catch {
        // Keep the terminal snapshot for the next status or admission check.
        console.warn(`[apcore:async-task] Terminal state for '${info.taskId}' is awaiting persistence`);
      }
    });
  }

  private async _flushTerminal(taskId: string, final = false): Promise<void> {
    const pending = this._pendingTerminals.get(taskId);
    if (pending === undefined) return;
    let current: TaskInfo | null;
    try {
      current = await this._store.get(taskId);
    } catch (error) {
      if (!final || (error instanceof ModuleError && error.retryable === false)) throw error;
      // Retry the read without degrading the result. Read failures provide no
      // evidence that the backend refuses the completed payload.
      current = await this._store.get(taskId);
    }
    if (current !== null && !TERMINAL_STATUSES.has(current.status)) {
      try {
        await this._store.save(pending);
      } catch (error) {
        const rejectedResult = pending.status === TaskStatus.COMPLETED && (final || (
          error instanceof ModuleError && error.code === RUNTIME_ERROR_CODE.TASK_STORE_UNAVAILABLE &&
          error.retryable === false
        ));
        if (rejectedResult) {
          // Recheck the stored record on the next flush before publishing the
          // fallback. A store may have committed despite reporting an error.
          this._pendingTerminals.set(taskId, {
            ...pending,
            status: TaskStatus.FAILED,
            result: null,
            error: 'Task result could not be persisted',
            resultProjected: false,
          });
          if (final) return this._flushTerminal(taskId, true);
        }
        throw error;
      }
    } else if (current?.status === TaskStatus.CANCELLED && pending.status === TaskStatus.CANCELLED && pending.audit) {
      await this._store.save({ ...current, audit: pending.audit });
    }
    this._pendingTerminals.delete(taskId);
  }

  private _retryPendingTerminals(): void {
    for (const taskId of this._pendingTerminals.keys()) {
      if (!this._taskTransitions.has(taskId)) {
        // A task's own status request can still observe its persistence
        // error. Enumeration and admission only depend on their store reads.
        void this._transition(taskId, () => this._flushTerminal(taskId)).catch(() => undefined);
      }
    }
  }

  /** Count tasks in PENDING or RUNNING state across the store. */
  private async _countActiveTasks(): Promise<number> {
    let count = 0;
    for (const t of await this.listTasks()) {
      if (t.status === TaskStatus.PENDING || t.status === TaskStatus.RUNNING) {
        count++;
      }
    }
    return count;
  }

  /**
   * Start a background reaper that periodically deletes expired terminal tasks.
   *
   * Returns a handle to stop the reaper. Throws `ModuleError` with code
   * `REAPER_ALREADY_RUNNING` if a reaper is already running.
   *
   * Spec `docs/features/async-tasks.md` "Contract: AsyncTaskManager.start_reaper"
   * (decision D-11) names `await manager.startReaper(...) -> Promise<ReaperHandle>`
   * as the canonical TypeScript signature, uniform with Python's `await
   * manager.start_reaper(...)` and Rust's `.start_reaper(...).await`. There is
   * no async setup this manager needs to perform before the reaper is ready
   * today — the sweep loop's own `await`s (`this._store.listExpired(...)`,
   * `this._store.delete(...)`) already happen inside the scheduled `sweep()`
   * closure, never before the handle is returned — so this method is
   * deliberately NOT declared `async`; it stays synchronous end to end and
   * wraps only the returned handle in `Promise.resolve(...)`. That preserves
   * the existing idempotency guard below as a genuine SYNCHRONOUS throw
   * (a caller doing `manager.startReaper()` a second time while one is
   * running still throws immediately, rather than the throw being swallowed
   * into a rejected Promise the caller may never await) while still handing
   * back a real `Promise<ReaperHandle>` for a future implementation that
   * *does* need to await something first.
   */
  startReaper(opts: { ttlSeconds?: number; sweepIntervalMs?: number } = {}): Promise<ReaperHandle> {
    if (this._closed) throw new InvalidInputError("Task manager is shut down");
    if (this._reaper !== null) {
      throw new ModuleError(
        RUNTIME_ERROR_CODE.REAPER_ALREADY_RUNNING,
        '[apcore:async-task] Reaper already running; call stop() before starting again',
      );
    }

    const ttlSeconds = opts.ttlSeconds ?? 3600;
    const sweepIntervalMs = opts.sweepIntervalMs ?? 300000;
    if (!Number.isFinite(ttlSeconds) || ttlSeconds < 0) {
      throw new InvalidInputError("ttlSeconds must be finite and non-negative");
    }
    if (!Number.isSafeInteger(sweepIntervalMs) || sweepIntervalMs < 1 || sweepIntervalMs > 2_147_483_647) {
      throw new InvalidInputError("sweepIntervalMs must be a valid timer interval");
    }

    let stopped = false;
    let timeoutHandle: ReturnType<typeof setTimeout> | null = null;
    let activeSweep: Promise<void> | null = null;
    let stopping: Promise<void> | null = null;

    const sweep = async (): Promise<void> => {
      if (stopped) return;
      const threshold = Date.now() / 1000 - ttlSeconds;
      try {
        const expired = await this._store.listExpired(threshold);
        for (const task of expired) {
          await this._store.delete(task.taskId);
          this._internal.delete(task.taskId);
        }
      } catch (err) {
        console.warn('[apcore:async-task] Reaper sweep failed:', err);
      }
      if (!stopped) {
        timeoutHandle = setTimeout(() => { activeSweep = sweep(); }, sweepIntervalMs);
      }
    };

    timeoutHandle = setTimeout(() => { activeSweep = sweep(); }, sweepIntervalMs);

    const handle: ReaperHandle = {
      stop: (): Promise<void> => {
        if (stopping) return stopping;
        stopped = true;
        if (timeoutHandle !== null) {
          clearTimeout(timeoutHandle);
          timeoutHandle = null;
        }
        stopping = Promise.resolve(activeSweep).then(() => {
          if (this._reaper === handle) this._reaper = null;
        });
        return stopping;
      },
    };

    this._reaper = handle;
    return Promise.resolve(handle);
  }

  private _acquireSlot(signal: AbortSignal): Promise<boolean> {
    if (signal.aborted) return Promise.resolve(false);
    if (this._runningCount < this._maxConcurrent) {
      this._runningCount++;
      return Promise.resolve(true);
    }
    return new Promise<boolean>((resolve) => {
      const ready = () => {
        signal.removeEventListener("abort", cancel);
        this._runningCount++;
        resolve(true);
      };
      const cancel = () => {
        const index = this._waitQueue.indexOf(ready);
        if (index !== -1) this._waitQueue.splice(index, 1);
        resolve(false);
      };
      this._waitQueue.push(ready);
      signal.addEventListener("abort", cancel, { once: true });
    });
  }

  private _releaseSlot(): void {
    this._runningCount--;
    if (this._waitQueue.length > 0) {
      const next = this._waitQueue.shift()!;
      next();
    }
  }

  private _enqueue(
    taskId: string,
    moduleId: string,
    inputs: Record<string, unknown>,
    taskContext: Context,
    retry: TaskRetryConfig | null,
    internal: InternalTask,
    disposeScope: () => void,
    projectResult?: TaskSubmitOptions["projectResult"],
  ): void {
    const cancelToken = internal.cancelToken;
    const run = async (): Promise<void> => {
      // slotHeld tracks whether we currently hold a concurrency slot.
      // We release it during backoff waits so other tasks can run.
      let slotHeld = false;

      try {
        // eslint-disable-next-line no-constant-condition
        while (true) {
          slotHeld = await this._acquireSlot(cancelToken.signal);

          if (!slotHeld || cancelToken.isCancelled) {
            const info = await this._store.get(taskId);
            if (info !== null && !TERMINAL_STATUSES.has(info.status)) {
              await this._publishTerminal({ ...info, status: TaskStatus.CANCELLED, completedAt: Date.now() / 1000 }, internal);
            }
            return;
          }
          const info = await this._saveRunnerState(taskId, internal, (current) => ({
            ...current,
            status: TaskStatus.RUNNING,
            startedAt: current.startedAt ?? Date.now() / 1000,
          }));
          if (info === null || internal.cancelled) return;

          const capture = taskContext.withAuditDiagnosticCapture();
          let projector: ((result: Record<string, unknown>) => Record<string, unknown>) | undefined;
          let attempt: { result: Record<string, unknown> } | { error: unknown };
          try {
            projector = projectResult?.();
            let result = await this._executor.callAsync(moduleId, inputs, capture.context);
            if (projector !== undefined) result = projector(result);
            attempt = { result };
          } catch (error) {
            attempt = { error };
          }

          const diagnostic = capture.diagnostic();
          const failure = 'error' in attempt && attempt.error instanceof ModuleError ? attempt.error : null;
          const audit = invocationAuditMetadata(diagnostic, 'error' in attempt ? failure?.code ?? 'GENERAL_INTERNAL_ERROR' : undefined);
          const state = capture.settledExecutionState() ?? diagnostic?.executionState ??
            (this._executor instanceof Executor ? undefined : failure?.details.execution_state);
          if (cancelToken.isCancelled || diagnostic?.moduleOutcome === 'cancelled') {
            await this._publishTerminal({ ...info, audit, status: TaskStatus.CANCELLED, completedAt: Date.now() / 1000 }, internal);
            return;
          }
          if ('result' in attempt) {
            const { result } = attempt;
            await this._publishTerminal({
              ...info, audit, status: TaskStatus.COMPLETED, completedAt: Date.now() / 1000, result,
              resultProjected: projector !== undefined,
            }, internal);
            return;
          }

          if (retry && info.retryCount < retry.maxRetries && failure?.retryable === true &&
              failure.code !== ErrorCodes.CALL_BUDGET_EXCEEDED && diagnostic?.retryable !== false && state === 'not_executed') {
            const delay = retry.computeDelayMs(info.retryCount);
            const pending = await this._saveRunnerState(taskId, internal, (current) => ({
              ...current, status: TaskStatus.PENDING, retryCount: current.retryCount + 1,
            }));
            if (pending === null) return;

            // Publish the logical retry outcome promptly, but do not let a
            // retry or another task overlap this attempt's deferred finalizers.
            await cancelToken.drain();
            this._releaseSlot();
            slotHeld = false;

            if (!cancelToken.isCancelled) {
              try { await waitForBackoff(delay, cancelToken.signal); } catch (error) {
                if (!cancelToken.isCancelled) throw error;
              }
            }
            if (cancelToken.isCancelled) {
              await this._publishTerminal({ ...pending, audit, status: TaskStatus.CANCELLED, completedAt: Date.now() / 1000 }, internal);
              return;
            }
            // Loop continues: re-acquire slot and retry
          } else {
            const error = attempt.error instanceof Error ? attempt.error.message : String(attempt.error);
            await this._publishTerminal({
              ...info, audit, status: TaskStatus.FAILED, completedAt: Date.now() / 1000, error: audit ? "Invocation audit failed" : error,
            }, internal);
            return;
          }
        }
      } catch (error) {
        console.warn('[apcore:async-task] Unexpected error in task runner:', error);
        await this._recordRunnerFailure(taskId, internal, error);
      } finally {
        await cancelToken.drain();
        if (slotHeld) this._releaseSlot();
        disposeScope();
        // The handle holds a Promise, a resolve closure and a live
        // AbortController; keeping one per completed task for the lifetime of
        // a long-lived manager is a leak, because the only other removals —
        // `cleanup()` and the reaper sweep — are opt-in (async-tasks.md
        // section 1.3: "The Reaper MUST be opt-in"). apcore-python pops its
        // handle in a done-callback and apcore-rust removes it at the end of
        // the spawned task. Those other removals stay as belt and braces for
        // tasks whose runner never started.
        this._internal.delete(taskId);
      }
    };

    const worker = run();
    internal.worker = worker;
    this._workers.add(worker);
    void worker.then(() => { this._workers.delete(worker); });
  }

}
