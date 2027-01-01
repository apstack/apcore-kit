// Use the round-trippable decimal representation of the JS numbers on the wire.
// The scale is bounded by the exponent range of a finite double.
function parts(n: number): [bigint, number] {
  const [digits, exponent = "0"] = n.toString().split("e");
  const [whole, fraction = ""] = digits.split(".");
  return [BigInt(whole + fraction), Number(exponent) - fraction.length];
}

export function exactMultiple(n: number, unit: number): boolean {
  if (!Number.isFinite(n) || !Number.isFinite(unit) || unit <= 0) return false;
  if (Number.isSafeInteger(n) && Number.isSafeInteger(unit)) return n % unit === 0;
  const [a, e] = parts(n);
  const [b, f] = parts(unit);
  const scale = Math.min(e, f);
  return (a * 10n ** BigInt(e - scale)) % (b * 10n ** BigInt(f - scale)) === 0n;
}
