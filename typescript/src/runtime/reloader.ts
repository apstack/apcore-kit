/**
 * Refactored ManagedReloader operating strictly through public Core Registry hooks.
 *
 * Zero `toolkit` imports, zero OS file-watcher imports, and zero
 * private `Registry` state access (0.3-layer-architecture.md §4.3).
 */

import { requireExactRuntime } from "../internal/exact-numbers.js";
import { randomUUID } from "node:crypto";
import {
  canonicalArgsDigest,
  ModuleError,
  SystemClock,
  type CancelReason,
  type Clock,
  type DrainAbortReason,
  type DrainContext,
  type GenerationHandle,
  type LifecycleError,
  type ModuleReloader as CoreModuleReloader,
  type Registry,
  type SlotReloadReservation,
} from "apcore-js";
import { hasDrainHook, validateDrainHookPair } from "../internal/drain-hooks.js";

export type CandidateLoader = (moduleId: string, versionSlot?: string | null) => Promise<unknown> | unknown;
export type OnDrainAborted = (handle: GenerationHandle, activeLeases: number) => void;
export type ReloadTimeoutPolicy = "abort" | "cancel_and_drain" | "continue_waiting";
export type ReloadOutcome = "reloaded" | "aborted";

export interface ReloadResult {
  readonly moduleId: string;
  readonly versionSlot: string;
  readonly outcome: ReloadOutcome;
  readonly previousGeneration: number;
  readonly newGeneration: number;
  readonly cancelledLeases: number;
  readonly reason?: string;
  readonly drainTimedOut?: boolean;
  readonly abortReason?: DrainAbortReason;
  readonly previousReady?: boolean;
  readonly errorCode?: string;
  readonly errorPhase?: "draining" | "suspending" | "loading" | "resuming" | "committing";
}

export interface ReloadRequestOptions {
  readonly versionSlot?: string | null;
  readonly timeoutMs?: number;
  readonly timeoutPolicy?: ReloadTimeoutPolicy;
  readonly operationId?: string;
}

export interface ModuleReloader {
  reload(
    moduleId: string,
    options?: ReloadRequestOptions,
  ): Promise<ReloadResult>;
}

export interface ManagedReloaderOptions {
  drainTimeoutMs?: number;
  timeoutPolicy?: ReloadTimeoutPolicy;
  cancelReason?: CancelReason;
  postCancelTimeoutMs?: number;
  onDrainAborted?: OnDrainAborted;
  clock?: Clock;
}

export class ManagedReloader implements ModuleReloader {
  private readonly _registry: Registry;
  private readonly _candidateLoader: CandidateLoader;
  private readonly _drainTimeoutMs: number;
  private readonly _timeoutPolicy: ReloadTimeoutPolicy;
  private readonly _cancelReason: CancelReason;
  private readonly _postCancelTimeoutMs: number;
  private readonly _onDrainAborted?: OnDrainAborted;
  private readonly _clock: Clock;

  constructor(
    registry: Registry,
    candidateLoader: CandidateLoader,
    options: ManagedReloaderOptions = {},
  ) {
    if (typeof candidateLoader !== "function") {
      throw new TypeError("candidateLoader must be a function");
    }
    const drainTimeoutMs = options.drainTimeoutMs ?? 5_000;
    if (drainTimeoutMs < 0) {
      throw new RangeError("drainTimeoutMs must be >= 0");
    }
    this._registry = registry;
    this._candidateLoader = candidateLoader;
    this._drainTimeoutMs = drainTimeoutMs;
    this._timeoutPolicy = options.timeoutPolicy ?? "abort";
    this._cancelReason = options.cancelReason ?? "host_shutdown";
    this._postCancelTimeoutMs = options.postCancelTimeoutMs ?? Math.max(drainTimeoutMs, 1_000);
    this._onDrainAborted = options.onDrainAborted;
    this._clock = options.clock ?? new SystemClock();
  }

  async reload(
    moduleId: string,
    options: ReloadRequestOptions = {},
  ): Promise<ReloadResult> {
    return this._registry.ownReload(
      moduleId, options.versionSlot ?? null, (reservation) => this._reloadReserved(reservation, options),
    );
  }

  /** Expose Core's lifecycle report contract for this managed reloader. */
  asModuleReloader(): CoreModuleReloader {
    return {
      reload: async (moduleId, options) => {
        const operationId = randomUUID();
        const timeoutPolicy = options?.onDrainTimeout === undefined ? undefined
          : options.onDrainTimeout === "continue_waiting" ? "continue_waiting" : "abort";
        const result = await this.reload(moduleId, {
          operationId, timeoutMs: options?.drainTimeoutMs, timeoutPolicy,
        });
        const completed = result.outcome === "reloaded";
        const phase: LifecycleError["phase"] =
          result.errorPhase === "committing" ? "loading"
            : result.errorPhase === "suspending" ? "draining"
            : result.errorPhase ?? "draining";
        return {
          operationId,
          kind: "reload",
          status: completed ? "completed" : "failed",
          eventFlush: "not_applicable",
          modules: [{
            moduleId,
            phase: "done",
            outcome: completed ? "reloaded" : result.previousReady ? "retained_ready" : "retained_unavailable",
            ...(result.drainTimedOut === undefined ? {} : { drainTimedOut: result.drainTimedOut }),
            ...(result.abortReason === undefined ? {} : { abortReason: result.abortReason }),
            ...(result.errorCode === undefined ? {} : { error: { code: result.errorCode, phase } }),
          }],
        };
      },
    };
  }

  private async _reloadReserved(
    reservation: SlotReloadReservation,
    options: ReloadRequestOptions,
  ): Promise<ReloadResult> {
    let activeReservation: SlotReloadReservation | null = reservation;
    const handle = reservation.handle;
    const initiallyOpen = this._registry.admissionsOpen(handle);
    const operationId = options.operationId ?? reservation.reservationId;
    const effectiveTimeout = options.timeoutMs ?? this._drainTimeoutMs;
    const timeoutPolicy = options.timeoutPolicy ?? this._timeoutPolicy;
    let cancelledLeases = 0;
    let drainTimedOut = false;

    const abortActive = (reopenAdmissions = initiallyOpen): void => {
      if (activeReservation !== null) {
        const res = activeReservation;
        activeReservation = null;
        this._registry.abortReload(res, reopenAdmissions);
      }
    };

    try {
      // 1. Load replacement candidate BEFORE closing admissions.
      const snapshot = this._registry.resolveSlotSnapshot(handle.moduleId, handle.versionSlot);
      if (snapshot.handle.generation !== handle.generation) {
        throw new Error("The retiring slot changed before candidate loading");
      }
      const oldModule = snapshot.module;
      validateDrainHookPair(oldModule);
      let candidate: unknown;
      try {
        candidate = await this._candidateLoader(handle.moduleId, handle.versionSlot);
        requireExactRuntime(candidate);
      } catch (err) {
        abortActive();
        return Object.freeze({
          moduleId: handle.moduleId,
          versionSlot: handle.versionSlot,
          outcome: "aborted" as const,
          previousGeneration: handle.generation,
          newGeneration: handle.generation,
          cancelledLeases: 0,
          reason: `candidate_load_failed: ${err instanceof Error ? err.message : String(err)}`,
          previousReady: this._registry.admissionsOpen(handle),
          errorCode: err instanceof ModuleError ? err.code : "GENERAL_INTERNAL_ERROR",
          errorPhase: "loading" as const,
        });
      }

      const drainSignal = new AbortController();
      const recover = async (abortReason: DrainAbortReason): Promise<boolean> => {
        drainSignal.abort();
        let reopened = true;
        try {
          await this._callHook(oldModule, ["onDrainAborted", "on_drain_aborted"], {
            operationId,
            moduleId: handle.moduleId,
            signal: new AbortController().signal,
            abortReason,
          });
        } catch {
          reopened = false;
        }
        abortActive(reopened);
        return reopened && this._registry.admissionsOpen(handle);
      };
      let candidateStarted = false;
      let admissionsClosed = false;
      let phase: NonNullable<ReloadResult["errorPhase"]> = "draining";
      // 2. Close admissions and wait for active leases to drain.
      try {
        this._registry.closeAdmissions(reservation);
        admissionsClosed = true;
        const deadline = this._clock.monotonicMs() + effectiveTimeout;
        const drainContext: DrainContext = {
          operationId,
          moduleId: handle.moduleId,
          reasonKind: "reload",
          signal: drainSignal.signal,
          remainingMs: () => Math.max(0, deadline - this._clock.monotonicMs()),
        };
        if (hasDrainHook(oldModule)) {
          const draining = this._callHook(oldModule, ["onDrain", "on_drain"], drainContext);
          let timer: ReturnType<typeof setTimeout> | undefined;
          const deadlineReached = this._clock.constructor === SystemClock
            ? new Promise<void>((resolve) => { timer = setTimeout(resolve, drainContext.remainingMs()); })
            : this._clock.sleepUntilMs(deadline);
          try {
            drainTimedOut = await Promise.race([draining.then(() => false), deadlineReached.then(() => true)]);
            if (drainTimedOut) drainSignal.abort();
            await draining;
          } finally {
            if (timer !== undefined) clearTimeout(timer);
          }
        }
        let drained = !drainTimedOut &&
          await this._registry.waitForDrain(handle, drainContext.remainingMs(), this._clock);
        drainTimedOut = !drained;
        if (!drained && timeoutPolicy === "continue_waiting") {
          drained = await this._registry.waitForDrain(handle, undefined, this._clock);
        }

        if (!drained) {
          const remaining = this._registry.activeLeases(handle);
          if (timeoutPolicy === "abort") {
            const previousReady = await recover("drain_timeout");
            if (this._onDrainAborted) {
              try {
                this._onDrainAborted(handle, remaining);
              } catch {
                // Isolate host callback errors.
              }
            }
            return Object.freeze({
              moduleId: handle.moduleId,
              versionSlot: handle.versionSlot,
              outcome: "aborted" as const,
              previousGeneration: handle.generation,
              newGeneration: handle.generation,
              cancelledLeases: 0,
              reason: `drain_timeout_aborted (${remaining} active leases)`,
              drainTimedOut,
              previousReady,
              abortReason: "drain_timeout" as const,
            });
          }

          // cancel_and_drain
          drainSignal.abort();
          cancelledLeases = this._registry.cancelGeneration(handle, this._cancelReason);
          const drainedAfterCancel = await this._registry.waitForDrain(
            handle,
            this._postCancelTimeoutMs,
            this._clock,
          );
          if (!drainedAfterCancel) {
            const stillRemaining = this._registry.activeLeases(handle);
            const previousReady = await recover("drain_timeout");
            if (this._onDrainAborted) {
              try {
                this._onDrainAborted(handle, stillRemaining);
              } catch {
                // Isolate host callback errors.
              }
            }
            return Object.freeze({
              moduleId: handle.moduleId,
              versionSlot: handle.versionSlot,
              outcome: "aborted" as const,
              previousGeneration: handle.generation,
              newGeneration: handle.generation,
              cancelledLeases,
              reason: `post_cancel_drain_timeout (${stillRemaining} active leases)`,
              drainTimedOut,
              previousReady,
              abortReason: "drain_timeout" as const,
            });
          }
        }

        phase = "suspending";
        const snapshot = await this._callHook(oldModule, ["onSuspend", "on_suspend"]);
        let state: Record<string, unknown> | null = null;
        if (snapshot != null) {
          if (typeof snapshot !== "object" || Array.isArray(snapshot)) {
            throw new TypeError("onSuspend must return a JSON object or null");
          }
          state = structuredClone(snapshot) as Record<string, unknown>;
          await canonicalArgsDigest(state, handle.moduleId);
        }

        // Initialise and restore the candidate while the retiring slot still owns admissions.
        candidateStarted = true;
        phase = "loading";
        await this._callHook(candidate, ["onLoad", "on_load"]);
        phase = "resuming";
        if (state !== null) await this._callHook(candidate, ["onResume", "on_resume"], state);
        phase = "committing";
        const res = activeReservation!;
        requireExactRuntime(candidate);
        const newHandle = this._registry.commitReplace(res, candidate);
        activeReservation = null;
        await this._unload(oldModule);
        return Object.freeze({
          moduleId: newHandle.moduleId,
          versionSlot: newHandle.versionSlot,
          outcome: "reloaded" as const,
          previousGeneration: handle.generation,
          newGeneration: newHandle.generation,
          cancelledLeases,
          drainTimedOut,
        });
      } catch (err) {
        if (candidateStarted) await this._unload(candidate);
        const abortReason = drainTimedOut && timeoutPolicy === "abort" ? "drain_timeout" : "drain_error";
        const previousReady = admissionsClosed ? await recover(abortReason) : this._registry.admissionsOpen(handle);
        return Object.freeze({
          moduleId: handle.moduleId,
          versionSlot: handle.versionSlot,
          outcome: "aborted" as const,
          previousGeneration: handle.generation,
          newGeneration: handle.generation,
          cancelledLeases,
          reason: `commit_failed: ${err instanceof Error ? err.message : String(err)}`,
          drainTimedOut,
          previousReady,
          ...(phase === "draining" ? { abortReason } : {}),
          errorCode: err instanceof ModuleError ? err.code : "GENERAL_INTERNAL_ERROR",
          errorPhase: phase,
        });
      }
    } finally {
      abortActive();
    }
  }

  private async _callHook(target: unknown, names: readonly string[], ...args: unknown[]): Promise<unknown> {
    if (!target || typeof target !== "object") return;
    const obj = target as Record<string, unknown>;
    for (const name of names) {
      const fn = obj[name];
      if (typeof fn === "function") {
        return await (fn as (...values: unknown[]) => unknown).apply(target, args);
      }
    }
  }

  private async _unload(target: unknown): Promise<void> {
    try {
      await this._callHook(target, ["onUnload", "on_unload"]);
    } catch (error) {
      console.warn("Managed reload unload hook failed", error);
    }
  }
}
