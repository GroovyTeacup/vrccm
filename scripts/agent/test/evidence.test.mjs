import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { BACK, CLOSE, makeRecipe } from '../registry.mjs';
import { withBrowser } from '../browser.mjs';
import { evaluateCase, exitFor, format } from '../report.mjs';
import { inject } from './faults.mjs';

test('blocked or empty evidence cannot be promoted to a pass', () => {
  assert.equal(exitFor([]), 2);
  assert.equal(exitFor([{ status: 'pass', assertions: 0 }]), 2);
  assert.equal(exitFor([{ status: 'fail', assertions: 1 }, { status: 'stale', assertions: 1 }]), 2);
  assert.equal(exitFor([{ status: 'pass', assertions: 4 }]), 0);
  assert.equal(exitFor([{ status: 'pass', assertions: 4, missingEvidence:'required screenshot unavailable' }]), 2);
});

test('missing screenshots block without discarding a real behavior failure', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-missing-shot-'));
  t.after(() => rm(dir, { recursive:true, force:true }));
  await withBrowser(process.cwd(), async runtime => {
    const noShots = { withPage: (recipe, fn, options) => runtime.withPage(recipe, session => {
      session.page.screenshot = async () => { throw new Error('PRIVATE_SENTINEL'); };
      return fn(session);
    }, options) };
    const failed = await evaluateCase(inject(noShots, 'wrong'), makeRecipe(BACK), BACK, dir);
    assert.equal(failed.status, 'fail');
    assert.equal(failed.step, 'hero');
    assert.equal(exitFor([failed]), 2);
    const requested = await evaluateCase(noShots, makeRecipe(CLOSE,true), CLOSE, dir);
    assert.ok(requested.missingEvidence);
    assert.equal(exitFor([requested]), 2);
  });
});

test('stale, invisible and ambiguous targets fail at the attempted step', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-regressions-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const results = [];
  await withBrowser(process.cwd(), async runtime => {
    for (const fault of ['stale', 'extra', 'ambiguous', 'invisible']) {
      const id = fault === 'extra' ? CLOSE : BACK;
      const check = await evaluateCase(inject(runtime, fault), makeRecipe(id), id, join(dir, fault));
      results.push([fault, check.status, check.step]);
    }
  });
  assert.deepEqual(results, [['stale', 'fail', 'hero'], ['extra', 'fail', 'close'], ['ambiguous', 'fail', 'drawer'], ['invisible', 'fail', 'return']]);
});

test('a late correction passes, an outstanding response retains its deadline diagnostic', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-wait-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await withBrowser(process.cwd(), async runtime => {
    for (const fault of ['late-correction', 'pending-read']) {
      const check = await evaluateCase(inject(runtime, fault), makeRecipe(BACK), BACK, join(dir, fault));
      if (fault === 'late-correction') assert.equal(check.status, 'pass');
      else {
        assert.equal(check.reason, 'deadline');
        assert.ok(check.actual.pending.includes('tags_list'));
        assert.equal(check.lastGood, 'hero');
      }
    }
  });
});

test('each deliberate defect is detected before context teardown', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-evidence-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await withBrowser(process.cwd(), async runtime => {
    for (const [fault, step, proof] of [
      ['jump', 'return', c => c.actual.topId === 'W001'],
      ['drift', 'return', c => c.actual.topId === c.expected.topId && Math.abs(c.actual.offset - c.expected.offset) === 8],
      ['wrong', 'hero', c => c.actual.original === 'P043'],
      ['broken', 'hero', c => c.actual.fallback && !c.actual.decoded],
      ['ipc', 'gallery', c => c.actual.violations.includes('ipc:unknown')],
      ['stalled', 'drawer', c => c.actual.pending.includes('world_pictures')],
      ['clipped', 'hero', c => c.actual.closeTarget === false && c.actual.decoded],
      ['hidden', 'close', c => !c.actual.pictures.includes('P042')],
    ]) {
      const id = step === 'close' ? CLOSE : BACK;
      const check = await evaluateCase(inject(runtime, fault), makeRecipe(id), id, join(dir, fault));
      assert.equal(exitFor([check]), 1, JSON.stringify(check));
      assert.equal(check.step, step);
      if (fault === 'jump' || fault === 'drift') {
        assert.equal(check.reason, 'restoration mismatch');
        assert.ok(check.stepMs >= 1500 && check.stepMs < 5000);
        assert.ok(check.timeToFailureMs >= check.stepMs);
      }
      if (fault === 'stalled') assert.equal(check.reason, 'deadline');
      assert.ok(check.expected && proof(check), JSON.stringify(check));
      const report = { checks: [check], notChecked: ['headset'], replay: 'rerun' };
      for (const json of [true, false]) assert.doesNotMatch(format(report, json), /PRIVATE_SENTINEL/);
      const steps = await readFile(check.evidence.find(p => p.endsWith('steps.json')), 'utf8');
      assert.doesNotMatch(steps, /PRIVATE_SENTINEL/);
      assert.ok(JSON.parse(steps).events.length > 0);
      for (const suffix of ['viewport.png', 'crop.png']) {
        const png = await readFile(check.evidence.find(p => p.endsWith(suffix)));
        assert.equal(png.subarray(1, 4).toString(), 'PNG');
      }
    }
    const clean = await evaluateCase(runtime, makeRecipe(BACK, true), BACK, join(dir, 'clean'));
    assert.equal(exitFor([clean]), 0);
    assert.ok(clean.evidence.some(p => p.endsWith('return-crop.png')));
  });
});
