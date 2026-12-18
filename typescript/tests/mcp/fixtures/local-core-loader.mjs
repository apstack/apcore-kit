import * as nodeModule from "node:module";
import { resolve as resolvePath } from "node:path";
import { pathToFileURL } from "node:url";
import { isMainThread } from "node:worker_threads";

const coreDir = process.env.APCORE_JS_LOCAL_DIR;
const corePackage = coreDir && pathToFileURL(resolvePath(coreDir, "package.json")).href;

if (isMainThread && corePackage) {
  if (nodeModule.registerHooks) nodeModule.registerHooks({ resolve });
  else nodeModule.register(import.meta.url);
}

export function resolve(specifier, context, nextResolve) {
  if (corePackage && (specifier === "apcore-js" || specifier.startsWith("apcore-js/"))) {
    return nextResolve(specifier, { ...context, parentURL: corePackage });
  }
  return nextResolve(specifier, context);
}
