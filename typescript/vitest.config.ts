import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";

const entry = (p: string) => fileURLToPath(new URL(`./src/${p}/index.ts`, import.meta.url));
const localApcoreDir = process.env.APCORE_JS_LOCAL_DIR;
const localApcoreAliases = localApcoreDir
  ? [
      { find: /^apcore-js$/, replacement: path.resolve(localApcoreDir, "dist/index.js") },
      { find: /^apcore-js\/core$/, replacement: path.resolve(localApcoreDir, "dist/core.js") },
      { find: /^apcore-js\/perception$/, replacement: path.resolve(localApcoreDir, "dist/perception/index.js") },
      { find: /^apcore-js\/context-keys$/, replacement: path.resolve(localApcoreDir, "dist/context-keys.js") },
      { find: /^apcore-js\/full$/, replacement: path.resolve(localApcoreDir, "dist/full.js") },
    ]
  : [];

export default defineConfig({
  resolve: {
    alias: [
      ...localApcoreAliases,
      { find: /^apcore-kit$/, replacement: entry("toolkit") },
      { find: /^apcore-kit\/toolkit\/browser$/, replacement: entry("toolkit/browser") },
      { find: /^apcore-kit\/mcp\/openai$/, replacement: fileURLToPath(new URL("./src/mcp/openai.ts", import.meta.url)) },
      { find: /^apcore-kit\/core$/, replacement: entry("core") },
      ...["full", "config", "discovery", "events", "sys-modules", "observability", "compiler", "context-keys"].map(
        (name) => ({
          find: new RegExp(`^apcore-kit/core/${name}$`),
          replacement: entry(`core/${name}`),
        }),
      ),
      ...["config", "runtime", "ops", "toolkit", "app", "mcp", "a2a", "cli"].map((surface) => ({
        find: new RegExp(`^apcore-kit/${surface}$`),
        replacement: entry(surface),
      })),
    ],
  },
  test: {
    globals: true,
    environment: "node",
    server: { deps: { inline: ["apcore-js"] } },
    include: ["tests/**/*.test.ts"],
    setupFiles: ["tests/a2a/setup.ts", "tests/cli/setup/audit-isolation.ts"],
    coverage: {
      provider: "v8",
      include: ["src/**/*.ts"],
      exclude: ["src/**/index.ts", "src/mcp/cli.ts", "src/mcp/types.ts", "src/mcp/server/transport.ts", "src/a2a/cli.ts", "src/a2a/auth/types.ts"],
      thresholds: {
        "src/mcp/**": { lines: 90 },
        "src/a2a/**": { lines: 90 },
        "src/cli/**": { lines: 85, functions: 85, branches: 75, statements: 85 },
      },
    },
  },
});
