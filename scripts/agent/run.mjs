import { execFile } from 'node:child_process';
import { createRequire } from 'node:module';
import { dirname, join, relative } from 'node:path';
import { promisify } from 'node:util';
import { notChecked, rustNotChecked, resolve } from './registry.mjs';
import { evaluateCase } from './report.mjs';
import { childEnv, fingerprint, withRun } from './workspace.mjs';

const require = createRequire(import.meta.url);
const exec = promisify(execFile);
const elapsed = start => Math.round(performance.now() - start);

// Vitest's assertionResults has one entry per test case. Schema v1 and exitFor
// still use `assertions` as the positive evidence count across all layers.
function logicCount(testCases) {
  return { testCases, countUnit: 'test-cases', assertions: testCases };
}

function blocked(id, layer, actual) {
  const count = layer === 'logic' ? logicCount(0) : { assertions: 0 };
  return { id, layer, status: 'blocked', ...count, durationMs: 0, evidence: [], expected: 'completed check', actual };
}

export function logicResults(root, files, report, code) {
  const rows = Array.isArray(report?.testResults) ? report.testResults : [];
  const failedCount = rows.reduce((count, row) => count + (Array.isArray(row?.assertionResults)
    ? row.assertionResults.filter(t => t?.status === 'failed').length : 0), 0);
  const consistent = failedCount > 0
    ? code === 1 && report.success === false && failedCount === report.numFailedTests
    : code === 0 && report?.success === true && !report.numFailedTests;
  if (!consistent || rows.length !== files.length) {
    return files.map(id => blocked(id, 'logic', 'Vitest exit or suite count disagrees with reported test cases'));
  }
  return files.map(id => {
    const matches = rows.filter(row => typeof row?.name === 'string' && relative(root, row.name).replaceAll('\\', '/') === id);
    const row = matches[0];
    const tests = row?.assertionResults;
    if (matches.length !== 1 || !Array.isArray(tests) || !tests.length ||
        tests.some(test => !['passed', 'failed'].includes(test?.status))) {
      return blocked(id, 'logic', 'Incomplete Vitest results');
    }
    const failed = tests.filter(test => test.status === 'failed').length;
    if (row.status !== (failed ? 'failed' : 'passed')) {
      return blocked(id, 'logic', 'Vitest did not finish cleanly');
    }
    return { id, layer: 'logic', status: failed ? 'fail' : 'pass', ...logicCount(tests.length),
      durationMs: Math.max(0, row.endTime - row.startTime) || 0, evidence: [],
      ...(failed ? { expected: 'all tests passing', actual: { failed, firstTestIndex: tests.findIndex(t => t.status === 'failed') } } : {}) };
  });
}

export async function runLogic(root, files, signal) {
  try {
    const manifest = require.resolve('vitest/package.json');
    const bin = join(dirname(manifest), require(manifest).bin.vitest);
    const { stdout, code = 0 } = await exec(process.execPath,
      [bin, 'run', '--config', 'scripts/agent/vitest.config.mjs', ...files],
      { cwd: root, env: childEnv(), timeout: 30000, signal, windowsHide: true, encoding: 'utf8', maxBuffer: 4 * 1024 * 1024 })
      .catch(error => { if (error.code === 1) return error; throw error; });
    return logicResults(root, files, JSON.parse(stdout), code);
  } catch {
    return files.map(id => blocked(id, 'logic', 'Vitest unavailable, timed out or returned invalid JSON. Run npm test.'));
  }
}

export const defaultPolicy = 'pair';
export const policies = ['serial', 'overlap', 'pair'];

export async function runSelection(root, recipe, dir, withRuntime, signal, options = {}) {
  if (recipe.backend === 'rust') throw new Error('Rust recipes cannot use the scripted runner');
  const { logic, cases } = resolve(recipe.selectionId);
  const { policy = defaultPolicy, evaluate = evaluateCase } = options;
  if (!policies.includes(policy)) throw new Error('Unknown schedule');
  const order = { started: [], finished: [] };
  const start = performance.now();
  const pages = new Map();
  let logicMs = 0, browserMs = 0, stale = false;
  async function interrupted() {
    stale ||= signal.aborted || Boolean(await options.isStale?.());
    return stale;
  }
  async function suites() {
    if (!logic.length) return [];
    try {
      const rows = await (options.logic ?? runLogic)(root, logic, signal);
      if (rows.length !== logic.length) throw new Error();
      return logic.map(id => {
        const matches = rows.filter(c => c.id === id && c.layer === 'logic');
        return matches.length === 1 ? matches[0] : blocked(id, 'logic', 'Missing or duplicate suite');
      });
    } catch {
      return logic.map(id => blocked(id, 'logic', 'Invalid or unavailable suite results'));
    } finally { logicMs = elapsed(start); }
  }
  async function runPage(runtime, id) {
    order.started.push(id);
    try {
      const check = await evaluate(runtime, recipe, id, dir);
      if (check.id !== id || check.layer !== recipe.target) throw new Error();
      check.evidence = check.evidence.map(file => relative(root, file).replaceAll('\\', '/'));
      pages.set(id, check);
    } catch {
      pages.set(id, blocked(id, recipe.target, 'Isolated page or evidence unavailable'));
    } finally { order.finished.push(id); }
  }
  async function browser() {
    const began = performance.now();
    const queue = options.reverse ? [...cases].reverse() : [...cases];
    const width = policy === 'pair' ? 2 : 1;
    try {
      await withRuntime(async runtime => {
        while (queue.length && !await interrupted()) {
          // Each isolated page owns its context, ledger, and evidence directory.
          await Promise.all(queue.splice(0, width).map(id => runPage(runtime, id)));
          if (await interrupted()) break;
        }
      });
    } catch {
      pages.set('browser', blocked('browser', recipe.target, 'Browser setup or teardown failed; check prerequisites'));
    } finally { browserMs = elapsed(began); }
  }
  const logicTask = suites();
  if (policy === 'serial') await logicTask;
  const [checks] = await Promise.all([logicTask, browser()]);
  for (const id of cases) {
    if (pages.has(id)) checks.push(pages.get(id));
    else if (!stale) checks.push(blocked(id, recipe.target, 'Case did not run'));
  }
  if (pages.has('browser')) checks.push(pages.get('browser'));
  if (stale) checks.push(staleCheck(recipe));
  return { checks, order, policy, logicMs, browserMs, totalMs: elapsed(start) };
}

const staleCheck = recipe => ({ ...blocked('source', recipe.target, 'Edited or interrupted during run; rerun on current code'), status: 'stale' });

export async function verify(root, recipe, adapters = {}) {
  const start = performance.now();
  const selection = resolve(recipe.selectionId);
  const rust = recipe.backend === 'rust';
  const inputs = () => fingerprint(root, false, rust);
  return withRun(root, async ({ runId, dir, signal, changed }) => {
    const initial = await inputs();
    let stale = adapters.expected !== undefined && adapters.expected !== initial;
    if (stale) throw new Error('Source changed before handoff');
    async function isStale() {
      stale ||= await inputs().catch(() => null) !== initial || changed();
      return stale;
    }
    let renderer = 'unavailable', startupMs = 0;
    async function withRuntime(use) {
      const began = performance.now();
      const browser = adapters.browser ?? (await import('./browser.mjs')).withBrowser;
      return browser(root, runtime => {
        renderer = runtime.version;
        startupMs = elapsed(began);
        return use(runtime);
      }, signal, initial);
    }
    const { checks, order, policy, logicMs, browserMs, timings } = rust
      ? await (await import('./rust-case.mjs')).runRustCase(root, recipe, dir, withRuntime, signal, isStale)
      : await runSelection(root, recipe, dir, withRuntime, signal, { ...adapters, isStale });
    if (await isStale() && !checks.some(c => c.status === 'stale')) checks.push(staleCheck(recipe));
    return { schemaVersion: 1, runId, recipe, fingerprint: initial,
      sourceChanged: Boolean(adapters.previous && adapters.previous !== initial), selectionReasons: [selection.id],
      renderer, mode: adapters.mode ?? 'cold', policy, order, timings: { startupMs, logicMs, browserMs, ...timings, totalMs: elapsed(start) }, checks,
            notChecked: rust ? (checks.some(c => c.layer === 'rust-fixture' && c.assertions > 0) ? rustNotChecked : ['SQLite', ...rustNotChecked]) : notChecked,
      replay: `node scripts/agent.mjs rerun ${runId}` };
  }, 'verify', adapters.signal, { rust });
}
