import { readFile } from "node:fs/promises";
import { compileValidators, verifyArtifacts } from "apcore-kit/schema";

const [source, destination] = process.argv.slice(2);
if (!source || !destination || process.argv.length !== 4) {
  console.error("Usage: node compile.mjs schemas.json output-directory");
  process.exitCode = 2;
} else {
  const schemas = JSON.parse(await readFile(source, "utf8"));
  const build = await compileValidators({ schemas, minify: true });
  verifyArtifacts(build.files, build.manifestDigest);
  await build.writeTo(destination);
  console.log(JSON.stringify({ manifestDigest: build.manifestDigest, files: Object.keys(build.files) }));
}
