import { createRequire } from 'node:module';
import { ConfigError } from '../config/errors.js';

const requireFromKit = createRequire(import.meta.url);

/** Load the parser only for operations that read YAML. */
export function loadYamlParser(subpath: string): typeof import('js-yaml') {
  try {
    return requireFromKit('js-yaml') as typeof import('js-yaml');
  } catch (cause) {
    if ((cause as NodeJS.ErrnoException).code !== 'MODULE_NOT_FOUND') throw cause;
    throw new ConfigError(`${subpath} YAML operations require the optional peer dependency js-yaml. Run npm install js-yaml or pnpm add js-yaml in the host project.`, {
      cause: cause instanceof Error ? cause : undefined,
    });
  }
}
