import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";

const entry = (path: string) => fileURLToPath(new URL(`./src/${path}/index.ts`, import.meta.url));

export default defineConfig({
  resolve: {
    alias: [
      { find: /^apcore-kit$/, replacement: entry("toolkit") },
      { find: /^apcore-kit\/toolkit\/browser$/, replacement: entry("toolkit/browser") },
      { find: /^apcore-kit\/core$/, replacement: entry("core") },
      ...["full", "config", "discovery", "events", "sys-modules", "observability", "compiler", "context-keys"].map(
        (name) => ({
          find: new RegExp(`^apcore-kit/core/${name}$`),
          replacement: entry(`core/${name}`),
        }),
      ),
      ...["toolkit", "mcp", "a2a", "cli"].map((surface) => ({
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
