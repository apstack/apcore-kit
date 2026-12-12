import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import yaml from "js-yaml";

export function checkBridgeCoreLock(lock, version) {
  const key = `apcore-js@${version}`;
  const direct = lock?.importers?.["."]?.dependencies?.["apcore-js"]?.version;
  const packages = lock?.packages ?? {};
  const coreKeys = Object.keys(packages).filter((name) => name.startsWith("apcore-js@"));
  const resolution = packages[key]?.resolution;
  const tarball = `https://registry.npmjs.org/apcore-js/-/apcore-js-${version}.tgz`;

  if (
    typeof direct !== "string" ||
    (direct !== version && !direct.startsWith(`${version}(`)) ||
    coreKeys.length !== 1 ||
    coreKeys[0] !== key ||
    !/^sha512-[A-Za-z0-9+/]{86}==$/.test(resolution?.integrity ?? "") ||
    (resolution.tarball !== undefined && resolution.tarball !== tarball)
  ) {
    throw new Error(`pnpm-lock.yaml must lock apcore-js ${version} from npm with integrity`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [, , lockfile, version] = process.argv;
  checkBridgeCoreLock(yaml.load(readFileSync(lockfile, "utf8")), version);
}
