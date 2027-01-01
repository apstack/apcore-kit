const PEERS = {
  schema: ["ajv", "esbuild"],
  mcp: [
    "@modelcontextprotocol/sdk", "@modelcontextprotocol/node", "@modelcontextprotocol/server",
    "ajv", "express", "js-yaml", "jsonwebtoken", "mcp-embedded-ui",
  ],
  a2a: ["@a2a-js/sdk", "express", "js-yaml", "jsonwebtoken"],
  cli: ["@sinclair/typebox", "ajv", "commander", "js-yaml", "keytar", "string-width", "wrap-ansi"],
  embedded: ["commander", "string-width", "wrap-ansi"],
} as const;

type PeerProfile = keyof typeof PEERS;

export function missingPeerDiagnostic(profile: PeerProfile, entry: string, error: unknown): Error | undefined {
  if (!(error instanceof Error) || (error as NodeJS.ErrnoException).code !== "ERR_MODULE_NOT_FOUND") {
    return undefined;
  }
  const peer = /^Cannot find package '([^']+)'/.exec(error.message)?.[1];
  if (!peer || !(PEERS[profile] as readonly string[]).includes(peer)) return undefined;
  return new Error(`${entry} requires '${peer}'. Run npm install ${peer} or pnpm add ${peer}.`, { cause: error });
}

export async function loadOptionalSurface<T>(
  profile: PeerProfile,
  entry: string,
  load: () => Promise<T>,
): Promise<T> {
  try {
    return await load();
  } catch (error) {
    throw missingPeerDiagnostic(profile, entry, error) ?? error;
  }
}
