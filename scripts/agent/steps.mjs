import { bounded } from './deadline.mjs';

export class JourneyFailure extends Error {
  constructor(details) {
    super(`${details.step}: ${details.reason} ${JSON.stringify(details.actual)}`);
    Object.assign(this, details);
  }
}

export function match(ok) {
  return { state: ok ? 'pass' : 'wait' };
}

export function createSteps({ page, ledger, resetMs = 0 }, checkpoint = () => {}, now = () => performance.now()) {
  const start = now();
  const timings = { resetMs, actionMs: 0, observeMs: 0 };
  let assertions = 0, lastGood = null;
  const pending = () => [...ledger.pending.values()].slice(-12).map(e => e.cmd);

  async function step({ name, action, read, decide, expected }) {
    ledger.active = name;
    const began = now();
    const remaining = () => 5000 - (now() - began);
    const since = action ? ledger.events.at(-1)?.seq ?? 0 : 0;
    let last, stable = 0, readySince;
    const fail = reason => new JourneyFailure({ step: name, reason, lastGood, expected, assertions: assertions + 1,
      stepMs: Math.round(now() - began), timeToFailureMs: Math.round(now() - start + resetMs),
      actual: { ...last, violations: [...ledger.violations], pending: pending(), sequence: ledger.events.at(-1)?.seq ?? 0 } });
    try {
      if (action) await bounded(action(), remaining());
      const observing = now();
      timings.actionMs += observing - began;
      while (remaining() > 0) {
        const next = await bounded(Promise.resolve(read(page)), remaining());
        const unchanged = JSON.stringify(next) === JSON.stringify(last);
        last = next;
        if (ledger.violations.length) throw fail('fixture violation');
        const active = pending();
        if (!next.settled || active.length) {
          stable = 0;
          readySince = undefined;
        } else {
          stable = unchanged ? stable + 1 : 1;
          if (stable === 1) readySince = now();
        }
        const decision = decide(next, { stable, readyMs: readySince == null ? 0 : now() - readySince,
          pending: active, events: ledger.events, since });
        if (stable >= 3 && decision.state === 'fail') throw fail(decision.reason);
        if (stable >= 3 && decision.state === 'pass') {
          timings.observeMs += now() - observing;
          break;
        }
        await bounded(page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve()))), remaining());
      }
    } catch (error) {
      if (error instanceof JourneyFailure) throw error;
      const ambiguous = error.message?.includes('strict mode violation');
      if (error.name !== 'TimeoutError' && !ambiguous) throw error;
      last ??= await bounded(Promise.resolve(read(page)), 250).catch(() => ({}));
      throw fail(ambiguous ? 'ambiguous target' : ledger.violations.length ? 'fixture violation' : 'deadline');
    }
    if (remaining() <= 0) throw fail('deadline');
    assertions++;
    lastGood = name;
    await checkpoint(name, last);
    return last;
  }
  function finish(id) {
    return { id, layer: 'browser-fixture', status: 'pass', assertions, durationMs: now() - start + resetMs, timings, evidence: [] };
  }
  return { step, finish };
}
