/** Keep observations in acquisition order so drift and outliers remain visible. */
export function summarize(values: number[]) {
  const sorted = [...values].sort((a,b) => a - b);
  const n = sorted.length;
  if (!n || !sorted.every(Number.isFinite)) throw new Error("Expected finite benchmark data");
  const median = (sorted[Math.floor((n-1)/2)] + sorted[Math.floor(n/2)]) / 2;
  return { median, p95: sorted[Math.ceil(0.95*n)-1], max: sorted[n-1], samples: values };
}

export const trials = Number(process.env.AOT_BENCH_TRIALS ?? 21);
if (!Number.isSafeInteger(trials) || trials < 1) throw new Error("Invalid AOT_BENCH_TRIALS");
