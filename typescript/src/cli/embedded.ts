/** Command projection and dispatch against an executor supplied by the embedding host. */

import type { CreateCliOptions } from "./program.js";
import type { Executor, Registry } from "./cli.js";
import { loadOptionalSurface } from "../internal/optional-peer.js";

const { buildCliProgram } = await loadOptionalSurface("embedded", "apcore-kit/cli/embedded", () => import("./program.js"));

export type EmbeddedCliOptions = Omit<CreateCliOptions,
  "app" | "extensionsDir" | "commandsDir" | "bindingPath" | "allowedPrefixes" | "acl"
> & {
  registry: Registry;
  executor: Executor;
};

/** Use the supplied in-memory registry and executor to create a Commander program. */
export function createCli(options: EmbeddedCliOptions) {
  if (!options.registry || !options.executor) {
    throw new TypeError("Embedded CLI requires a registry and executor");
  }
  return buildCliProgram(options);
}
