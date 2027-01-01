import { readFileSync, writeFileSync } from "node:fs";
import { dirname, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const packageRoot = fileURLToPath(new URL("../", import.meta.url));
const manifest = JSON.parse(readFileSync(resolve(packageRoot, "package.json"), "utf8"));
const optional = new Map([["./schema", "schema"], ["./mcp", "mcp"], ["./a2a", "a2a"], ["./cli", "cli"]]);
const entries = Object.entries(manifest.exports).flatMap(([name, conditions]) => {
  const node = typeof conditions.node === "string" ? conditions.node : conditions.node?.import;
  if (!node) return [];
  const wrapper = resolve(packageRoot, node);
  const source = wrapper.replace(/\.node\.js$/, ".js");
  if (source === wrapper || !/\.js$/.test(source)) throw new Error(`Invalid Node entry for ${name}`);
  return [{ name, wrapper, source }];
});

// Read exported bindings from the built JavaScript without evaluating it.
// The package entry keeps the implementation module's declarations intact.
const program = ts.createProgram(
  entries.filter(({ name }) => optional.has(name)).map(({ source }) => source),
  { allowJs: true, module: ts.ModuleKind.NodeNext, skipLibCheck: true },
);
const checker = program.getTypeChecker();
for (const { name, wrapper, source } of entries) {
  const specifier = (target) => "./" + relative(dirname(wrapper), target).replaceAll("\\", "/");
  const lines = [`import ${JSON.stringify(specifier(resolve(packageRoot, "dist/internal/core-peer-node.js")))};`];
  const profile = optional.get(name);
  if (profile) {
    const module = checker.getSymbolAtLocation(program.getSourceFile(source));
    if (!module) throw new Error(`Cannot determine public exports for ${name}`);
    const exports = checker.getExportsOfModule(module).map((symbol) => symbol.getName());
    if (!exports.length || exports.includes("default")) throw new Error(`Unexpected public exports for ${name}`);
    lines.push(
      `import { loadOptionalSurface } from ${JSON.stringify(specifier(resolve(packageRoot, "dist/internal/optional-peer.js")))};`,
      `const surface = await loadOptionalSurface(${JSON.stringify(profile)}, ${JSON.stringify(`apcore-kit/${profile}`)}, () => import(${JSON.stringify(specifier(source))}));`,
      `export const { ${exports.sort().join(", ")} } = surface;`,
    );
  } else {
    lines.push(`export * from ${JSON.stringify(specifier(source))};`);
  }
  writeFileSync(wrapper, lines.join("\n") + "\n");
}
