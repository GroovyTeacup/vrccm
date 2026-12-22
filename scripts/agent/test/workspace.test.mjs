import test from 'node:test';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { cp, link, mkdir, mkdtemp, readFile, readdir, realpath, rename, rm, symlink, utimes, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, relative } from 'node:path';
import { BACK, makeRecipe, UsageError } from '../registry.mjs';
import { capture, evaluateCase } from '../report.mjs';
import { verify } from '../run.mjs';
import { loadRecord, withRun } from '../workspace.mjs';

const recipe = makeRecipe(BACK);
const check = { id: BACK, layer: recipe.target, status: 'pass', assertions: 1, evidence: [] };
const result = (checks = [check]) => ({ schemaVersion: 1, recipe, checks });
const publish = (root, checks) => withRun(root, () => result(checks));
const missing = file => assert.rejects(readFile(file), { code: 'ENOENT' });

async function scratch(t) {
  const box = await mkdtemp(join(await realpath(tmpdir()), 'vrccm-workspace-'));
  t.after(() => rm(box, { recursive: true, force: true }));
  const root = join(box, 'checkout'), outside = join(box, 'other');
  for (const dir of [outside, join(root, 'src'), join(root, 'scripts')]) await mkdir(dir, { recursive: true });
  const home = join(root, 'artifacts', 'agent');
  return { root, outside, home, runs: join(home, 'runs'), last: join(home, 'last.json') };
}

for (const [kind, path] of [['verify', 'artifacts'], ['verify', 'artifacts/agent'], ['verify', 'artifacts/agent/runs'],
  ['probe', 'artifacts/agent/probes'], ['measure', 'artifacts/agent/measurements']]) {
  test(`${kind} refuses a redirected ${path} before entering the run`, async t => {
    const { root, outside, home } = await scratch(t);
    const alias = join(root, path);
    await mkdir(dirname(alias), { recursive: true });
    await symlink(outside, alias, 'junction');
    let entered = false;
    await assert.rejects(withRun(root, () => { entered = true; return result(); }, kind));
    assert.equal(entered, false);
    assert.deepEqual(await readdir(outside), []);
    await missing(join(home, 'active'));
  });
}

test('a redirected checkout ancestor cannot become the trusted root', async t => {
  const { root, outside } = await scratch(t);
  const alias = join(outside, 'link');
  await symlink(dirname(root), alias, 'junction');
  await assert.rejects(publish(join(alias, 'checkout')));
  assert.deepEqual((await readdir(root)).sort(), ['scripts', 'src']);
});

for (const replacement of ['junction', 'directory', 'lock', 'result', 'temp']) {
  test(`publication rechecks ownership after work: replaced ${replacement}`, async t => {
    const { root, outside, home, last } = await scratch(t);
    const prior = await publish(root);
    const lock = join(home, 'active'), sentinel = join(outside, 'keep');
    await writeFile(sentinel, 'untouched');
    let target;
    await assert.rejects(withRun(root, async ({ dir, runId }) => {
      if (replacement === 'lock') {
        await rename(lock, join(outside, 'original'));
        await writeFile(lock, runId);
      } else if (replacement === 'junction' || replacement === 'directory') {
        await rename(dir, join(outside, 'original'));
        if (replacement === 'junction') await symlink(outside, dir, 'junction');
        else await mkdir(dir);
        target = join(dir, 'result.json');
      } else {
        target = replacement === 'result' ? join(dir, 'result.json') : join(home, `${runId}.tmp`);
        await link(sentinel, target);
      }
      return result();
    }));
    assert.deepEqual(JSON.parse(await readFile(last)), { runId: prior.runId });
    assert.equal(await readFile(sentinel, 'utf8'), 'untouched');
    if (replacement === 'lock') assert.equal(await readFile(lock, 'utf8'), await readFile(join(outside, 'original'), 'utf8'));
    else await missing(lock);
    if (replacement === 'junction' || replacement === 'directory') await missing(target);
  });
}

test('a replaced replay pointer is not overwritten by an in-flight verification', async t => {
  const { root, last, outside } = await scratch(t);
  await publish(root);
  const other = JSON.stringify({ runId: randomUUID() });
  await assert.rejects(withRun(root, async () => {
    await rename(last, join(outside, 'prior'));
    await writeFile(last, other);
    return result();
  }));
  assert.equal(await readFile(last, 'utf8'), other);
});

test('losing the agent directory never releases a redirected active lock', async t => {
  const { root, home, outside } = await scratch(t);
  let owner;
  await assert.rejects(withRun(root, async ({ runId }) => {
    owner = runId;
    await rename(home, join(outside, 'original'));
    await symlink(outside, home, 'junction');
    await writeFile(join(outside, 'active'), owner);
    return result();
  }));
  assert.equal(await readFile(join(outside, 'active'), 'utf8'), owner);
  await missing(join(outside, 'last.json'));
});

test('only demonstrated scripted results advance last; explicit diagnostics survive retention', async t => {
  const { root, last, runs } = await scratch(t);
  const first = await publish(root, [{ ...check, status: 'blocked' }]);
  await missing(last);
  assert.deepEqual((await loadRecord(root, first.runId)).checks, first.checks);
  await publish(root);
  const prior = await publish(root, [{ ...check, status: 'fail' }]);
  await utimes(join(root, prior.artifact), 1, 1);
  const original = await readFile(last);
  const variants = [[], [{ ...check, assertions: 0 }], [{ ...check, missingEvidence: 'no crop' }],
    [{ ...check, status: 'fail' }, { ...check, status: 'blocked' }], [{ ...check, status: 'stale' }]];
  for (let i = 0; i < 22; i++) {
    const checks = variants[i % variants.length];
    const diagnostic = await publish(root, checks);
    assert.deepEqual((await loadRecord(root, diagnostic.runId)).checks, checks);
    assert.deepEqual(await readFile(last), original);
  }
  assert.equal((await loadRecord(root)).runId, prior.runId);
  assert.equal((await readdir(runs)).length, 20);
});

test('publication refuses incompatible verification metadata before updating last', async t => {
  const { root, last } = await scratch(t);
  for (const patch of [{ recipe: { ...recipe, seed: 99 } }, { schemaVersion: 2 }, { runId: randomUUID() },
    { artifact: 'elsewhere' }, { replay: 'unexpected' }]) {
    await assert.rejects(withRun(root, () => ({ ...result(), ...patch })));
    await missing(last);
  }
});

for (const component of ['artifacts', 'artifacts/agent', 'artifacts/agent/runs', 'run']) {
  test(`replay rejects redirected ${component} even with a complete record`, async t => {
    const { root, runs, outside } = await scratch(t);
    const { runId } = await publish(root);
    const old = component === 'run' ? join(runs, runId) : join(root, component);
    const moved = join(outside, 'saved');
    await rename(old, moved);
    await symlink(moved, old, 'junction');
    await assert.rejects(loadRecord(root, runId), UsageError);
    await assert.rejects(loadRecord(root), UsageError);
  });
}

test('a copied run does not acquire the original directory ownership', async t => {
  const { root, runs, outside } = await scratch(t);
  const { runId } = await publish(root);
  const dir = join(runs, runId), moved = join(outside, runId);
  await rename(dir, moved);
  await cp(moved, dir, { recursive: true });
  await assert.rejects(loadRecord(root), UsageError);
});

test('renaming a run and editing its IDs does not transfer ownership', async t => {
  const { root, runs } = await scratch(t);
  const prior = await publish(root), id = randomUUID();
  await rename(join(runs, prior.runId), join(runs, id));
  const artifact = `artifacts/agent/runs/${id}/result.json`;
  await writeFile(join(root, artifact), JSON.stringify({ ...prior, runId: id, artifact }));
  await assert.rejects(loadRecord(root, id), UsageError);
});

test('full legacy records still replay but cannot authorize deletion', async t => {
  const { root, last, runs } = await scratch(t);
  const runId = randomUUID(), artifact = `artifacts/agent/runs/${runId}/result.json`;
  const legacy = { ...result(), runId, artifact, fingerprint: '0'.repeat(64), replay: `node scripts/agent.mjs rerun ${runId}` };
  await mkdir(dirname(join(root, artifact)), { recursive: true });
  await writeFile(join(root, artifact), JSON.stringify(legacy));
  await writeFile(last, JSON.stringify({ runId }));
  assert.deepEqual(await loadRecord(root), legacy);
  for (let i = 0; i < 20; i++) await publish(root);
  assert.ok((await readdir(runs)).includes(runId));
});

test('interrupted work stays diagnostic, never a replayable pass', async t => {
  const { root } = await scratch(t);
  const prior = await publish(root);
  const signal = new AbortController();
  const run = await withRun(root, () => {
    setImmediate(() => signal.abort());
    return result();
  }, 'verify', signal.signal);
  assert.equal((await loadRecord(root)).runId, prior.runId);
  assert.equal((await loadRecord(root, run.runId)).checks.at(-1).status, 'stale');
});

test('publication and replay reject evidence outside the selected case or through a replaced folder', async t => {
  const { root, outside, last, runs } = await scratch(t);
  await assert.rejects(publish(root, [{ ...check, evidence: ['../other/steps.json'] }]));
  await missing(last);
  const prior = await withRun(root, async ({ dir, runId }) => {
    await mkdir(join(dir, BACK));
    await writeFile(join(dir, BACK, 'steps.json'), '{}');
    return result([{ ...check, evidence: [`artifacts/agent/runs/${runId}/${BACK}/steps.json`] }]);
  });
  const folder = join(runs, prior.runId, BACK);
  await rename(folder, join(outside, BACK));
  await symlink(join(outside, BACK), folder, 'junction');
  await assert.rejects(loadRecord(root), UsageError);
});

test('replay rejects ambiguous pointers and mismatched artifact metadata', async t => {
  const { root, last } = await scratch(t);
  const prior = await publish(root);
  await writeFile(last, JSON.stringify({ runId: prior.runId, other: 'unexpected' }));
  await assert.rejects(loadRecord(root), UsageError);
  await writeFile(join(root, prior.artifact), JSON.stringify({ ...prior, artifact: 'other/result.json' }));
  await assert.rejects(loadRecord(root, prior.runId), UsageError);
});

for (const name of ['last.json', 'result.json']) {
  test(`replay never follows multiply linked ${name}`, async t => {
    const { root, last, outside } = await scratch(t);
    const prior = await publish(root);
    await link(name === 'last.json' ? last : join(root, prior.artifact), join(outside, 'link'));
    await assert.rejects(loadRecord(root), UsageError);
    if (name === 'last.json') {
      assert.equal((await loadRecord(root, prior.runId)).runId, prior.runId);
      await assert.rejects(publish(root));
    }
  });
}

test('pruning skips lookalikes, unrecognized contents, links and corrupt records, but removes old owned evidence', async t => {
  const { root, runs, outside } = await scratch(t);
  const kept = [];
  const sentinel = join(outside, 'keep');
  await writeFile(sentinel, 'untouched');
  for (const kind of ['lookalike', 'unknown', 'nested', 'hardlink', 'corrupt', 'unclaimed']) {
    const record = await publish(root);
    const dir = join(runs, record.runId), file = join(root, record.artifact);
    kept.push(record.runId);
    if (kind === 'lookalike') {
      await rm(dir, { recursive: true });
      await mkdir(dir);
      await writeFile(file, JSON.stringify({ schemaVersion: 1, runId: record.runId, artifact: record.artifact }));
    } else if (kind === 'unknown') await writeFile(join(dir, 'unrelated'), 'preserve');
    else if (kind === 'nested') await symlink(outside, join(dir, BACK), 'junction');
    else if (kind === 'unclaimed') {
      await mkdir(join(dir, BACK));
      await writeFile(join(dir, BACK, 'steps.json'), 'not written by this run');
    } else if (kind === 'hardlink') await link(file, join(outside, 'result'));
    else await writeFile(file, JSON.stringify({ ...record, recipe: { ...recipe, seed: 9 } }));
    await utimes(file, 1, 1);
  }
  const old = await withRun(root, async ({ dir, runId }) => {
    await mkdir(join(dir, BACK));
    await writeFile(join(dir, BACK, 'steps.json'), '{}');
    return result([{ ...check, evidence: [`artifacts/agent/runs/${runId}/${BACK}/steps.json`] }]);
  });
  await utimes(join(root, old.artifact), 2, 2);
  for (let i = 0; i < 20; i++) await publish(root);
  const names = await readdir(runs);
  for (const id of kept) assert.ok(names.includes(id), `unrecognized directory removed: ${id}`);
  assert.equal(names.includes(old.runId), false);
  assert.equal(names.length, kept.length + 20);
  assert.equal(await readFile(sentinel, 'utf8'), 'untouched');
});

const page = {
  locator() { return this; },
  async evaluateAll() { return { x: 0, y: 0, width: 10, height: 10 }; },
  async screenshot({ path }) {
    const bytes = Buffer.from('synthetic');
    if (path) await writeFile(path, bytes);
    return bytes;
  },
};
const failure = { withPage: (_, __, { onFailure }) => onFailure({ page,
  ledger: { events: [], pending: new Map(), violations: [], active: 'drawer' } }, new Error('unavailable')) };

test('case creation and failure evidence cannot traverse redirected intermediate directories', async t => {
  const { root, outside } = await scratch(t);
  const alias = join(root, 'alias');
  await symlink(outside, alias, 'junction');
  await assert.rejects(evaluateCase(failure, recipe, BACK, join(alias, 'pair-1')));
  assert.deepEqual(await readdir(outside), []);
  await symlink(outside, join(root, BACK), 'junction');
  await assert.rejects(evaluateCase(failure, recipe, BACK, root));
  assert.deepEqual(await readdir(outside), []);
});

test('a screenshot cannot redirect a pending crop write or overwrite another file', async t => {
  const { root, outside } = await scratch(t);
  const folder = join(root, 'case');
  await mkdir(folder);
  const crop = join(folder, 'drawer-crop.png');
  await writeFile(crop, 'preserve');
  await assert.rejects(capture(page, folder, 'drawer', 'drawer'));
  assert.equal(await readFile(crop, 'utf8'), 'preserve');
  await assert.rejects(capture({ ...page, async screenshot(options) {
    await rename(folder, join(root, 'old'));
    await symlink(outside, folder, 'junction');
    return page.screenshot(options);
  } }, folder, 'drawer', 'drawer'));
  assert.deepEqual(await readdir(outside), []);
});

test('publication cannot adopt a substituted screenshot after the case completes', async t => {
  const { root, last, outside } = await scratch(t);
  await assert.rejects(withRun(root, async ({ dir }) => {
    const report = await evaluateCase(failure, recipe, BACK, dir);
    const path = report.evidence[0];
    await rename(path, join(outside, 'original'));
    await writeFile(path, 'not the captured viewport');
    report.evidence = report.evidence.map(file => relative(root, file).replaceAll('\\', '/'));
    return result([report]);
  }));
  await missing(last);
});

test('verify publishes actual report evidence and a later blocked page leaves it replayable', async t => {
  const { root } = await scratch(t);
  await mkdir(join(root, 'scripts/agent'));
  for (const file of ['scripts/agent.mjs', 'index.html', 'package.json', 'package-lock.json', 'tsconfig.json',
    'vite.config.ts', 'vitest.config.ts']) await writeFile(join(root, file), 'synthetic');
  const browser = violations => (_, use) => use({ version: 'synthetic',
    withPage: (_, __, { onFailure }) => onFailure({ page,
      ledger: { events: [], pending: new Map(), violations, active: 'drawer' } }, new Error('fixture')) });
  const failed = await verify(root, recipe, { browser: browser(['fixture mismatch']) });
  assert.equal(failed.checks[0].status, 'fail');
  assert.equal(failed.checks[0].evidence.length, 3);
  const blocked = await verify(root, recipe, { browser: browser([]) });
  assert.equal((await loadRecord(root, blocked.runId)).checks[0].status, 'blocked');
  assert.deepEqual(await loadRecord(root), JSON.parse(JSON.stringify(failed)));
});

test('ordinary nested measurement evidence still records the viewport, crop and trace', async t => {
  const { root } = await scratch(t);
  await withRun(root, async ({ dir }) => {
    const { evidence } = await evaluateCase(failure, recipe, BACK, join(dir, 'pair-1'));
    assert.deepEqual(evidence, ['drawer-viewport.png', 'drawer-crop.png', 'steps.json'].map(name => join(dir, 'pair-1', BACK, name)));
    assert.equal(await readFile(evidence[0], 'utf8'), 'synthetic');
    assert.equal(JSON.parse(await readFile(evidence[2])).failedStep, 'drawer');
  }, 'measure');
});
