import { Executor, InMemoryAuditSink, type Registry } from "apcore-js";
import { ACL, ACLAuthorizer } from "../../../src/config/index.js";

export function governedStdioExecutor(registry: Registry, moduleId: string): Executor {
  const acl = new ACL([{ callers: ["@external"], targets: [moduleId], effect: "allow" }]);
  return new Executor({
    registry,
    governed: true,
    authorizer: new ACLAuthorizer(acl),
    auditSink: new InMemoryAuditSink(),
  });
}
