/**
 * Independently gated OpenAI converter entry point (`apcore-kit/mcp/openai`).
 *
 * Transport-only `apcore-kit/mcp` startup never imports this module, so the
 * shared `toolkit` `openai_strict` validator (and its own dependencies) stay
 * out of a transport-only install. Import this subpath when exporting OpenAI
 * function/response tool definitions.
 */

import { assertOpenAiStrictCompatible } from "../toolkit/openai-strict.js";
import { OpenAIConverter } from "./converters/openai.js";
import type { ConvertRegistryOptions } from "./converters/openai.js";
import { resolveRegistry } from "./types.js";
import type { OpenAIToolDef, RegistryOrExecutor } from "./types.js";

export { OpenAIConverter };
export type { ConvertOptions, ConvertRegistryOptions } from "./converters/openai.js";

export interface ToOpenaiToolsOptions extends ConvertRegistryOptions {}

/**
 * Export apcore Registry modules as OpenAI-compatible tool definitions and
 * validate strict schemas against the shared Toolkit strict validator.
 */
export function toOpenaiTools(
  registryOrExecutor: RegistryOrExecutor,
  options: ToOpenaiToolsOptions = {},
): OpenAIToolDef[] {
  const converter = new OpenAIConverter();
  const tools = converter.convertRegistry(resolveRegistry(registryOrExecutor), options);
  for (const tool of tools) {
    const fn = tool.function;
    if (fn.strict === true) {
      assertOpenAiStrictCompatible(fn.parameters, { moduleId: fn.name, side: "input" });
    }
  }
  return tools;
}
