import { isTrustedIdentity, type Identity } from "apcore-js";

/** Read only an authenticated Core identity's partition attribute. */
export function verifiedPartition(identity: Identity | null): string | null {
  if (!isTrustedIdentity(identity)) return null;
  const partition = identity.attrs["partition_id"] ?? identity.attrs["tenant_id"];
  return typeof partition === "string" && partition.trim().length > 0 ? partition : null;
}
