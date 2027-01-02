/** Project an in-memory registry without loading host discovery or configuration. */
import { loadOptionalSurface } from "../internal/optional-peer.js";

export type { EmbeddedCliOptions, CommandMapping, CliOutcome, RunCliOptions, FlagNaming } from "./embedded-host.js";

export const { createCli, runCli } = await loadOptionalSurface(
  "embedded",
  "apcore-kit/cli/embedded",
  () => import("./embedded-host.js"),
);
