/**
 * Refactored ManagedReloader operating strictly through public Core Registry hooks.
 *
 * Zero `toolkit` imports, zero OS file-watcher imports, and zero
 * private `Registry` state access (0.3-layer-architecture.md §4.3).
 */

import type { CancelReason, Clock, GenerationHandle, Registry, SlotReloadReservation } from "apcore-js";

export type CandidateLoader = (moduleId: string, versionSlot?: string | null) => Promise<unknown> | unknown;
export type OnDrainAborted = (handle: GenerationHandle, activeLeases: number) => void;
export type ReloadTimeoutPolicy = "abort" | "cancel_and_drain";
export type ReloadOutcome = "reloaded" | "aborted";

export interface ReloadResult {
  readonly moduleId: string;
  readonly versionSlot: string;
  readonly outcome: ReloadOutcome;
  readonly previousGeneration: number;
  readonly newGeneration: number;
  readonly cancelledLeases: number;
  readonly reason?: string;
}

export interface ModuleReloader {
  reload(
    moduleId: string,
    options?: { versionSlot?: string | null; timeoutMs?: number },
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
  private readonly _clock?: Clock;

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
    this._clock = options.clock;
  }

  async reload(
    moduleId: string,
    options: { versionSlot?: string | null; timeoutMs?: number } = {},
  ): Promise<ReloadResult> {
    let activeReservation: SlotReloadReservation | null = this._registry.beginReload(
      moduleId,
      options.versionSlot ?? null,
    );
    const handle = activeReservation.handle;
    const effectiveTimeout = options.timeoutMs ?? this._drainTimeoutMs;
    const oldModule = options.versionSlot == null ? this._registry.get(handle.moduleId) : null;
    let cancelledLeases = 0;

    const abortActive = (): void => {
      if (activeReservation !== null) {
        const res = activeReservation;
        activeReservation = null;
        this._registry.abortReload(res);
      }
    };

    try {
      // 1. Load replacement candidate BEFORE closing admissions.
      let candidate: unknown;
      try {
        candidate = await this._candidateLoader(handle.moduleId, handle.versionSlot);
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
        });
      }

      // 2. Close admissions and wait for active leases to drain.
      try {
        this._registry.closeAdmissions(handle);
        await this._invokeHook(oldModule, ["onDrain", "on_drain"], handle, true);
        const drained = await this._registry.waitForDrain(handle, effectiveTimeout, this._clock);

        if (!drained) {
          const remaining = this._registry.activeLeases(handle);
          if (this._timeoutPolicy === "abort") {
            await this._invokeHook(oldModule, ["onDrainAborted", "on_drain_aborted"], handle, false);
            abortActive();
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
            });
          }

          // cancel_and_drain
          cancelledLeases = this._registry.cancelGeneration(handle, this._cancelReason);
          const drainedAfterCancel = await this._registry.waitForDrain(
            handle,
            this._postCancelTimeoutMs,
            this._clock,
          );
          if (!drainedAfterCancel) {
            const stillRemaining = this._registry.activeLeases(handle);
            await this._invokeHook(oldModule, ["onDrainAborted", "on_drain_aborted"], handle, false);
            abortActive();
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
            });
          }
        }

        // 3. Prepare candidate (`onLoad`), atomically publish new generation, and ONLY THEN
        //    tear down the retired generation (`onUnload`) so failures never leave an unloaded
        //    module reopened for service.
        await this._invokeHook(candidate, ["onLoad", "on_load"], handle, true);
        const res = activeReservation!;
        const newHandle = this._registry.commitReplace(res, candidate);
        activeReservation = null;
        await this._invokeHook(oldModule, ["onUnload", "on_unload"], handle, false);
        await this._invokeHook(candidate, ["onResume", "on_resume"], newHandle, false);
        return Object.freeze({
          moduleId: newHandle.moduleId,
          versionSlot: newHandle.versionSlot,
          outcome: "reloaded" as const,
          previousGeneration: handle.generation,
          newGeneration: newHandle.generation,
          cancelledLeases,
        });
      } catch (err) {
        await this._invokeHook(oldModule, ["onDrainAborted", "on_drain_aborted"], handle, false);
        abortActive();
        return Object.freeze({
          moduleId: handle.moduleId,
          versionSlot: handle.versionSlot,
          outcome: "aborted" as const,
          previousGeneration: handle.generation,
          newGeneration: handle.generation,
          cancelledLeases,
          reason: `commit_failed: ${err instanceof Error ? err.message : String(err)}`,
        });
      }
    } finally {
      abortActive();
    }
  }

  private async _invokeHook(
    target: unknown,
    names: readonly string[],
    handle: GenerationHandle,
    propagateError: boolean,
  ): Promise<void> {
    if (!target || typeof target !== "object") return;
    const obj = target as Record<string, unknown>;
    for (const name of names) {
      const fn = obj[name];
      if (typeof fn === "function") {
        try {
          await (fn as (arg: GenerationHandle) => unknown).call(target, handle);
        } catch (err) {
          if (propagateError) throw err;
        }
        return;
      }
    }
  }
}
