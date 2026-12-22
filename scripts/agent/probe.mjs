import { open, realpath } from 'node:fs/promises';
import { relative, resolve } from 'node:path';
import { bounded } from './deadline.mjs';
import { scenarios, UsageError } from './registry.mjs';
import { fingerprint, withRun } from './workspace.mjs';
import { evaluateCase } from './report.mjs';

const limit = 4096;
const invalid = () => new UsageError('Expected a valid checkpoint and region via @scripts/agent/examples/*.json, @artifacts/agent/inputs/*.json or stdin - (4 KiB max)');

async function readFileInput(root, source) {
  const file = source.slice(1).replaceAll('\\', '/');
  if (!source.startsWith('@') || !/^(scripts\/agent\/examples|artifacts\/agent\/inputs)\/[\w .-]+\.json$/.test(file)) throw invalid();
  const expected = resolve(await realpath(root), file);
  if (await realpath(expected) !== expected) throw invalid();
  const handle = await open(expected, 'r');
  try {
    const info = await handle.stat();
    if (!info.isFile() || info.size > limit || info.nlink !== 1) throw invalid();
    const bytes = Buffer.alloc(limit + 1);
    const { bytesRead } = await handle.read(bytes, 0, bytes.length, 0);
    if (bytesRead !== info.size) throw invalid();
    return bytes.subarray(0, bytesRead);
  } finally { await handle.close(); }
}

async function readStdin(input) {
  const chunks = [];
  let size = 0;
  for await (const chunk of input) {
    const bytes = Buffer.from(chunk);
    size += bytes.length;
    if (size > limit) throw invalid();
    chunks.push(bytes);
  }
  return Buffer.concat(chunks);
}

export async function readRequest(root, id, source, input = process.stdin) {
  const scenario = scenarios.get(id);
  if (!scenario || !source) throw invalid();
  try {
    const bytes = await bounded(source === '-' ? readStdin(input) : readFileInput(root, source), 2000);
    const data = JSON.parse(new TextDecoder('utf-8', { fatal:true }).decode(bytes));
    if (Object.keys(data).sort().join() !== 'target,through' || typeof data.through !== 'string' ||
        !Object.hasOwn(scenario.targets, data.through) || data.target !== scenario.targets[data.through]) throw invalid();
    return data;
  } catch {
    if (source === '-') input.destroy();
    throw invalid();
  }
}

async function snapshot({ page, ledger }, observation, crop) {
  const controls = await page.locator('.view:not([hidden])').evaluate(view => {
    const controls = [];
    for (const el of view.querySelectorAll('button,select,input')) {
      if (controls.length === 12) break;
      const r = el.getBoundingClientRect();
      if (!r.width || !r.height || !el.checkVisibility({ opacityProperty:true, visibilityProperty:true }) ||
          !el.contains(document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2))) continue;
      const label = el.getAttribute('aria-label') ?? el.textContent.trim();
      const name = ['Gallery','List','Library','Clear','Sort','Sort direction','Close','Details','Pin','Unpin'].includes(label)
        ? label : /^photos\/(P\d{3})\.png$/.exec(el.dataset.picturePath)?.[1] ??
          /^(All|Film|Quiet)$/.exec(el.querySelector('.tag-label')?.textContent)?.[1];
      if (name) controls.push({ name, role: el.localName, pressed: el.hasAttribute('aria-pressed') ? el.ariaPressed === 'true' : undefined,
        bounds: [r.x, r.y, r.width, r.height].map(Math.round) });
    }
    return controls;
  });
  return { snapshot: { viewer: false, ...observation }, controls, bounds: crop.clip,
    pending: [...ledger.pending.values()].slice(-12).map(e => e.cmd), errors: [...ledger.violations] };
}

export async function probe(root, recipe, request) {
  if (recipe.backend === 'rust') throw new UsageError('Rust verification does not support probe');
  const { withBrowser } = await import('./browser.mjs');
  return withRun(root, async ({ dir, signal, changed }) => {
    const initial = await fingerprint(root);
    const id = recipe.selectionId;
    const check = await withBrowser(root, runtime => evaluateCase(runtime, recipe, id, dir, { ...request, snapshot }), signal);
    if (changed() || await fingerprint(root) !== initial) throw new UsageError('Source changed during inspection');
    const paths = check.evidence.map(file => relative(root, file).replaceAll('\\', '/'));
    const result = { kind:'observation', id, through:request.through, target:request.target, status:check.status,
      snapshot:check.snapshot, controls:check.controls, bounds:check.bounds, pending:check.pending, errors:check.errors,
      step:check.step, expected:check.expected, actual:check.actual, reason:check.reason, trace:paths.at(-1),
      crop:paths.find(p => p.endsWith('-crop.png')), viewport:paths.find(p => p.endsWith('-viewport.png')) };
    if (check.missingEvidence || check.reason === 'ambiguous target') result.status = 'blocked';
    if (Buffer.byteLength(JSON.stringify(result)) > limit - 1) throw new UsageError('Observation exceeds 4 KiB');
    return result;
  }, 'probe');
}
