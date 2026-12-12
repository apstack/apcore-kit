import { fileURLToPath } from "node:url";

export function stdioNodeArgs(entry: string, ...args: string[]): string[] {
  const coreLoader = fileURLToPath(new URL("./local-core-loader.mjs", import.meta.url));
  return ["--import", coreLoader, "--import", "tsx", entry, ...args];
}

export function stdioCoreEnv(): Record<string, string> | undefined {
  const coreDir = process.env.APCORE_JS_LOCAL_DIR;
  return coreDir ? { APCORE_JS_LOCAL_DIR: coreDir } : undefined;
}
