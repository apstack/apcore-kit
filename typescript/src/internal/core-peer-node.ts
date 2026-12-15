import { createRequire } from "node:module";
import { isAbsolute, join } from "node:path";
import { pathToFileURL } from "node:url";

// Node package entries use this seam. Portable Core and Kit entries keep
// resolving the peer without Node imports.
const corePeer = import.meta.resolve("apcore-js");
const fromApplication = createRequire(
  process.argv[1] && isAbsolute(process.argv[1])
    ? process.argv[1]
    : join(process.cwd(), "apcore-kit-consumer.cjs"),
);
let applicationPeer: string | undefined;
try {
  applicationPeer = pathToFileURL(fromApplication.resolve("apcore-js")).href;
} catch (error) {
  if ((error as NodeJS.ErrnoException).code !== "MODULE_NOT_FOUND") throw error;
}

const peerKey = Symbol.for("apcore-kit.resolved-core-peer");
const runtime = globalThis as typeof globalThis & { [peerKey]?: string };
if ((applicationPeer !== undefined && applicationPeer !== corePeer) ||
    (runtime[peerKey] !== undefined && runtime[peerKey] !== corePeer)) {
  throw new Error("apcore-kit and the host resolve different copies of apcore-js. Install one compatible apcore-js peer shared by the host and Kit.");
}

if (runtime[peerKey] === undefined) {
  Object.defineProperty(runtime, peerKey, { value: corePeer });
}
