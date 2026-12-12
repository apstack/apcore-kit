import assert from "node:assert/strict";
import { test } from "node:test";
import { checkBridgeCoreLock } from "./check-bridge-core-lock.mjs";

const version = "0.35.0-rc.0";
const token = `apcore-js@${version}`;
const fixture = () => ({
  importers: { ".": { dependencies: { "apcore-js": { version: `${version}(typescript@5.9.3)` } } } },
  packages: { [token]: { resolution: { integrity: `sha512-${"A".repeat(86)}==` } } },
});

test("accepts the exact registry candidate with its integrity", () => {
  const lock = fixture();
  checkBridgeCoreLock(lock, version);
  lock.packages[token].resolution.tarball = `https://registry.npmjs.org/apcore-js/-/${token.replace("@", "-")}.tgz`;
  checkBridgeCoreLock(lock, version);
});

test("rejects a different importer version, additional Core versions, and non-registry Core artifacts", () => {
  const mutations = [
    (lock) => { lock.importers["."].dependencies["apcore-js"].version = "0.35.0-rc.1"; },
    (lock) => { lock.importers["."].dependencies["apcore-js"].version = "link:../../apcore/typescript"; },
    (lock) => { lock.packages["apcore-js@0.34.1"] = lock.packages[token]; },
    (lock) => { lock.packages[token].resolution.tarball = "file:../core.tgz"; },
    (lock) => { lock.packages[token].resolution.tarball = "https://mirror.example/core.tgz"; },
    (lock) => { delete lock.packages[token].resolution.integrity; },
  ];
  for (const mutate of mutations) {
    const lock = fixture();
    mutate(lock);
    assert.throws(() => checkBridgeCoreLock(lock, version), /apcore-js 0\.35\.0-rc\.0 from npm/);
  }
});
