#!/usr/bin/env node

import "../internal/core-peer-node.js";
import { missingPeerDiagnostic } from "../internal/optional-peer.js";

try {
  const { main } = await import("./main.js");
  await main("apcore-cli");
} catch (error) {
  const diagnostic = missingPeerDiagnostic("cli", "apcore-cli", error);
  if (!diagnostic) throw error;
  process.stderr.write(`${diagnostic.message}\n`);
  process.exitCode = 2;
}
