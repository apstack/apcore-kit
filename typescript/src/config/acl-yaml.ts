import { existsSync, lstatSync, readFileSync, statSync, type Stats } from 'node:fs';
import path from 'node:path';
import {
  ACL,
  _parseAclRule,
  _rejectInvalidDefaultEffect,
} from './acl.js';
import type { AclConfigLike } from './acl.js';
import { parseAuditBlock, type AuditLogger } from './acl-audit.js';
import { loadYamlParser } from '../internal/optional-yaml.js';
import { ConfigError, ConfigNotFoundError } from './errors.js';
import { ACLRuleError } from './errors.js';
import { resolvePhysicalPath } from '../internal/realpath.js';

export function loadAclFile(
  yamlPath: string, auditLogger?: AuditLogger | null, AclClass: typeof ACL = ACL,
): ACL {
  if (!existsSync(yamlPath)) {
    throw new ConfigNotFoundError(yamlPath);
  }

  const yaml = loadYamlParser('apcore-kit/config');
  let data: unknown;
  try {
    const content = readFileSync(yamlPath, 'utf-8');
    data = yaml.load(content);
  } catch (e) {
    if (e instanceof ConfigNotFoundError) throw e;
    throw new ACLRuleError(`Invalid YAML in ${yamlPath}: ${e}`);
  }

  if (typeof data !== 'object' || data === null || Array.isArray(data)) {
    throw new ACLRuleError(`ACL config must be a mapping, got ${typeof data}`);
  }

  const dataObj = data as Record<string, unknown>;

  // PROTOCOL_SPEC §9.2.4.1 (apcore#118): an `audit:` block in an ACL file has
  // never been read. Deleting it from `acl-config.schema.json` would produce no
  // signal at all — no implementation validates an ACL file against that
  // schema, and this loader casts to an open record and takes the fields it
  // wants, so any unknown root key is dropped in silence. The diagnostic
  // therefore has to live here.
  //
  // Scoped to `audit` deliberately: §6.3.2 requirement 8 validates this SUBTREE
  // and nothing else, so every other unrecognised root key in an ACL file keeps
  // being ignored exactly as before. This was never unknown-key closure for ACL
  // files, and wiring the block does not make it one.
  //
  // The §9.2.4.1 deprecation notice that used to stand here is gone: spec
  // v1.45.0 gave the block a delivery contract, and a key that has gained a
  // consumer must stop being announced as going away.
  const auditConfig = parseAuditBlock(dataObj, yamlPath);

  // §6.2.1 point 2 (v1.31.0, #112) — `default_effect` is judged FIRST, before
  // any rule. It is not a rule and has no index, so the rule ordering never
  // reaches it, and a file wrong in both was refused for its rule here and for
  // `default_effect` at the constructor door, because the rules were all parsed
  // on the way to it. The same function runs at both doors, so there is one
  // check and one message.
  //
  // `?? 'deny'` alone would coerce an ABSENT key and an explicit
  // `default_effect: null` to the same fallback — `??` treats a `null` read
  // off the object identically to an `undefined` one, so it cannot tell
  // "key absent" from "key present with value null" apart. Only the absent
  // case is a real default; an explicit `null` is a value the operator
  // wrote, and `schemas/acl-config.schema.json` declares `default_effect` as a
  // plain string enum, not nullable, so it is exactly as invalid as `"block"`
  // and must reach `_rejectInvalidDefaultEffect` unchanged rather than being
  // silently normalized away before that check ever sees it.
  const hasDefaultEffectKey = 'default_effect' in dataObj;
  const defaultEffect = hasDefaultEffectKey ? (dataObj['default_effect'] as string) : 'deny';
  _rejectInvalidDefaultEffect(defaultEffect);

  if (!('rules' in dataObj)) {
    throw new ACLRuleError("ACL config missing required 'rules' key");
  }

  const rawRules = dataObj['rules'];
  if (!Array.isArray(rawRules)) {
    throw new ACLRuleError(`'rules' must be a list, got ${typeof rawRules}`);
  }

  // One pass, in file order, and every per-rule check lives inside
  // `_parseAclRule` — the rule-key closure (#107) included, which is a
  // loader-only axis and therefore exactly the kind §6.2.1 point 2's sweep
  // prohibition binds. Sweeping any one of them across the file first would
  // refuse a later rule for a fault a lower-indexed rule already had.
  const rules = rawRules.map((raw, i) => _parseAclRule(raw, i));

  const acl = new AclClass(rules, defaultEffect, auditLogger ?? null, auditConfig);
  acl._setFileReload(() => loadAclFile(yamlPath, undefined, AclClass));
  return acl;
}

// ---------------------------------------------------------------------------
// Config-driven ACL discovery (D-64, Recommendation A — issue #74)
// ---------------------------------------------------------------------------

function discoveryStats(path: string): Stats | undefined {
  try {
    const entry = lstatSync(path, { throwIfNoEntry: false });
    return entry?.isSymbolicLink() ? statSync(path) : entry;
  } catch (cause) {
    throw new ConfigError(`Cannot inspect ACL path '${path}': ${cause}`, {
      cause: cause instanceof Error ? cause : undefined,
    });
  }
}

export function discoverAcl(config: AclConfigLike, load: (path: string) => ACL = loadAclFile): ACL | null {
  // Read `acl.root`, falling back to the canonical default ("./acl").
  const rawRoot = config.get('acl.root', './acl');
  if (rawRoot === null || rawRoot === undefined) {
    return null;
  }

  const root = rawRoot === '' ? './acl' : String(rawRoot);
  let policyPath = resolvePhysicalPath(
    config.resolvePath('acl.root') ??
      path.resolve(config.projectRoot ?? process.cwd(), root),
  );

  // Missing path => no enforcement. CRITICAL: do NOT synthesize an empty
  // default-deny ACL — that would silently deny every inter-module call in
  // every project lacking an acl file. `acl.default_effect` only applies once
  // a real ACL file is loaded (read by ACL.load from the file itself).
  let entry = discoveryStats(policyPath);
  if (entry === undefined) {
    return null;
  }

  // acl.root is a directory by convention (the default "./acl"): load the
  // conventional `<root>/global_acl.yaml` (PROTOCOL_SPEC §3.1 `acl/{scope}_acl.yaml`).
  // A directory without that file is a no-op. acl.root MAY also point directly
  // at a YAML file. Parity with apcore-python and apcore-rust.
  if (entry.isDirectory()) {
    // Preserve parent segments after symlinks for the filesystem to resolve.
    policyPath = `${policyPath}${policyPath.endsWith(path.sep) ? '' : path.sep}global_acl.yaml`;
    entry = discoveryStats(policyPath);
    if (entry === undefined) {
      return null;
    }
  }
  if (!entry.isFile()) {
    throw new ConfigError(`ACL path '${policyPath}' is not a regular file`);
  }

  return load(policyPath);
}
