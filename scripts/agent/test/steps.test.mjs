import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { decideReturn, RESTORE_MS } from '../scenarios/world-picture.mjs';
import { createSteps } from '../steps.mjs';

test('a timed-out resource is cancelled and drained before control returns', async () => {
  const { withDeadline } = await import('../deadline.mjs');
  let drained = false;
  await assert.rejects(withDeadline(20, undefined, async signal => {
    await new Promise(resolve => signal.addEventListener('abort', resolve, { once:true }));
    await new Promise(resolve => setImmediate(resolve));
    drained = true;
  }), { name:'TimeoutError' });
  assert.equal(drained, true);
});

const before = { section: 'worlds', selected: 'W042', drawer: 'W042', topId: 'W039', offset: -175,
  scrollTop: 5980, extent: 8000, width: 974, height: 556, count: 128, filter: '', sort: 'added', inverted: false,
  settled: true, decoded: true };
const wrong = { ...before, topId: 'W001', offset: 10 };
const context = (readyMs, pending = []) => ({ stable: 3, readyMs, pending, events: [] });

test('the early failure threshold covers the current app restoration budget', async () => {
  const source = await readFile('src/components/WorldResults.tsx', 'utf8');
  const budget = Number(/const ANCHOR_BUDGET_MS = (\d+)/.exec(source)?.[1]);
  assert.equal(RESTORE_MS, budget, 'Review early-failure timing against WorldResults');
  assert.equal(decideReturn(before, wrong, context(1499)).state, 'wait');
  assert.equal(decideReturn(before, wrong, context(1501)).state, 'fail');
  assert.equal(decideReturn(before, before, context(1200)).state, 'pass');
  assert.equal(decideReturn(before, wrong, context(1800, ['worlds_search'])).state, 'wait');
  for (const patch of [{ width: 0 }, { extent: 20 }, { settled: false }, { filter: 'nondefault' }, { decoded: false }]) {
    assert.equal(decideReturn(before, { ...wrong, ...patch }, context(2000)).state, 'wait');
  }
});

test('a changed frame or outstanding read resets continuous readiness', async () => {
  const ledger = { events: [], pending: new Map(), violations: [] };
  let time = 0, index = 0;
  const page = { evaluate: async () => { time += 500; } };
  const { step } = createSteps({ ledger, page, resetMs: 0 }, undefined, () => time);
  const seen = [];
  await step({ name: 'sample', expected: {}, read: () => {
    index++;
    if (index === 4) ledger.pending.set(1, { cmd: 'worlds_search' });
    else ledger.pending.clear();
    return { ...wrong, width: index < 7 ? 974 : 971 };
  }, decide: (_, info) => { seen.push(info.readyMs); return { state: index >= 9 ? 'pass' : 'wait' }; } });
  assert.deepEqual(seen, [0, 500, 1000, 0, 0, 500, 0, 500, 1000]);
});
