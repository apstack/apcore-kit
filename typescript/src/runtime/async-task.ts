/**
 * AsyncTaskManager for background module execution in `apcore-kit/runtime`.
 */

import crypto from "node:crypto";
import { ACLDeniedError, CancelToken, Context, TaskLimitExceededError } from "apcore-js";

export enum TaskStatus {
  PENDING = "pending",
  RUNNING = "running",
  COMPLETED = "completed",
  FAILED = "failed",
  CANCELLED = "cancelled",
}

export interface TaskInfo {
  readonly taskId: string;
  readonly moduleId: string;
  readonly ownerCallerId: string | null;
  status: TaskStatus;
  readonly createdAt: string;
  startedAt: string | null;
  completedAt: string | null;
  result: Record<string, unknown> | null;
  error: string | null;
}

export interface TaskStore {
  set(task: TaskInfo): void;
  get(taskId: string): TaskInfo | undefined;
  delete(taskId: string): boolean;
  values(): IterableIterator<TaskInfo>;
}

export class InMemoryTaskStore implements TaskStore {
  private readonly _tasks = new Map<string, TaskInfo>();
  set(task: TaskInfo): void {
    this._tasks.set(task.taskId, task);
  }
  get(taskId: string): TaskInfo | undefined {
    return this._tasks.get(taskId);
  }
  delete(taskId: string): boolean {
    return this._tasks.delete(taskId);
  }
  values(): IterableIterator<TaskInfo> {
    return this._tasks.values();
  }
}

export interface ExecutorProtocol {
  callAsync(
    moduleId: string,
    inputs?: Record<string, unknown>,
    context?: Context,
  ): Promise<Record<string, unknown>>;
}

export interface AsyncTaskManagerOptions {
  maxConcurrent?: number;
  store?: TaskStore;
}

function bindCancelToken(base: Context | undefined, token: CancelToken): Context {
  if (!base) {
    return new Context(
      crypto.randomUUID().replace(/-/g, ""),
      null,
      [],
      null,
      null,
      null,
      {},
      token,
    );
  }
  return new Context(
    base.traceId,
    base.callerId,
    [...(base.callChain ?? [])],
    base.executor,
    base.identity,
    base.redactedInputs,
    base.data,
    token,
    base.services,
    base.globalDeadline,
    base.redactedOutput,
    base.idempotencyKey,
    base.clock,
  );
}

export class AsyncTaskManager {
  private readonly _executor: ExecutorProtocol;
  private readonly _maxConcurrent: number;
  private readonly _store: TaskStore;
  private readonly _tokens = new Map<string, CancelToken>();
  private _activeCount = 0;

  /** Core contract flag: scoped task ownership can be tracked per caller. */
  readonly supportsTaskAllocationCallback = true;

  constructor(executor: ExecutorProtocol, options: AsyncTaskManagerOptions = {}) {
    this._executor = executor;
    this._maxConcurrent = options.maxConcurrent ?? 100;
    this._store = options.store ?? new InMemoryTaskStore();
  }

  /** Task store shared with aliases; private only when this manager created it. */
  get store(): TaskStore {
    return this._store;
  }

  get ownsPrivateTaskStore(): boolean {
    return this._store instanceof InMemoryTaskStore;
  }

  /** Snapshot of every task currently retained by the store. */
  listTasks(): TaskInfo[] {
    return [...this._store.values()];
  }

  async submit(
    moduleId: string,
    inputs?: Record<string, unknown>,
    contextOrOptions?: Context | { context?: Context; onTaskAllocated?: (taskId: string) => void },
  ): Promise<string> {
    const options =
      contextOrOptions && typeof contextOrOptions === "object" && !("traceId" in contextOrOptions)
        ? (contextOrOptions as { context?: Context; onTaskAllocated?: (taskId: string) => void })
        : undefined;
    const context = options ? options.context : (contextOrOptions as Context | undefined);
    if (this._activeCount >= this._maxConcurrent) {
      throw new TaskLimitExceededError(this._maxConcurrent, {
        details: { active_count: this._activeCount },
      });
    }
    const taskId = `task-${crypto.randomUUID()}`;
    const ownerCallerId = context?.callerId ?? context?.identity?.id ?? null;
    const info: TaskInfo = {
      taskId,
      moduleId,
      ownerCallerId,
      status: TaskStatus.PENDING,
      createdAt: new Date().toISOString(),
      startedAt: null,
      completedAt: null,
      result: null,
      error: null,
    };
    const token = context?.cancelToken ? context.cancelToken.derive() : new CancelToken();
    this._tokens.set(taskId, token);
    this._store.set(info);
    options?.onTaskAllocated?.(taskId);
    this._activeCount++;

    const runCtx = bindCancelToken(context, token);
    void (async () => {
      try {
        if (token.isCancelled) {
          info.status = TaskStatus.CANCELLED;
          info.completedAt = new Date().toISOString();
          return;
        }
        info.status = TaskStatus.RUNNING;
        info.startedAt = new Date().toISOString();
        const res = await this._executor.callAsync(moduleId, inputs ?? {}, runCtx);
        if (token.isCancelled) {
          info.status = TaskStatus.CANCELLED;
        } else {
          info.status = TaskStatus.COMPLETED;
          info.result = res;
        }
      } catch (err) {
        if (token.isCancelled) {
          info.status = TaskStatus.CANCELLED;
        } else {
          info.status = TaskStatus.FAILED;
          info.error = err instanceof Error ? err.message : String(err);
        }
      } finally {
        info.completedAt = new Date().toISOString();
        this._tokens.delete(taskId);
        this._activeCount = Math.max(0, this._activeCount - 1);
      }
    })();

    return taskId;
  }

  getStatus(taskId: string, callerId?: string | null): TaskInfo | undefined {
    const info = this._store.get(taskId);
    if (!info) return undefined;
    if (callerId !== undefined && callerId !== null && info.ownerCallerId !== null && info.ownerCallerId !== callerId) {
      throw new ACLDeniedError(callerId, info.moduleId, {
        details: { task_id: taskId, reason: `Caller '${callerId}' does not own task '${taskId}'` },
      });
    }
    return Object.freeze({ ...info });
  }

  cancel(taskId: string, callerId?: string | null): boolean {
    const info = this._store.get(taskId);
    if (info && callerId !== undefined && callerId !== null && info.ownerCallerId !== null && info.ownerCallerId !== callerId) {
      throw new ACLDeniedError(callerId, info.moduleId, {
        details: { task_id: taskId, reason: `Caller '${callerId}' does not own task '${taskId}'` },
      });
    }
    const token = this._tokens.get(taskId);
    if (!token) return false;
    token.cancel("caller_cancelled");
    if (info && info.status === TaskStatus.PENDING) {
      info.status = TaskStatus.CANCELLED;
      info.completedAt = new Date().toISOString();
    }
    return true;
  }
}
