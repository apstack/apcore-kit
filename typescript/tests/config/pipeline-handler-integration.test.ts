/**
 * Governed Executor typed extension integration (normalizers + outcomeObservers + ACLAuthorizer),
 * replacing legacy MiddlewareManager + declarative pipeline handler wiring.
 */

import { describe, expect, it } from "vitest";
import { Type } from "@sinclair/typebox";
import { Executor, InMemoryAuditSink, Registry, type OutcomeObserver } from "apcore-js";
import { ACL, ACLAuthorizer } from "../../src/config/index.js";

describe("Governed Executor typed extensions integration", () => {
  it("runs normalizers, ACLAuthorizer, and outcomeObservers in governed order", async () => {
    const registry = new Registry();
    await registry.register("demo.echo", {
      description: "echo",
      inputSchema: Type.Object({ text: Type.String() }),
      outputSchema: Type.Object({ text: Type.String() }),
      execute: (inputs: Record<string, unknown>) => ({ text: String(inputs["text"]) }),
    });

    const events: string[] = [];
    const observer: OutcomeObserver = {
      observe(redactedOutcome: unknown) {
        const snap = redactedOutcome as { moduleId: string; moduleOutcome: string };
        events.push(`observe:${snap.moduleId}:${snap.moduleOutcome}`);
      },
    };
    const acl = new ACL({ rules: [{ callers: ["*"], targets: ["demo.*"], effect: "allow" }], defaultEffect: "deny" });
    const executor = new Executor({
      registry,
      authorizer: new ACLAuthorizer(acl),
      auditSink: new InMemoryAuditSink(),
      normalizers: [
        (_moduleId, inputs) => {
          events.push("normalize");
          return { text: String(inputs["text"]).trim() };
        },
      ],
      outcomeObservers: [observer],
    });

    const out = await executor.call("demo.echo", { text: "  hello  " });
    expect(out).toEqual({ text: "hello" });
    expect(events).toEqual(["normalize", "observe:demo.echo:ok"]);
  });
});
