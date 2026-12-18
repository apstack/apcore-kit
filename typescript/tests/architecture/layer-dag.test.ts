import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC = path.resolve(__dirname, "../../src");

const LAYERS = ["core", "config", "runtime", "ops", "toolkit", "packs", "app", "mcp", "a2a", "cli"] as const;
type Layer = (typeof LAYERS)[number];

const ALLOWED: Record<Layer, readonly Layer[]> = {
  core: [],
  config: ["core"],
  runtime: ["core"],
  ops: ["core", "config", "runtime"],
  toolkit: ["core", "config"],
  packs: ["core", "toolkit"],
  app: ["core", "config", "runtime", "ops", "toolkit"],
  mcp: ["core", "config", "runtime", "ops", "toolkit"],
  a2a: ["core", "config", "runtime", "ops", "toolkit"],
  cli: ["core", "config", "runtime", "ops", "toolkit"],
};

const PUBLIC_APCORE_SUBPATHS = new Set([
  "apcore-js",
  "apcore-js/core",
  "apcore-js/perception",
  "apcore-js/context-keys",
]);

function listTs(dir: string): string[] {
  const out: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listTs(full));
    else if (entry.name.endsWith(".ts")) out.push(full);
  }
  return out;
}

function stripComments(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .split("\n")
    .map((line) => line.replace(/\/\/.*$/, ""))
    .join("\n");
}

function collectSpecifiers(source: string): string[] {
  const cleaned = stripComments(source);
  const specifiers: string[] = [];
  const re = /(?:from\s+|import\s*\(\s*)["']([^"']+)["']/g;
  let match: RegExpExecArray | null;
  while ((match = re.exec(cleaned)) !== null) specifiers.push(match[1]!);
  return specifiers;
}

describe("Kit layer dependency DAG", () => {
  it("contains only legal consumer-to-dependency edges per spec §3.3", () => {
    const violations: string[] = [];
    for (const layer of LAYERS) {
      const layerRoot = path.join(SRC, layer);
      if (!fs.existsSync(layerRoot)) continue;
      for (const file of listTs(layerRoot)) {
        const text = fs.readFileSync(file, "utf8");
        for (const specifier of collectSpecifiers(text)) {
          let targetLayer: Layer | null = null;
          if (specifier.startsWith(".")) {
            const resolved = path.resolve(path.dirname(file), specifier);
            const rel = path.relative(SRC, resolved).split(path.sep);
            if (rel[0] && rel[0] !== ".." && (LAYERS as readonly string[]).includes(rel[0])) {
              targetLayer = rel[0] as Layer;
            }
          } else if (specifier.startsWith("apcore-kit/")) {
            const surface = specifier.slice("apcore-kit/".length).split("/")[0]!;
            if ((LAYERS as readonly string[]).includes(surface)) targetLayer = surface as Layer;
          }
          if (targetLayer === null || targetLayer === layer) continue;
          if (!ALLOWED[layer].includes(targetLayer)) {
            violations.push(`${path.relative(SRC, file)} (${layer}) -> ${targetLayer} via '${specifier}'`);
          }
        }
      }
    }
    expect(violations).toEqual([]);
  });

  it("keeps zero config<->runtime and zero ops<->toolkit coupling", () => {
    const edges = new Map<Layer, Set<string>>();
    for (const layer of LAYERS) {
      const layerRoot = path.join(SRC, layer);
      const targets = new Set<string>();
      if (fs.existsSync(layerRoot)) {
        for (const file of listTs(layerRoot)) {
          for (const specifier of collectSpecifiers(fs.readFileSync(file, "utf8"))) {
            if (specifier.startsWith(".")) {
              const resolved = path.resolve(path.dirname(file), specifier);
              const rel = path.relative(layerRoot, resolved);
              const first = rel.split(path.sep)[0];
              if (rel.startsWith("..")) {
                const srcRel = path.relative(SRC, resolved).split(path.sep);
                if (srcRel[0] && (LAYERS as readonly string[]).includes(srcRel[0])) targets.add(srcRel[0]);
              } else if (first && first !== "" && first !== "..") {
                // Same layer.
              }
            } else if (specifier.startsWith("apcore-kit/")) {
              const surface = specifier.slice("apcore-kit/".length).split("/")[0]!;
              if ((LAYERS as readonly string[]).includes(surface)) targets.add(surface);
            }
          }
        }
      }
      edges.set(layer, targets);
    }
    expect(edges.get("config")?.has("runtime")).toBe(false);
    expect(edges.get("runtime")?.has("config")).toBe(false);
    expect(edges.get("ops")?.has("toolkit")).toBe(false);
    expect(edges.get("toolkit")?.has("ops")).toBe(false);
    for (const hostLayer of ["config", "runtime", "ops", "toolkit", "packs", "app"] as const) {
      for (const surface of ["mcp", "a2a", "cli"] as const) {
        expect(edges.get(hostLayer)?.has(surface), `${hostLayer} -> ${surface}`).toBe(false);
      }
    }
    for (const surface of ["mcp", "a2a", "cli"] as const) {
      expect(edges.get(surface)?.has("app"), `${surface} -> app`).toBe(false);
      for (const other of ["mcp", "a2a", "cli"] as const) {
        if (other !== surface) expect(edges.get(surface)?.has(other), `${surface} -> ${other}`).toBe(false);
      }
    }
  });

  it("touches apcore-js only through public package entry points", () => {
    const violations: string[] = [];
    for (const layer of LAYERS) {
      const layerRoot = path.join(SRC, layer);
      if (!fs.existsSync(layerRoot)) continue;
      for (const file of listTs(layerRoot)) {
        for (const specifier of collectSpecifiers(fs.readFileSync(file, "utf8"))) {
          if (specifier.startsWith("apcore-js/") && !PUBLIC_APCORE_SUBPATHS.has(specifier)) {
            violations.push(`${path.relative(SRC, file)} imports '${specifier}'`);
          }
          if (specifier.includes("apcore-js/src/") || specifier.includes("apcore-js/dist/")) {
            violations.push(`${path.relative(SRC, file)} imports private path '${specifier}'`);
          }
        }
      }
    }
    expect(violations).toEqual([]);
  });

  it("keeps core and toolkit/browser free of node:* and js-yaml imports", () => {
    const violations: string[] = [];
    for (const root of [path.join(SRC, "core"), path.join(SRC, "toolkit", "browser")]) {
      for (const file of listTs(root)) {
        for (const specifier of collectSpecifiers(fs.readFileSync(file, "utf8"))) {
          if (specifier.startsWith("node:") || specifier === "js-yaml") {
            violations.push(`${path.relative(SRC, file)} imports '${specifier}'`);
          }
        }
      }
    }
    expect(violations).toEqual([]);
  });
});
