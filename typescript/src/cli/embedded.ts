/** Command projection and dispatch against an executor supplied by the embedding host. */

import type { CreateCliOptions } from "./program.js";
import type { Executor, Registry } from "./cli.js";

const peers = new Set(["commander", "string-width", "wrap-ansi"]);
const { buildCliProgram } = await import("./program.js").catch((error: unknown) => {
  if (error instanceof Error && (error as NodeJS.ErrnoException).code === "ERR_MODULE_NOT_FOUND") {
    const peer = /^Cannot find package '([^']+)'/.exec(error.message)?.[1];
    if (peer && peers.has(peer)) {
      throw new Error(`apcore-kit/cli/embedded requires '${peer}'. Run npm install ${peer} or pnpm add ${peer}.`, {
        cause: error,
      });
    }
  }
  throw error;
});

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
