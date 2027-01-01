/**
 * Display overlay helpers — shared resolution logic for CLI surfaces.
 */

import { embeddedScope } from "./embedded-scope.js";
import type { ModuleDescriptor } from "./cli.js";
import { lookupBindingDisplay } from "./binding-display.js";

/**
 * Extract resolved display overlay from a ModuleDescriptor's metadata.
 *
 * Resolution order:
 *   1. `descriptor.metadata.display` — overlay already baked into the
 *      descriptor (e.g. applied by apcore-toolkit's RegistryWriter at
 *      discovery time).
 *   2. Binding display map — populated by
 *      `applyToolkitIntegration(undefined, bindingPath)` from a
 *      `.binding.yaml` supplied via `--binding`. Used as a fallback when
 *      the descriptor was registered without overlay metadata.
 */
export function getDisplay(descriptor: ModuleDescriptor): Record<string, unknown> {
  const metadata = descriptor.metadata ?? {};
  const display = (metadata as Record<string, unknown>).display;
  if (display && typeof display === "object" && !Array.isArray(display)) {
    return display as Record<string, unknown>;
  }
  if (embeddedScope.getStore()) return {};
  const overlay = lookupBindingDisplay(descriptor.moduleId);
  return overlay ?? {};
}

export function getCliDisplay(descriptor: ModuleDescriptor): Record<string, unknown> {
  const { cli } = getDisplay(descriptor);
  return cli && typeof cli === "object" && !Array.isArray(cli) ? cli as Record<string, unknown> : {};
}

const sentenceSegmenter = new Intl.Segmenter(undefined, { granularity: "sentence" });
const singleLine = (text: string): string => text.replace(/\s+/gu, " ").trim();

export function getCliDescriptions(descriptor: ModuleDescriptor): { description: string; summary: string } {
  const cli = getCliDisplay(descriptor);
  const description = typeof cli.description === "string" ? cli.description : descriptor.description ?? "";
  const explicitSummary = typeof cli.summary === "string" ? singleLine(cli.summary) : "";
  const firstLine = description.trim().split(/\r?\n/, 1)[0];
  const firstSentence = sentenceSegmenter.segment(firstLine)[Symbol.iterator]().next().value?.segment;
  return { description, summary: explicitSummary || singleLine(firstSentence ?? firstLine) };
}

/**
 * Return [displayName, description, tags] resolved from the display overlay.
 *
 * Falls back to scanner-provided values when no overlay is present.
 */
export function getCliDisplayFields(descriptor: ModuleDescriptor): [string, string, string[]] {
  const display = getDisplay(descriptor);
  const cli = getCliDisplay(descriptor);
  const name = (cli.alias as string | undefined)
    ?? (display.alias as string | undefined)
    ?? descriptor.moduleId;
  const desc = (cli.description as string | undefined) ?? descriptor.description;
  const tags = (display.tags as string[] | undefined) ?? descriptor.tags ?? [];
  return [name, desc, tags];
}
