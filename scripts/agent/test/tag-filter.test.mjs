import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { BACK, makeRecipe } from '../registry.mjs';
import { withBrowser } from '../browser.mjs';
import { evaluateCase } from '../report.mjs';
import { inject } from './faults.mjs';
import { qualifies } from '../measure.mjs';

const id = 'tags.filter';
test('tag batch has its own 20-case gate', () => {
  const runs = Array.from({ length: 20 }, () => ({ checks: [{ id, status:'pass', assertions:8 }] }));
  assert.ok(qualifies(runs, 'worlds.tags'));
  assert.ok(!qualifies(runs));
  assert.ok(!qualifies(runs.slice(1), 'worlds.tags'));
});

test('tag pills, counts and cards change together, even when two results replace two', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-tags-'));
  t.after(() => rm(dir, { recursive:true, force:true }));
  await withBrowser(process.cwd(), async runtime => {
    for (const [i, target] of [id, BACK, id].entries()) {
      const check = await evaluateCase(runtime, makeRecipe(target), target, join(dir, String(i)));
      assert.equal(check.status, 'pass', JSON.stringify(check));
      if (target !== id) continue;
      const { steps } = JSON.parse(await readFile(check.evidence.at(-1), 'utf8'));
      assert.deepEqual(steps.map(s => s.observation.count), [128, 2, 1, 2, 2, 128, 2, 128]);
      assert.deepEqual(steps[2].observation.cards, ['W002']);
      assert.deepEqual(steps[4].observation.pills, ['Quiet']);
      assert.deepEqual(steps[4].observation.cards, ['W002','W003']);
      assert.deepEqual(steps[4].observation.counts, [1,2]);
    }
    for (const fault of ['oldCounts','wrongCards','noControl','hiddenTag']) {
      const check = await evaluateCase(inject(runtime, fault), makeRecipe(id), id, join(dir, fault));
      assert.equal(check.status, fault === 'hiddenTag' ? 'pass' : 'fail', JSON.stringify(check));
      if (fault !== 'hiddenTag') assert.equal(check.step, fault === 'noControl' ? 'intersection' : 'replace');
    }
  });
});
