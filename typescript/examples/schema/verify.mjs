import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { verifyArtifacts } from "apcore-kit/schema";

const [directory, expectedDigest] = process.argv.slice(2);
if (!directory || process.argv.length > 4) {
  console.error("Usage: node verify.mjs output-directory [expected-manifest-digest]");
  process.exitCode = 2;
} else {
  const entries = await readdir(directory, { withFileTypes: true });
  const files = Object.create(null);
  for (const entry of entries) {
    if (!entry.isFile()) continue;
    files[entry.name] = await readFile(join(directory, entry.name), "utf8");
  }
  const manifest = verifyArtifacts(files, expectedDigest);
  console.log(JSON.stringify({
    valid: true,
    split: manifest.split,
    templates: manifest.templates,
    entries: manifest.entries.length,
    files: Object.keys(files).length,
  }));
}
