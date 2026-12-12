#!/usr/bin/env node

export {};

const cliPeers = new Set(["ajv", "commander", "js-yaml", "string-width", "wrap-ansi"]);

try {
  const { main } = await import("./main.js");
  await main("apcore-cli");
} catch (error) {
  if (!(error instanceof Error) || (error as NodeJS.ErrnoException).code !== "ERR_MODULE_NOT_FOUND") {
    throw error;
  }
  const peer = /^Cannot find package '([^']+)'/.exec(error.message)?.[1];
  if (!peer || !cliPeers.has(peer)) throw error;
  process.stderr.write(`apcore-cli requires '${peer}'. Install this peer dependency to use the CLI.\n`);
  process.exitCode = 2;
}
