import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import {
  MetricsCollector,
  UsageCollector,
  renderPrometheusMetrics,
} from 'apcore-kit/ops';

interface PrometheusCase {
  id: string;
  input: {
    collector_state: {
      apcore_module_calls_total: number;
      apcore_module_errors_total: number;
      apcore_module_duration_seconds_observations: number[];
    };
  };
  expected: { output_contains: string[]; format: string };
}

const fixture: { test_cases: PrometheusCase[] } = JSON.parse(
  readFileSync(new URL('../../../conformance/ops/prometheus_metrics.json', import.meta.url), 'utf8'),
);

describe('renderPrometheusMetrics', () => {
  it.each(fixture.test_cases)('$id', ({ input, expected }) => {
    const collector = new MetricsCollector();
    const state = input.collector_state;
    for (let count = 0; count < state.apcore_module_calls_total; count++) {
      collector.recordCall('demo.op');
    }
    for (let count = 0; count < state.apcore_module_errors_total; count++) {
      collector.recordError('demo.op', 'MODULE_EXECUTE_ERROR');
    }
    for (const duration of state.apcore_module_duration_seconds_observations) {
      collector.observeDuration('demo.op', duration);
    }

    const output = renderPrometheusMetrics(collector);
    expect(expected.format).toBe('prometheus_text');
    for (const metric of expected.output_contains) {
      expect(output).toContain(metric);
    }
    expect(output).toContain(`apcore_module_calls_total{module_id="demo.op",status="success"} ${state.apcore_module_calls_total}\n`);
    expect(output).toContain(`apcore_module_errors_total{module_id="demo.op",error_code="MODULE_EXECUTE_ERROR"} ${state.apcore_module_errors_total}\n`);
    expect(output).toContain(`apcore_module_duration_seconds_count{module_id="demo.op"} ${state.apcore_module_duration_seconds_observations.length}\n`);
  });

  it('preserves the collected text when there is no usage data', () => {
    const bytes = 'sample_counter{label="\u6e2c\u8a66"} 1\n';
    const metrics = { exportPrometheus: () => bytes };
    expect(renderPrometheusMetrics(metrics)).toBe(bytes);
    expect(renderPrometheusMetrics(metrics, new UsageCollector())).toBe(bytes);
  });

  it('preserves all usage metric families and the final newline', () => {
    const collector = new MetricsCollector();
    collector.recordCall('sample.module');
    const usageCollector = new UsageCollector();
    usageCollector.record('sample.module', 'caller', 25, true);
    usageCollector.record('sample.module', 'caller', 30, false);
    const usage = [
      '# HELP apcore_usage_calls_24h Module calls in the last 24 hours by status',
      '# TYPE apcore_usage_calls_24h gauge',
      'apcore_usage_calls_24h{module_id="sample.module",status="success"} 1',
      'apcore_usage_calls_24h{module_id="sample.module",status="error"} 1',
      '# HELP apcore_usage_calls_total Deprecated alias of apcore_usage_calls_24h',
      '# TYPE apcore_usage_calls_total gauge',
      'apcore_usage_calls_total{module_id="sample.module",status="success"} 1',
      'apcore_usage_calls_total{module_id="sample.module",status="error"} 1',
      '# HELP apcore_usage_error_rate Module error rate (0.0-1.0)',
      '# TYPE apcore_usage_error_rate gauge',
      'apcore_usage_error_rate{module_id="sample.module"} 0.5',
      '# HELP apcore_usage_p50_latency_ms Module p50 latency in milliseconds',
      '# TYPE apcore_usage_p50_latency_ms gauge',
      'apcore_usage_p50_latency_ms{module_id="sample.module"} 25',
      '# HELP apcore_usage_p95_latency_ms Module p95 latency in milliseconds',
      '# TYPE apcore_usage_p95_latency_ms gauge',
      'apcore_usage_p95_latency_ms{module_id="sample.module"} 30',
      '# HELP apcore_usage_p99_latency_ms Module p99 latency in milliseconds',
      '# TYPE apcore_usage_p99_latency_ms gauge',
      'apcore_usage_p99_latency_ms{module_id="sample.module"} 30',
      '',
    ].join('\n');
    const rendered = renderPrometheusMetrics(collector, usageCollector);
    expect(rendered).toBe(collector.exportPrometheus() + usage);
  });
});

function collectorWithOneCounter(): MetricsCollector {
  const collector = new MetricsCollector();
  collector.recordCall('math.add');
  return collector;
}

describe('Contract: renderPrometheusMetrics', () => {
  it('observability.export.input.collector.required: collector is required and its live data is rendered', () => {
    const collector = new MetricsCollector();
    collector.recordCall('math.add');
    const text = renderPrometheusMetrics(collector);
    expect(text).toContain('apcore_module_calls_total');
    expect(text).toContain('module_id="math.add"');
    expect(text).toContain('status="success"');
  });

  it('observability.export.error.none: export over empty collector returns string without throwing', () => {
    const collector = new MetricsCollector();
    const text = renderPrometheusMetrics(collector);
    expect(typeof text).toBe('string');
  });

  it('observability.export.returns.prometheus_text: returns UTF-8 string with HELP/TYPE comment lines', () => {
    const collector = collectorWithOneCounter();
    const text = renderPrometheusMetrics(collector);
    expect(typeof text).toBe('string');
    // Round-trips through UTF-8 without loss.
    expect(Buffer.from(text, 'utf-8').toString('utf-8')).toBe(text);
    // Prometheus exposition comment lines are present for a known metric.
    expect(text).toContain('# HELP apcore_module_calls_total');
    expect(text).toContain('# TYPE apcore_module_calls_total counter');
  });

  it('observability.export.property.async: export() is synchronous, returns a concrete string (not a Promise)', () => {
    const collector = collectorWithOneCounter();
    const result = renderPrometheusMetrics(collector);
    expect(typeof result).toBe('string');
    expect(result).not.toBeInstanceOf(Promise);
  });

  it('observability.export.property.thread_safe: >=8 concurrent exports yield identical snapshots, no throw', async () => {
    const collector = collectorWithOneCounter();
    const doExport = async (): Promise<string> => {
      await Promise.resolve();
      return renderPrometheusMetrics(collector);
    };
    const results = await Promise.all(Array.from({ length: 12 }, () => doExport()));
    expect(results.length).toBe(12);
    const first = results[0];
    expect(results.every((r) => r === first)).toBe(true);
    expect(first).toContain('apcore_module_calls_total');
  });

  it('observability.export.property.pure: export() does not mutate collector but reflects live state', () => {
    const collector = new MetricsCollector();
    collector.recordCall('math.add');

    const before = collector.getCallCounts('math.add');
    const first = renderPrometheusMetrics(collector);
    const after = collector.getCallCounts('math.add');
    // export() is a query: it does not mutate collector state.
    expect(after).toEqual(before);
    expect(first).toContain('math.add');

    // Live-state coupling: a new module appears on the next export.
    collector.recordCall('math.sub');
    const second = renderPrometheusMetrics(collector);
    expect(second).toContain('module_id="math.sub"');
    expect(first).not.toContain('module_id="math.sub"');
  });

  it('observability.export.property.idempotent: two successive calls on unchanged state are identical', () => {
    const collector = collectorWithOneCounter();
    const first = renderPrometheusMetrics(collector);
    const second = renderPrometheusMetrics(collector);
    expect(first).toBe(second);
    expect(first).not.toBe('');
  });
});


it('bounds p99 by the largest finite histogram bucket', () => {
  const collector = new MetricsCollector([0.02, 5, 10]);
  collector.observeDuration('slow', 20);
  collector.observeDuration('fast', 0.015);
  expect(collector.estimateP99LatencyMs('slow')).toBe(10_000);
  expect(collector.estimateP99LatencyMs('fast')).toBe(20);
  expect(collector.estimateP99LatencyMs('unused')).toBe(0);
});
