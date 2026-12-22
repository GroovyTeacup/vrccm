import { writeFileSync } from 'node:fs';
import { join, relative, resolve as absolute } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, makeRecipe, resolve, UsageError } from './registry.mjs';
import { exitFor } from './report.mjs';
import { defaultPolicy, policies, runSelection } from './run.mjs';
import { evidenceWriter, fingerprint, withRun } from './workspace.mjs';

const drawer = 'worlds.drawer';
const repetitions = 20;
export function summarize(values) {
  const sorted = values.filter(Number.isFinite).sort((a, b) => a - b);
  const n = sorted.length;
  const round = value => Math.round(value * 100) / 100;
  const median = n ? round((sorted[Math.floor((n - 1) / 2)] + sorted[Math.floor(n / 2)]) / 2) : null;
  return { n, median, p95: n ? round(sorted[Math.ceil(n * 0.95) - 1]) : null };
}

// Check coverage is also used independently of benchmark timing samples.
export function qualifies(pairs, feature = drawer) {
  const { logic, cases } = resolve(feature);
  const required = [...logic, ...cases];
  return pairs.length === repetitions && pairs.every(({ checks }) => checks.length === required.length &&
    exitFor(checks) === 0 && required.every(id => checks.some(c => c.id === id)));
}

export function assessBatch(pairs, feature = drawer, stopped) {
  const journeys = pairs.flatMap(pair => pair.checks.filter(c => c.layer === 'browser-fixture'));
  const perPair = key => summarize(pairs.map(pair => pair[key]));
  const perCase = key => summarize(journeys.map(c => c.timings?.[key]));
  const batch = { totalMs: perPair('totalMs'), contextMs: perPair('contextMs'), logicMs: perPair('logicMs'),
    browserMs: perPair('browserMs'), checkBytes: perPair('checkBytes') };
  const cases = { resetMs: perCase('resetMs'), actionMs: perCase('actionMs'), observeMs: perCase('observeMs'),
    shotMs: perCase('shotMs'), caseMs: summarize(journeys.map(c => c.durationMs)) };
  const passed = qualifies(pairs, feature);
  // A failed journey can stop before collecting timings. Only a passing batch
  // needs full sample counts; missing required evidence still takes precedence.
  const expected = repetitions * resolve(feature).cases.length;
  if (!stopped && passed && (Object.values(batch).some(s => s.n !== repetitions) ||
      Object.values(cases).some(s => s.n !== expected))) stopped = 'incomplete measurement samples';
  const blocked = Boolean(stopped) || pairs.length !== repetitions || pairs.some(pair => exitFor(pair.checks) === 2);
  return { qualified: !blocked && passed, stopped, metrics: { ...batch, ...cases }, exitCode: blocked ? 2 : passed ? 0 : 1 };
}

export function withMeasurement(root, collect) {
  return withRun(root, async run => {
    const warmup = join(run.dir, 'warmup');
    evidenceWriter(warmup, true); // Also present if browser startup fails.
    const { exitCode, ...report } = await collect(run);
    const text = JSON.stringify(report, null, 2);
    // The workspace writer only accepts descendants. Validate the run lock and
    // directory via the warmup folder immediately before exclusive root creation.
    evidenceWriter(warmup);
    writeFileSync(join(run.dir, 'measurement.json'), text, { flag: 'wx' });
    return { summary: report.summary, exitCode };
  }, 'measure');
}

async function measure(root, args) {
  const feature = args[0] === '--feature' ? args[1] : drawer;
  const policy = args[0] === '--policy' ? args[1] : defaultPolicy;
  if ((args.length && (args.length !== 2 || !['--feature', '--policy'].includes(args[0]))) ||
      ![drawer, 'worlds.tags'].includes(feature) || !policies.includes(policy)) {
    throw new UsageError('Expected --policy serial|overlap|pair or --feature worlds.tags');
  }
  const { withBrowser } = await import('./browser.mjs');
  const result = await withMeasurement(root, async ({ runId, dir, signal, changed }) => {
    const recipe = makeRecipe(feature, true);
    const initial = await fingerprint(root);
    const pairs = [];
    let renderer, warmup, stopped;
    const isStale = async () => {
      if (changed() || (await fingerprint(root)) !== initial) stopped = 'source changed';
      return Boolean(stopped);
    };
    try {
      await withBrowser(root, async runtime => {
        renderer = runtime.version;
        const useRuntime = use => use(runtime);
        warmup = await runSelection(root, recipe, join(dir, 'warmup'), useRuntime, signal, { policy, isStale });
        if (exitFor(warmup.checks) !== 0) { stopped ??= 'warm-up failed'; return; }
        for (let i = 0; i < repetitions; i++) {
          if (signal.aborted || await isStale()) break;
          const start = performance.now();
          describe(root, feature);
          const contextMs = performance.now() - start;
          const pair = await runSelection(root, recipe, join(dir, `pair-${i + 1}`), useRuntime, signal,
            { policy, reverse: i % 2 === 1, isStale });
          pairs.push({ ...pair, contextMs, checkBytes: Buffer.byteLength(JSON.stringify(pair.checks)) });
        }
      }, signal);
    } catch {
      stopped ??= 'runtime unavailable';
    }
    if (signal.aborted) stopped = 'deadline or interruption';
    if (!stopped) await isStale();
    const { exitCode, ...batch } = assessBatch(pairs, feature, stopped);
    const summary = { runId, feature, renderer, policy, ...batch,
      ...(feature === drawer ? { pairs: pairs.length } : { repetitions: pairs.length }),
      journeys: pairs.flatMap(pair => pair.checks).filter(c => c.layer === recipe.target && c.status === 'pass').length,
      failures: pairs.flatMap(pair => pair.checks).filter(c => c.status !== 'pass').length,
      report: relative(root, join(dir, 'measurement.json')).replaceAll('\\', '/') };
    return { exitCode, summary, recipe, fingerprint: initial, warmup, pairs };
  });
  console.log(JSON.stringify(result.summary));
  process.exitCode = result.exitCode;
}

if (process.argv[1] && absolute(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    await measure(fileURLToPath(new URL('../../', import.meta.url)), process.argv.slice(2));
  } catch (error) {
    console.error(error instanceof UsageError ? error.message : 'Measurement blocked. Check prerequisites and artifact access.');
    process.exitCode = 2;
  }
}
