import { compileBoundEntry, Executor, InMemoryAuditSink, type Registry } from "apcore-js";

/** Build the real Core entry used by transport integration tests. */
export function remoteTestEntry(
  registry: Registry,
  options: Parameters<typeof compileBoundEntry>[3] = {},
) {
  return compileBoundEntry(
    registry, { entryId: "transport-test", mode: "authorized", remote: true, audit: "required" },
    Executor as never,
    {
      authorizer: { authorize: () => ({ verdict: "allow" }) },
      auditSink: new InMemoryAuditSink(),
      identitySource: {},
      ...options,
    },
  );
}
