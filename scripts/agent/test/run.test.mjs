import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, readdir, rename, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { spawnSync } from 'node:child_process';
import { BACK, CLOSE, TAGS, makeRecipe } from '../registry.mjs';
import { assessBatch, qualifies, summarize, withMeasurement } from '../measure.mjs';
import { fingerprint, withRun, loadRecipe, loadRecord } from '../workspace.mjs';
import { verify, logicResults, runLogic } from '../run.mjs';
import { exitFor, format } from '../report.mjs';
import { bounded } from '../deadline.mjs';

const files = ['src/navigation.test.ts', 'src/scrollAnchor.test.ts'];
const recipe = makeRecipe('worlds.drawer', true);
async function checkout(t) {
  const root = await mkdtemp(join(tmpdir(), 'vrccm-work-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await mkdir(join(root, 'src'));
  await mkdir(join(root, 'scripts/agent'), { recursive: true });
  for (const file of [...files, 'scripts/agent.mjs', 'index.html', 'package.json', 'package-lock.json', 'tsconfig.json',
    'vite.config.ts', 'vitest.config.ts']) await writeFile(join(root, file), 'baseline');
  return root;
}

const success = (id, layer) => ({ id, status: 'pass', layer, assertions: 1, durationMs: 1, evidence: [] });
const adapters = {
  logic: async (_, paths) => paths.map(id => success(id, 'logic')),
  browser: async (_, fn) => fn({ version: 'synthetic' }),
  evaluate: async (_, recipe, id) => success(id, recipe.target),
};

test('Rust fixture freshness is separate and catches a save undone in flight', async t => {
  const root = await checkout(t);
  await mkdir(join(root, 'src-tauri', 'src'), { recursive: true });
  const source = join(root, 'src-tauri', 'schema.sql');
  await writeFile(source, 'before');
  const old = await fingerprint(root), rust = await fingerprint(root, false, true);
  await mkdir(join(root, 'src-tauri', 'target'));
  await withRun(root, async ({ changed }) => {
    await writeFile(join(root, 'src-tauri', 'target', 'generated'), 'ignored');
    assert.equal(await fingerprint(root, false, true), rust);
    assert.equal(changed(), false);
  }, 'measure', undefined, { rust: true });
  await writeFile(join(root, 'src-tauri', 'src', 'untracked.rs'), 'new');
  assert.notEqual(await fingerprint(root, false, true), rust);
  await writeFile(source, 'after');
  assert.equal(await fingerprint(root), old);
  assert.notEqual(await fingerprint(root, false, true), rust);
  await withRun(root, async ({ changed }) => {
    await writeFile(source, 'temporary');
    await writeFile(source, 'after');
    for (let i = 0; i < 40 && !changed(); i++) await new Promise(r => setTimeout(r, 10));
    assert.equal(changed(), true);
  }, 'measure', undefined, { rust: true });
});

test('blocked and stale Rust diagnostics do not replace the replay pointer', async t => {
  const root = await checkout(t);
  await mkdir(join(root, 'src-tauri', 'src'), { recursive: true });
  const baseline = await verify(root, recipe, adapters);
  const rust = makeRecipe('worlds.tags', true, 'compact', true);
  const behavior = { ...success('tags.filter', 'browser-fixture'), status: 'fail' };
  for (const status of ['blocked', 'stale']) {
    const result = await withRun(root, () => ({ schemaVersion: 1, recipe: rust, checks: [behavior,
      { ...success('tags.filter.rust', 'rust-fixture'), status }] }), 'verify', undefined, { rust: true });
    assert.equal(exitFor(result.checks), 2);
    assert.equal((await loadRecord(root)).runId, baseline.runId);
    const diagnostic = await loadRecord(root, result.runId);
    assert.equal(diagnostic.checks[0].status, 'fail');
    assert.deepEqual(diagnostic.recipe, rust);
  }
  const demonstrated = await withRun(root, () => ({ schemaVersion: 1, recipe: rust, checks: [behavior] }), 'verify', undefined, { rust: true });
  assert.equal((await loadRecord(root)).runId, demonstrated.runId);
  assert.deepEqual(await loadRecipe(root), rust);
});

test('a fresh run includes every selection, replay uses current source and one case skips logic', async t => {
  const root = await checkout(t);
  const result = await verify(root, recipe, adapters);
  assert.equal(exitFor(result.checks), 0, JSON.stringify(result.checks));
  assert.deepEqual(result.checks.map(c => c.id), [...files, BACK, CLOSE]);
  assert.deepEqual(await loadRecipe(root), recipe);
  await writeFile(join(root, 'src/untracked.ts'), 'new');
  const prior = await loadRecord(root, result.runId);
  const next = await verify(root, prior.recipe, { ...adapters, previous: prior.fingerprint });
  assert.notEqual(next.fingerprint, result.fingerprint);
  assert.equal(next.sourceChanged, true);
  assert.notEqual(next.runId, result.runId);
  assert.deepEqual(next.recipe, recipe);
  const one = await verify(root, makeRecipe(CLOSE), adapters);
  assert.deepEqual(one.checks.map(c => c.id), [CLOSE]);
  assert.deepEqual(JSON.parse(format(one, true)), one);
});

test('compact and original desktop recipes replay with validated viewport dimensions', async t => {
  const root = await checkout(t);
  const old = await verify(root, recipe, adapters);
  const compact = makeRecipe('worlds.tags', true, 'compact');
  assert.deepEqual(compact.viewport, { width:960, height:640 });
  const result = await verify(root, compact, adapters);
  assert.deepEqual(await loadRecipe(root), compact);
  assert.deepEqual(await loadRecipe(root, old.runId), recipe);
  await writeFile(join(root, result.artifact), JSON.stringify({ ...result, recipe: { ...compact, viewport: {width:1,height:1} } }));
  await assert.rejects(loadRecipe(root));
  assert.throws(() => makeRecipe(BACK, true, 'unknown'));
});

test('a busy checkout fails closed and releases its lock even after an interrupted run', async t => {
  const root = await checkout(t);
  await assert.rejects(withRun(root, async ({ runId }) => {
    await assert.rejects(verify(root, recipe, adapters), new RegExp(runId));
    throw new Error('interrupt');
  }), /interrupt/);
  assert.equal(exitFor((await verify(root, recipe, adapters)).checks), 0);
});

test('partial, unavailable and edited-during-run checks are never green', async t => {
  const root = await checkout(t);
  for (const change of [
    { logic: async () => [] },
    { browser: async () => { throw new Error('PRIVATE_SENTINEL'); } },
    { evaluate: async (_, r, id) => {
      await writeFile(join(root, 'src/new.ts'), id);
      return success(id, r.target);
    } },
  ]) {
    const result = await verify(root, recipe, { ...adapters, ...change });
    assert.equal(exitFor(result.checks), 2);
    assert.doesNotMatch(JSON.stringify(result), /PRIVATE_SENTINEL/);
  }
});

test('failed cases replay, invalid recipes cannot redirect execution and retention preserves unrelated folders', async t => {
  const root = await checkout(t);
  const result = await verify(root, recipe, { ...adapters, evaluate: async (_, r, id) => ({ ...success(id, r.target), status: 'fail' }) });
  assert.equal(exitFor(result.checks), 1, JSON.stringify(result.checks));
  assert.deepEqual(await loadRecipe(root, result.runId), recipe);
  await assert.rejects(loadRecipe(root, '../not-a-run'));
  const path = join(root, result.artifact);
  for (const patch of [{ target: 'native' }, { seed: 3 }, { selectionId: 'unknown' }, { command: 'not allowed' }]) {
    await writeFile(path, JSON.stringify({ ...result, recipe: { ...recipe, ...patch } }));
    await assert.rejects(loadRecipe(root));
  }
  await writeFile(path, JSON.stringify(result));
  const runs = join(root, 'artifacts/agent/runs');
  await mkdir(join(runs, 'unrelated'));
  for (let i = 0; i < 21; i++) await verify(root, recipe, adapters);
  const remaining = await readdir(runs);
  assert.equal(remaining.length, 21);
  assert.ok(remaining.includes('unrelated'));
  assert.ok(!remaining.includes(result.runId));
  assert.deepEqual(await loadRecipe(root), recipe);
});

test('Vitest logic counts completed test cases, not individual expectations', async t => {
  const root = await checkout(t);
  const row = { name: join(root, files[0]), status: 'passed', assertionResults: [
    { status: 'passed', numPassingAsserts: 0 }, { status: 'passed', numPassingAsserts: 7 },
  ] };
  const parse = (report, code) => logicResults(root, [files[0]], { testResults: [row], ...report }, code);
  const passed = parse({ success: true, numFailedTests: 0 }, 0);
  assert.equal(exitFor(passed), 0);
  assert.equal(passed[0].testCases, 2);
  assert.equal(passed[0].countUnit, 'test-cases');
  row.status = 'failed';
  row.assertionResults.push({ status: 'failed' });
  const failed = parse({ success: false, numFailedTests: 1 }, 1);
  assert.equal(exitFor(failed), 1);
  assert.equal(failed[0].testCases, 3);
  assert.deepEqual(failed[0].actual, { failed: 1, firstTestIndex: 2 });
  assert.equal(exitFor([{ ...failed[0], missingEvidence: 'required evidence unavailable' }]), 2);
  const inconsistent = parse({ success: false, numFailedTests: 2 }, 1);
  assert.equal(exitFor(inconsistent), 2);
  assert.match(inconsistent[0].actual, /test cases/);
  assert.doesNotMatch(inconsistent[0].actual, /assertions/);
});

test('Vitest blocks missing, empty or unfinished test case results', async t => {
  const root = await checkout(t);
  const row = { name: join(root, files[0]), status: 'passed', assertionResults: [{ status: 'passed' }] };
  for (const result of [{}, { success: true, testResults: [row] }, { success: true, testResults: [row,
    { ...row, name: join(root, files[1]), assertionResults: [{ status: 'skipped' }] }] }]) {
    assert.equal(exitFor(logicResults(root, files, result, 0)), 2);
  }
  for (const assertionResults of [undefined, [], [null], [{ status: 'pending' }]]) {
    const checks = logicResults(root, [files[0]], { success: true, testResults: [{ ...row, assertionResults }] }, 0);
    assert.equal(exitFor(checks), 2);
    assert.equal(checks[0].testCases, 0);
  }
});

test('installed Vitest reporter returns completed test cases in each requested file', async () => {
  const checks = await runLogic(process.cwd(), files);
  assert.equal(exitFor(checks), 0, JSON.stringify(checks));
  assert.deepEqual(checks.map(c => c.id), files);
  assert.ok(checks.every(c => c.testCases > 0));
});

test('measurement success or interruption cannot displace the last failed recipe', async t => {
  const root = await checkout(t);
  const prior = await verify(root, recipe, { ...adapters, evaluate: async (_, r, id) => ({ ...success(id, r.target), status: 'fail' }) });
  const file = join(root, prior.artifact);
  const saved = await readFile(file, 'utf8');
  await withRun(root, async () => ({ samples: 1 }), 'measure');
  await assert.rejects(withRun(root, async () => { throw new Error('interrupted'); }, 'measure'));
  assert.deepEqual(await loadRecipe(root), recipe);
  assert.equal((await loadRecord(root)).runId, prior.runId);
  assert.equal(await readFile(file, 'utf8'), saved);
});

test('a partial batch, duplicate route or one bad pair cannot qualify', () => {
  const samples = Array.from({ length: 20 }, (_, i) => i + 1);
  assert.deepEqual(summarize(samples), { n: 20, median: 10.5, p95: 19 });
  const pairs = samples.map(() => ({ checks: [...files.map(id => success(id, 'logic')), success(BACK, 'browser-fixture'), success(CLOSE, 'browser-fixture')] }));
  assert.ok(qualifies(pairs));
  assert.ok(!qualifies(pairs.slice(1)));
  pairs[0].checks[2].id = CLOSE;
  assert.ok(!qualifies(pairs));
  pairs[0].checks[2].id = BACK;
  pairs[0].checks[3].status = 'fail';
  assert.ok(!qualifies(pairs));
});

function timedBatch(tags = false) {
  return Array.from({ length: 20 }, () => ({
    totalMs: 15, contextMs: 0, logicMs: tags ? 0 : 2, browserMs: 14, checkBytes: 500,
    checks: [...(tags ? [] : files.map(id => success(id, 'logic'))),
      ...(tags ? [TAGS] : [BACK, CLOSE]).map(id => ({ ...success(id, 'browser-fixture'),
        timings: { resetMs: 1, actionMs: 2, observeMs: 3, shotMs: 0 } }))],
  }));
}

test('measurement qualification requires every finite repetition and journey sample', () => {
  for (const tags of [false, true]) {
    const pairs = timedBatch(tags);
    const assess = () => assessBatch(pairs, tags ? 'worlds.tags' : 'worlds.drawer');
    const good = assess();
    assert.equal(good.qualified, true);
    assert.equal(good.exitCode, 0);
    assert.equal(good.metrics.totalMs.n, 20);
    assert.equal(good.metrics.caseMs.n, tags ? 20 : 40);
    const pair = pairs.at(-1), journey = pair.checks.at(-1);
    for (const [target, keys] of [[pair, ['totalMs', 'contextMs', 'logicMs', 'browserMs', 'checkBytes']],
      [journey, ['durationMs']], [journey.timings, ['resetMs', 'actionMs', 'observeMs', 'shotMs']]]) {
      for (const key of keys) {
        const original = target[key];
        for (const value of [undefined, NaN, Infinity, -Infinity, null]) {
          target[key] = value;
          const result = assess();
          assert.equal(result.qualified, false, `${key}: ${value}`);
          assert.equal(result.exitCode, 2);
        }
        target[key] = original;
      }
    }
    delete journey.timings;
    assert.equal(assess().qualified, false);
  }
});

test('measurement keeps behavioral failures distinct from evidence blockers', () => {
  const pairs = timedBatch();
  const journey = pairs[0].checks.at(-1);
  journey.status = 'fail';
  delete journey.timings;
  assert.equal(assessBatch(pairs).exitCode, 1);
  journey.missingEvidence = 'required screenshot unavailable';
  assert.equal(assessBatch(pairs).exitCode, 2);
  assert.equal(assessBatch(pairs).qualified, false);
  assert.equal(assessBatch(timedBatch(), 'worlds.drawer', 'source changed').exitCode, 2);
});

test('measurement writes once and never overwrites an existing report', async t => {
  const root = await checkout(t);
  let file;
  const summary = { qualified: false, stopped: 'runtime unavailable' };
  const result = await withMeasurement(root, ({ dir }) => {
    file = join(dir, 'measurement.json');
    return { exitCode: 2, summary, pairs: [] };
  });
  assert.deepEqual(result, { exitCode: 2, summary });
  assert.deepEqual(JSON.parse(await readFile(file)), { summary, pairs: [] });
  await assert.rejects(withMeasurement(root, async ({ dir }) => {
    file = join(dir, 'measurement.json');
    await writeFile(file, 'existing');
    return { exitCode: 2, summary, pairs: [] };
  }), { code: 'EEXIST' });
  assert.equal(await readFile(file, 'utf8'), 'existing');
});

test('measurement rejects a replaced run directory before writing the report', async t => {
  const root = await checkout(t);
  let file;
  await assert.rejects(withMeasurement(root, async ({ dir }) => {
    file = join(dir, 'measurement.json');
    await rename(dir, join(root, 'original'));
    await mkdir(join(dir, 'warmup'), { recursive: true });
    return { exitCode: 0, summary: { qualified: true } };
  }), /Unsafe or replaced/);
  await assert.rejects(readFile(file), { code: 'ENOENT' });
});

test('a failed extra suite cannot be masked by the two requested passes', () => {
  const row = name => ({ name: join(process.cwd(), name), status: 'passed', assertionResults: [{ status: 'passed' }] });
  const report = { success: false, numFailedTests: 1, testResults: [...files.map(row), { ...row('extra.test.ts'), status: 'failed' }] };
  assert.equal(exitFor(logicResults(process.cwd(), files, report, 1)), 2);
  assert.equal(exitFor(logicResults(process.cwd(), files, { ...report, testResults: files.map(row) }, 1)), 2);
});

test('a temporary edit during logic invalidates the run even if the bytes are restored', async t => {
  const root = await checkout(t);
  const file = join(root, files[0]);
  const result = await verify(root, recipe, { ...adapters, policy: 'serial', logic: async (...args) => {
    await writeFile(file, 'edited');
    await writeFile(file, 'baseline');
    return adapters.logic(...args);
  } });
  assert.equal(exitFor(result.checks), 2);
  assert.ok(result.checks.some(c => c.status === 'stale'));
  assert.ok(!result.checks.some(c => c.id === BACK));
});

test('overlap starts before logic resolves and a failed lane does not drop its sibling', async t => {
  const root = await checkout(t);
  const started = Promise.withResolvers();
  const result = await verify(root, recipe, { ...adapters, policy: 'overlap',
    logic: async () => {
      await bounded(started.promise, 1500);
      return files.map(id => ({ ...success(id, 'logic'), status: 'fail' }));
    },
    evaluate: async (_, r, id) => {
      started.resolve();
      if (id === BACK) throw new Error('unavailable');
      return success(id, r.target);
    },
  });
  assert.deepEqual(result.checks.map(c => c.status), ['fail', 'fail', 'blocked', 'pass']);
  assert.equal(exitFor(result.checks), 2);
});

test('reverse completion preserves selection order and drains both pages', async t => {
  const root = await checkout(t);
  const second = Promise.withResolvers();
  let open = 0, maxPages = 0;
  const result = await verify(root, recipe, { ...adapters, policy: 'pair', evaluate: async (_, r, id) => {
    maxPages = Math.max(maxPages, ++open);
    try {
      if (id === BACK) await bounded(second.promise, 1500);
      else second.resolve();
      return success(id, r.target);
    } finally { open--; }
  } });
  assert.equal(open, 0);
  assert.equal(maxPages, 2);
  assert.deepEqual(result.checks.map(c => c.id), [...files, BACK, CLOSE]);
  assert.deepEqual(result.order.finished, [CLOSE, BACK]);
});

test('stale stops scheduling and drains owned work even after an undo', async t => {
  const root = await checkout(t);
  for (const policy of ['overlap', 'pair']) {
    const entered = Promise.withResolvers(), edited = Promise.withResolvers();
    const calls = [];
    const result = await verify(root, recipe, { ...adapters, policy,
      logic: async (...args) => {
        await bounded(entered.promise, 1500);
        const file = join(root, files[0]);
        await writeFile(file, 'temporary');
        await writeFile(file, 'baseline');
        edited.resolve();
        return adapters.logic(...args);
      },
      evaluate: async (_, r, id) => {
        entered.resolve();
        await bounded(edited.promise, 1500);
        calls.push(id);
        return success(id, r.target);
      },
    });
    assert.ok(result.checks.some(c => c.status === 'stale'));
    assert.equal(calls.length, policy === 'overlap' ? 1 : 2);
  }
});

test('one case never starts Vitest, malformed suite selections block', async t => {
  const root = await checkout(t);
  let calls = 0;
  const logic = async () => { calls++; return [files[0], ...files].map(id => success(id, 'logic')); };
  await verify(root, makeRecipe(BACK), { ...adapters, logic });
  assert.equal(calls, 0);
  assert.equal(exitFor((await verify(root, recipe, { ...adapters, logic })).checks), 2);
});

test('child environments omit all bridge variables including Windows case variants', async () => {
  const { childEnv } = await import('../workspace.mjs');
  const env = childEnv({ Path: 'keep', VITE_DEV_BRIDGE_TOKEN: 'PRIVATE_SENTINEL', vrccm_dev_bridge_token: 'PRIVATE_SENTINEL', VITE_DEV_BRIDGE_URL: 'PRIVATE_SENTINEL' });
  assert.deepEqual(env, { Path: 'keep' });
});

test('CLI errors are one JSON object with a nonzero exit, never shell commands', () => {
  for (const args of [['verify', 'changed'], ['verify', BACK, '--native'], ['verify'], ['rerun', '../escape']]) {
    const child = spawnSync(process.execPath, ['scripts/agent.mjs', ...args, '--json'], { encoding: 'utf8', timeout: 8000, windowsHide: true });
    assert.equal(child.status, 2);
    assert.ok(JSON.parse(child.stdout).error);
  }
});
