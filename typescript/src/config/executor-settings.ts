import {
  createRedactionRules,
  ExecutorSettings,
  InvalidInputError,
  type RedactionRuleOptions,
} from "apcore-js";

type SettingsConfig = { get(key: string): unknown };

let warnedAboutLegacyRedaction = false;

/** Compile typed Core limits and audit redaction rules from Kit configuration. */
export function compileExecutorSettings(config: SettingsConfig): ExecutorSettings {
  const mergeDepth = config.get("stream.max_merge_depth");
  return new ExecutorSettings({
    defaultTimeoutMs: readLimit(config, "executor.default_timeout"),
    globalTimeoutMs: readLimit(config, "executor.global_timeout"),
    maxCallDepth: readLimit(config, "executor.max_call_depth"),
    maxModuleRepeat: readLimit(config, "executor.max_module_repeat"),
    maxStreamMergeDepth: typeof mergeDepth === "number" && Number.isSafeInteger(mergeDepth) && mergeDepth > 0
      ? mergeDepth : undefined,
    auditRedaction: createRedactionRules(readRedactionOptions(config)),
  });
}

function readLimit(config: SettingsConfig, key: string): number | undefined {
  const value = config.get(key);
  if (value == null) return undefined;
  if (typeof value !== "number") throw new InvalidInputError(`'${key}' must be an integer`);
  return value;
}

export function readRedactionOptions(config: { get(key: string): unknown }): RedactionRuleOptions {
  const reads: [string, string][] = [
    ["sensitive_keys", "field_patterns"],
    ["regex_patterns", "value_patterns"],
    ["replacement", "replacement"],
  ];
  const usedLegacyKeys: string[] = [];
  const [sensitiveKeys, regexPatterns, replacement] = reads.map(([current, legacy]) => {
    const value = config.get(`obs.redaction.${current}`);
    if (value != null) return value;
    const key = `observability.redaction.${legacy}`;
    const fallback = config.get(key);
    if (fallback != null) usedLegacyKeys.push(key);
    return fallback;
  });
  if (!warnedAboutLegacyRedaction && usedLegacyKeys.length > 0) {
    warnedAboutLegacyRedaction = true;
    console.warn(
      `[apcore-kit] Config keys ${usedLegacyKeys.join(", ")} are deprecated; ` +
      "use obs.redaction.sensitive_keys / obs.redaction.regex_patterns / obs.redaction.replacement instead.",
    );
  }
  const strings = (value: unknown): string[] | undefined =>
    Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : undefined;

  const maxRegexScanLength = config.get("obs.redaction.max_regex_scan_length");
  if (maxRegexScanLength != null && typeof maxRegexScanLength !== "number") {
    throw new InvalidInputError("Maximum regex scan length must be a non-negative safe integer");
  }
  return {
    sensitiveKeys: strings(sensitiveKeys),
    regexPatterns: strings(regexPatterns),
    replacement: typeof replacement === "string" ? replacement : undefined,
    maxRegexScanLength: maxRegexScanLength ?? undefined,
  };
}
