
import { join } from 'node:path';
import { scenarios, regions } from './registry.mjs';
import { JourneyFailure } from './steps.mjs';
import { evidenceWriter } from './workspace.mjs';

export { exitFor } from './workspace.mjs';

export function format(result, json = false) {
  if (json) return JSON.stringify(result);
  const lines = result.checks.map(c => {
    const missing = c.missingEvidence ? ` (blocked: ${c.missingEvidence})` : '';
    const summary = `${c.status.toUpperCase()} ${c.id} [${c.layer}] ${Math.round(c.durationMs)}ms${missing}`;
    if (c.status === 'pass') return summary;
    const why = c.reason ? `: ${c.reason} after ${c.timeToFailureMs}ms (last good: ${c.lastGood ?? 'none'})` : '';
    return `${summary} ${c.step ?? ''}${why}\n  expected ${JSON.stringify(c.expected)}\n  actual ${JSON.stringify(c.actual)}`;
  });
  if (result.sourceChanged) lines.push('Source changed since original run.');
  if (result.artifact) lines.push(`Evidence: ${result.artifact}`);
  lines.push(`Not checked: ${result.notChecked.join(', ')}`, `Replay: ${result.replay}`);
  return lines.join('\n');
}

async function screenshot(page, dir, step, kind, write, clip) {
  if (!/^[a-z][a-z0-9-]*$/.test(step)) throw new Error('Invalid screenshot step');
  const path = join(dir, `${step}-${kind}.png`);
  // Let Playwright return bytes, not reopen a path after an asynchronous capture.
  const bytes = await page.screenshot({ clip, timeout: 2000 });
  write(path, bytes);
  return path;
}

export async function capture(page, dir, step, target) {
  return cropImage(page, dir, step, target, evidenceWriter(dir));
}

async function cropImage(page, dir, step, target, write) {
  const selector = regions[target];
  const view = page.locator('.view:not([hidden])');

  const box = selector && await view.locator(selector).evaluateAll(nodes => {
    if (nodes.length > 1) return 'ambiguous';
    if (!nodes[0]?.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return null;
    const r = nodes[0].getBoundingClientRect();
    if (!r) return null;
    const x = Math.max(0, Math.floor(r.left)), y = Math.max(0, Math.floor(r.top));
    return { x, y, width: Math.min(innerWidth, Math.ceil(r.right)) - x, height: Math.min(innerHeight, Math.ceil(r.bottom)) - y };
  });
  if (box === 'ambiguous') throw new Error('Ambiguous crop region');
  if (!(box?.width > 0 && box.height > 0)) throw new Error('Crop region unavailable');
  const clip = box;
  const path = await screenshot(page, dir, step, 'crop', write, clip);
  return { path, clip };
}

export async function evaluateCase(runtime, recipe, id, dir, inspect, pageOptions) {
  const started = performance.now();
  const scenario = scenarios.get(id);
  if (!scenario) throw new Error('Unknown case');
  const folder = join(dir, id);
  const write = evidenceWriter(folder, true);
  const { runJourney } = await scenario.load();
  const steps = [], evidence = [];
  let shotMs = 0, missingEvidence;
  async function save(ledger, check, failureSequence) {
    const file = join(folder, 'steps.json');
    if (missingEvidence) check.missingEvidence ??= missingEvidence;
    const record = { steps, events: ledger.events, violations: ledger.violations, missingEvidence: check.missingEvidence,
      pending: [...ledger.pending.values()].slice(-12), failedStep: check.step, ...(failureSequence === undefined ? {} : { failureSequence }), expected: check.expected, actual: check.actual,
      reason: check.reason, timeToFailureMs: check.timeToFailureMs, stepMs: check.stepMs, lastGood: check.lastGood };
    pageOptions?.onTrace?.(record);
    write(file, JSON.stringify(record, null, 2));
    return { ...check, evidence: [...evidence, file], durationMs: Math.round(performance.now() - started),
      timings: { ...check.timings, shotMs } };
  }
  async function onFailure({ page, ledger }, error) {
    const failure = error instanceof JourneyFailure;
    const failureSequence = failure ? error.actual.sequence : ledger.events.at(-1)?.seq;
    // Freeze evidence before asynchronous screenshots can change the ledger.
    if (recipe.backend === 'rust') ledger = structuredClone({ events: ledger.events, violations: ledger.violations,
      pending: ledger.pending, active: ledger.active });
    const boundary = recipe.backend === 'rust' && ledger.violations.some(item => /^(admission|adapter):/.test(item));
    const check = { id, layer: recipe.target, status: !boundary && (failure || ledger.violations.length) ? 'fail' : 'blocked',
      ...(boundary ? { missingEvidence: 'Rust fixture could not serve a required request' } : {}),
      step: failure ? error.step : ledger.active ?? Object.keys(scenario.targets)[0], assertions: failure ? error.assertions : steps.length + 1,
      ...(failure ? { reason: error.reason, lastGood: error.lastGood, stepMs: error.stepMs, timeToFailureMs: error.timeToFailureMs } : {}),
      expected: failure ? error.expected : 'working isolated page',
      actual: failure ? error.actual : { violations: ledger.violations, reason: 'browser action unavailable' } };
    try {
      const path = await screenshot(page, folder, check.step, 'viewport', write);
      evidence.push(path);
      if (check.reason === 'ambiguous target') {
        check.missingEvidence = 'ambiguous crop target';
        return save(ledger, check, failureSequence);
      }
      const crop = await cropImage(page, folder, check.step, scenario.targets[check.step], write);
      evidence.push(crop.path);
      check.clip = crop.clip;
    } catch {
      check.missingEvidence ??= 'screenshot unavailable';
    }
    return save(ledger, check, failureSequence);
  }
  return runtime.withPage(recipe, async session => {
    // A probe ends at a verified checkpoint; it must never execute the next action.
    const reached = Symbol('observed');
    let observed;
    try {
      const check = await runJourney(session, id, async (step, observation) => {
        const entry = { step, observation, sequence: session.ledger.events.at(-1)?.seq ?? 0 };
        steps.push(entry);
        if (inspect?.through === step) {
          const crop = await cropImage(session.page, folder, step, inspect.target, write);
          evidence.push(crop.path);
          entry.clip = crop.clip;
          observed = await inspect.snapshot(session, observation, crop);
          throw reached;
        }
        if (!inspect && recipe.shots && step !== 'gallery') {
          const start = performance.now();
          try {
            const crop = await cropImage(session.page, folder, step, scenario.targets[step], write);
            evidence.push(crop.path);
            entry.clip = crop.clip;
          } catch {
            missingEvidence ??= `required ${step} screenshot unavailable`;
          } finally { shotMs += performance.now() - start; }
        }
      });
      if (inspect) throw new Error('Missing checkpoint');
      if (missingEvidence) Object.assign(check, { status:'blocked', expected:'requested screenshots', actual:missingEvidence });
      return save(session.ledger, check);
    } catch (error) {
      if (error !== reached) throw error;
      return save(session.ledger, { ...observed, status: 'observed' });
    }
  }, { ...pageOptions, onFailure });
}
