/** Pack envelope signing-input construction and Ed25519 verification. */

import crypto from "node:crypto";
import { PackError, canonicalizeJson } from "./canonical-json.js";

export type PackRole = "catalog" | "pack" | "release";

const ROLE_PATH: Record<PackRole, string> = {
  catalog: "catalog",
  pack: "pack",
  release: "release",
};
const DEFAULT_PURPOSE = "apcore-packs";

function strictBase64(value: unknown): Buffer {
  if (typeof value !== "string" || /\s/.test(value)) {
    throw new PackError("PACK_SIGNATURE_INVALID", "invalid base64");
  }
  const decoded = Buffer.from(value, "base64");
  if (decoded.toString("base64") !== value) {
    throw new PackError("PACK_SIGNATURE_INVALID", "non-canonical base64");
  }
  return decoded;
}

function strictBase64Url(value: unknown): Buffer {
  if (typeof value !== "string" || /\s/.test(value)) {
    throw new PackError("PACK_SIGNATURE_INVALID", "invalid base64url");
  }
  const decoded = Buffer.from(value, "base64url");
  if (decoded.toString("base64url") !== value) {
    throw new PackError("PACK_SIGNATURE_INVALID", "non-canonical base64url");
  }
  return decoded;
}

function payloadOf(envelope: Record<string, unknown>): Record<string, unknown> {
  const payload: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(envelope)) {
    if (key !== "signature") payload[key] = value;
  }
  return payload;
}

export function signingInput(
  envelope: Record<string, any>,
  role: PackRole,
  options: { scope?: string; purpose?: string; keyId?: string } = {},
): Buffer {
  const rolePath = ROLE_PATH[role];
  if (!rolePath) throw new PackError("PACK_SIGNATURE_INVALID", "unknown role");
  const scope = options.scope ?? envelope.scope ?? "default";
  const keyId = options.keyId ?? envelope.signature?.key_id ?? "";
  const prefix = `${options.purpose ?? DEFAULT_PURPOSE}/${rolePath}/v1/${scope}/${keyId}\n`;
  return Buffer.from(prefix + canonicalizeJson(JSON.stringify(payloadOf(envelope))), "utf8");
}

export function verifyEnvelope(
  envelope: Record<string, any>,
  sourceConfig: Record<string, any>,
  role: PackRole,
  sourceOverrides: Record<string, any> = {},
): string {
  const keys: any[] = sourceOverrides.public_keys ?? sourceConfig.public_keys ?? [];
  const revoked = new Set<string>(sourceConfig.revoked_key_ids ?? []);
  const signature = envelope.signature ?? {};
  const keyId = signature.key_id;
  if (typeof keyId !== "string" || !keyId) {
    throw new PackError("PACK_SIGNATURE_INVALID", "missing key id");
  }
  if (keys.some((key) => key && typeof key === "object" && key.d)) {
    throw new PackError("PACK_SIGNATURE_INVALID", "private key material");
  }
  const key = keys.find((item) => item && item.kid === keyId);
  if (!key) throw new PackError("PACK_KEY_UNKNOWN", `unknown key ${keyId}`);
  if (revoked.has(keyId) || key.revoked === true) {
    throw new PackError("PACK_KEY_REVOKED", `revoked key ${keyId}`);
  }
  if (signature.alg !== "Ed25519" || key.alg !== "Ed25519") {
    throw new PackError("PACK_SIGNATURE_INVALID", "unsupported algorithm");
  }
  if (key.kty !== "OKP" || key.crv !== "Ed25519") {
    throw new PackError("PACK_SIGNATURE_INVALID", "unsupported key type");
  }
  const publicBytes = strictBase64Url(key.x);
  if (publicBytes.length !== 32) {
    throw new PackError("PACK_SIGNATURE_INVALID", "invalid public key length");
  }
  const signatureBytes = strictBase64(signature.sig);
  if (signatureBytes.length !== 64) {
    throw new PackError("PACK_SIGNATURE_INVALID", "invalid signature length");
  }
  const scope =
    sourceOverrides.scope ?? envelope.scope ?? sourceConfig.scope ?? "default";
  const message = signingInput(envelope, role, {
    scope,
    purpose: sourceOverrides.purpose_prefix ?? DEFAULT_PURPOSE,
    keyId,
  });
  const publicKey = crypto.createPublicKey({
    key: { kty: "OKP", crv: "Ed25519", x: key.x },
    format: "jwk",
  });
  if (!crypto.verify(null, message, publicKey, signatureBytes)) {
    throw new PackError("PACK_SIGNATURE_INVALID", "signature verification failed");
  }
  return message.toString("base64");
}
