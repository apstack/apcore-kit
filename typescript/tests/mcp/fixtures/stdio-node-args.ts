import { fileURLToPath } from "node:url";

export function stdioNodeArgs(entry: string, ...args: string[]): string[] {
  const coreLoader = fileURLToPath(new URL("./local-core-loader.mjs", import.meta.url));
  return ["--import", coreLoader, "--import", "tsx", entry, ...args];
}

export function stdioCoreEnv(): Record<string, string> | undefined {
  const env: Record<string, string> = {};
  if (process.env.APCORE_JS_LOCAL_DIR) env.APCORE_JS_LOCAL_DIR = process.env.APCORE_JS_LOCAL_DIR;
  if (process.env.TMPDIR) env.TMPDIR = process.env.TMPDIR;
  return Object.keys(env).length > 0 ? env : undefined;
}
