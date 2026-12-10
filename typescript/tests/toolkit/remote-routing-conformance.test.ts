import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { RemoteCallError, RemoteRouteError, routeRemote } from "apcore-kit/toolkit";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const FIXTURE = JSON.parse(
  fs.readFileSync(path.resolve(__dirname, "../../../conformance/toolkit/fixtures/remote_routing.json"), "utf8"),
);

describe("remote_routing.json", () => {
  it.each(FIXTURE.cases.map((c: any) => [c.id, c]))("%s", (_id, tc: any) => {
    const spec = tc.input;
    const expected = tc.expected;
    const calls = { remote: 0, local: 0, fallback: 0 };
    const remoteError = spec.remote_error;

    const options = {
      executionTarget: spec.execution_target,
      local: () => {
        calls.local++;
        return "local-output";
      },
      remote: () => {
        calls.remote++;
        if (remoteError) {
          throw new RemoteCallError(remoteError.kind, {
            dispatchState: remoteError.dispatch_state ?? "unknown",
            status: remoteError.status,
            code: remoteError.code,
          });
        }
        return "remote-output";
      },
      fallback: () => {
        calls.fallback++;
        return "fallback-output";
      },
      endpointConfigured: spec.endpoint_configured ?? true,
      offline: spec.offline ?? false,
      repeatability: spec.repeatability ?? "unknown",
      fallbackOnStatusCodes: spec.fallback_on_status_codes ?? [],
    };

    if (expected.propagate_remote_error) {
      try {
        routeRemote(options);
        throw new Error("expected RemoteRouteError");
      } catch (error) {
        expect(error).toBeInstanceOf(RemoteRouteError);
        expect((error as RemoteRouteError).cause.kind).toBe(remoteError.kind);
        expect((error as RemoteRouteError).provenance).toEqual(expected.provenance);
      }
    } else {
      const result = routeRemote(options);
      expect(result.output).toBe(expected.output);
      expect(result.provenance).toEqual(expected.provenance);
    }
    expect(calls).toEqual(expected.calls);
  });
});
