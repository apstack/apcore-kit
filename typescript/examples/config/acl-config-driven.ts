/**
 * Config-driven ACL discovery using Kit and a governed Core client.
 *
 * The YAML policy is relative to its apcore.yaml, and discovery supplies
 * an explicit Authorizer before the in-memory client accepts calls.
 */
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Type } from '@sinclair/typebox';
import { APCore, ACLDeniedError, Context, InMemoryAuditSink, createIdentity } from 'apcore-js';
import { ACL, ACLAuthorizer, Config } from 'apcore-kit/config';

// ---------------------------------------------------------------------------
// 1. Lay out a throwaway project: apcore.yaml + co-located acl/global_acl.yaml.
//    `acl.root` is relative, so it anchors at the config file's directory.
// ---------------------------------------------------------------------------
const projectDir = mkdtempSync(join(tmpdir(), 'apcore-acl-config-'));
mkdirSync(join(projectDir, 'acl'));

// First-match-wins, default-deny policy: external callers may reach `greet`;
// everything else (including inter-module calls) falls through to deny.
const GLOBAL_ACL = `default_effect: deny
rules:
  - callers: ["@external"]
    targets: ["executor.greeter.greet"]
    effect: allow
    description: External callers may greet.
`;

// `version` and `project.name` are the only two keys a config file must
// declare — every other key here carries a canonical default (§9.1).
const APCORE_YAML = `version: "1.0.0"
project:
  name: acl-config-driven-demo
acl:
  root: ./acl
`;

writeFileSync(join(projectDir, 'acl', 'global_acl.yaml'), GLOBAL_ACL);
writeFileSync(join(projectDir, 'apcore.yaml'), APCORE_YAML);

// ---------------------------------------------------------------------------
// 2. Discover the ACL in Kit and install it as the Core Authorizer.
// ---------------------------------------------------------------------------
const config = Config.load(join(projectDir, 'apcore.yaml'));
const acl = ACL.discover(config);
if (acl === null) throw new Error('Expected the fixture ACL file to exist');
const client = APCore.inMemory({
  authorizer: new ACLAuthorizer(acl),
  auditSink: new InMemoryAuditSink(),
});

client.module({
  id: 'executor.greeter.greet',
  description: 'Return a friendly greeting',
  inputSchema: Type.Object({ name: Type.String() }),
  outputSchema: Type.Object({ message: Type.String() }),
  execute: (i) => ({ message: `Hello, ${i.name as string}!` }),
});

// ---------------------------------------------------------------------------
// 3. Drive one allowed and one denied call against the discovered ACL.
// ---------------------------------------------------------------------------
interface Scenario {
  label: string;
  callerId: string | null;
  target: string;
  inputs: Record<string, unknown>;
  expected: boolean;
}

/** Call `target` as `callerId`, returning [allowed, resultOrError]. */
async function attempt(s: Scenario): Promise<[boolean, unknown]> {
  // `@external` = a null caller_id (top-level, unauthenticated). An
  // inter-module call carries a real caller_id in the call chain.
  const identity = s.callerId ? createIdentity(s.callerId, 'ai', []) : null;
  const callChain = s.callerId ? [s.callerId] : [];
  const ctx = new Context('trace-id', s.callerId, callChain, null, identity);
  try {
    return [true, await client.call(s.target, s.inputs, ctx)];
  } catch (e) {
    if (e instanceof ACLDeniedError) return [false, e];
    throw e;
  }
}

const scenarios: Scenario[] = [
  { label: 'External -> greet (allowed by rule)', callerId: null, target: 'executor.greeter.greet', inputs: { name: 'Ada' }, expected: true },
  { label: 'Inter-module -> greet (default-deny)', callerId: 'executor.workflow.run', target: 'executor.greeter.greet', inputs: { name: 'Ada' }, expected: false },
];

async function main(): Promise<number> {
  console.log('Config-driven ACL discovery — acl.root path (D-64 / issue #74)');
  console.log(`Project: ${projectDir}`);
  console.log('The discovered Kit ACL is wired into the governed Core client.');
  console.log('Policy: default_effect: deny; allow @external -> executor.greeter.greet.');
  console.log('='.repeat(92));
  console.log(`  ${'RESULT'.padEnd(8)}${'CALLER'.padEnd(26)}${'TARGET'.padEnd(28)}${'OUTCOME'.padEnd(8)}DETAIL`);
  console.log('-'.repeat(92));

  let failures = 0;
  for (const s of scenarios) {
    const [allowed, payload] = await attempt(s);
    const ok = allowed === s.expected;
    if (!ok) failures += 1;

    const callerDisp = s.callerId ?? '@external';
    const outcome = allowed ? 'ALLOW' : 'DENY';
    const detail = allowed ? JSON.stringify(payload) : 'ACLDeniedError';
    const mark = ok ? 'PASS' : 'FAIL';
    console.log(`  ${mark.padEnd(8)}${callerDisp.padEnd(26)}${s.target.padEnd(28)}${outcome.padEnd(8)}${detail}`);
    if (!ok) console.log(`          ^ expected ${s.expected ? 'ALLOW' : 'DENY'} — ${s.label}`);
  }

  console.log('='.repeat(92));
  const total = scenarios.length;
  console.log(`${total - failures}/${total} decisions match the config-driven policy.`);
  return failures > 0 ? 1 : 0;
}

let exitCode = 1;
try {
  exitCode = await main();
} finally {
  // Clean up the throwaway project directory.
  rmSync(projectDir, { recursive: true, force: true });
}
process.exit(exitCode);
