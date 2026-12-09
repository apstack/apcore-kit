/**
 * Embed APCore Kit in a TypeScript host with the top-level `app` layer.
 */
import { createApp } from 'apcore-kit/app';

const HealthReport = {
  description: 'Return a fixed health report.',
  inputSchema: { type: 'object', properties: {} },
  outputSchema: { type: 'object', properties: { status: { type: 'string' } } },
  async execute() {
    return { status: 'ok' };
  },
};

async function main(): Promise<void> {
  const app = await createApp({
    enabledLayers: ['config', 'runtime', 'ops', 'toolkit'],
    enableMetrics: true,
    enableUsage: true,
  });

  await app.registry.register('host.health', HealthReport);

  // Governance, middleware, metrics, and usage are already wired.
  console.log(await app.call('host.health'));
  console.log(app.renderPrometheusMetrics());

  await app.close();
}

void main();
