/** Remote routing and safe fallback policy for toolkit dispatch. */

export class RemoteCallError extends Error {
  readonly kind: string;
  readonly dispatchState: "not_dispatched" | "possibly_dispatched" | "unknown";
  readonly status: number | null;
  readonly code: string | null;

  constructor(
    kind: string,
    options: {
      dispatchState?: "not_dispatched" | "possibly_dispatched" | "unknown";
      status?: number | null;
      code?: string | null;
      message?: string;
    } = {},
  ) {
    super(options.message ?? "remote call failed");
    this.name = "RemoteCallError";
    this.kind = kind;
    this.dispatchState = options.dispatchState ?? "unknown";
    this.status = options.status ?? null;
    this.code = options.code ?? null;
  }
}

export interface RemoteProvenance {
  target_requested: string;
  executed_on: string;
  fallback_reason?: string;
}

export class RemoteRouteError extends Error {
  readonly cause: RemoteCallError;
  readonly provenance: RemoteProvenance;

  constructor(cause: RemoteCallError, provenance: RemoteProvenance) {
    super(cause.message);
    this.name = "RemoteRouteError";
    this.cause = cause;
    this.provenance = provenance;
  }
}

export interface RemoteRouteResult<T> {
  output: T;
  provenance: RemoteProvenance;
  calls: { remote: number; local: number; fallback: number };
}

export interface RemoteRouteOptions<T> {
  executionTarget: "local" | "remote" | "auto" | string;
  local: () => T;
  remote: () => T;
  fallback: () => T;
  endpointConfigured?: boolean;
  offline?: boolean;
  repeatability?: string;
  fallbackOnStatusCodes?: readonly number[];
}

function fallbackReason(
  error: RemoteCallError,
  repeatability: string,
  fallbackOnStatusCodes: readonly number[],
): string | undefined {
  if (error.dispatchState === "not_dispatched") return "transport_unreachable";
  if (error.kind === "timeout" && error.dispatchState === "unknown" && repeatability === "safe_to_repeat") {
    return "transport_timeout";
  }
  if (
    error.kind === "http" &&
    error.status === 503 &&
    error.dispatchState === "possibly_dispatched" &&
    repeatability === "shared_deduplication"
  ) {
    return "remote_unavailable";
  }
  if (
    error.status !== null &&
    fallbackOnStatusCodes.includes(error.status) &&
    (error.dispatchState === "not_dispatched" || error.dispatchState === "unknown") &&
    repeatability === "safe_to_repeat"
  ) {
    return "remote_unavailable";
  }
  return undefined;
}

export function routeRemote<T>(options: RemoteRouteOptions<T>): RemoteRouteResult<T> {
  const target = options.executionTarget.toLowerCase();
  if (target === "local") {
    return {
      output: options.local(),
      provenance: { target_requested: "local", executed_on: "local" },
      calls: { remote: 0, local: 1, fallback: 0 },
    };
  }
  if (target !== "remote" && target !== "auto") {
    throw new Error(`execution_target must be local, remote, or auto, got ${options.executionTarget}`);
  }

  if (target === "auto") {
    if (options.endpointConfigured === false) {
      return {
        output: options.fallback(),
        provenance: { target_requested: "auto", executed_on: "fallback", fallback_reason: "no_remote_endpoint" },
        calls: { remote: 0, local: 0, fallback: 1 },
      };
    }
    if (options.offline === true) {
      return {
        output: options.fallback(),
        provenance: { target_requested: "auto", executed_on: "fallback", fallback_reason: "offline_mode" },
        calls: { remote: 0, local: 0, fallback: 1 },
      };
    }
  }

  try {
    return {
      output: options.remote(),
      provenance: { target_requested: target, executed_on: "remote" },
      calls: { remote: 1, local: 0, fallback: 0 },
    };
  } catch (error) {
    if (!(error instanceof RemoteCallError)) throw error;
    if (target === "auto") {
      const reason = fallbackReason(
        error,
        options.repeatability ?? "unknown",
        options.fallbackOnStatusCodes ?? [],
      );
      if (reason !== undefined) {
        return {
          output: options.fallback(),
          provenance: { target_requested: "auto", executed_on: "fallback", fallback_reason: reason },
          calls: { remote: 1, local: 0, fallback: 1 },
        };
      }
    }
    throw new RemoteRouteError(error, { target_requested: target, executed_on: "remote" });
  }
}
