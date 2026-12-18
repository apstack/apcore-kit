import { Config } from "../../../src/config/index.js";
import { FilesystemDiscoverer } from "../../../src/toolkit/discovery.js";
// Instrument configuration construction without replacing the real SDK Config.
const load = Config.load;
Config.load = (...args: Parameters<typeof load>) => {
  console.log("config bootstrap diagnostic");
  return load.apply(Config, args);
};
const scan = FilesystemDiscoverer.prototype.scan;
FilesystemDiscoverer.prototype.scan = function () {
  console.log("discovery bootstrap diagnostic");
  return scan.call(this);
};
process.argv = [process.argv[0], "apcore-mcp", "--extensions-dir", "tests/mcp/fixtures/stdio-extensions", "--no-async"];
const { main } = await import("../../../src/mcp/cli.js");
await main();
