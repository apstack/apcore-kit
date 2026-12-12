/**
 * Fixture access for the Kit `config` conformance drivers.
 *
 * The canonical fixtures live beside the SDK in `conformance/config/`; this
 * module is the one place that resolves that directory so every driver names
 * the same file the successor-coverage report checks.
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const CONFORMANCE_CONFIG = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../conformance/config",
);

export function fixturePath(name: string): string {
  return path.join(CONFORMANCE_CONFIG, name);
}

export function loadFixture<T>(name: string): T {
  return JSON.parse(fs.readFileSync(fixturePath(name), "utf8")) as T;
}

/** Canonical archive and schemas used to verify the migrated legacy reader. */
export function findFixturesRoot(): string {
  return CONFORMANCE_CONFIG;
}

export function findSchemasRoot(): string {
  return path.resolve(CONFORMANCE_CONFIG, "../../schemas");
}
