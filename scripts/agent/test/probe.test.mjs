import test from 'node:test';
import assert from 'node:assert/strict';
import { cp, mkdtemp, mkdir, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { Readable } from 'node:stream';
import { BACK, makeRecipe } from '../registry.mjs';
import { readRequest, probe } from '../probe.mjs';
import { withBrowser } from '../browser.mjs';
import { withRun } from '../workspace.mjs';

const request = { through: 'drawer', target: 'drawer' };
const input = JSON.stringify(request);
test('bounded probe input accepts only approved roots and case checkpoints', async t => {
  const root = await mkdtemp(join(tmpdir(), 'vrccm-probe-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const dir = join(root, 'artifacts/agent/inputs');
  await mkdir(dir, { recursive: true });
  await writeFile(join(dir, 'a b.json'), input);
  await mkdir(join(root, 'elsewhere'));
  await writeFile(join(root, 'elsewhere', 'valid.json'), input);
  await mkdir(join(root, 'scripts/agent'), { recursive:true });
  await symlink(join(root, 'elsewhere'), join(root, 'scripts/agent/examples'), 'junction');
  await assert.rejects(readRequest(root, BACK, '@scripts/agent/examples/valid.json'));
  assert.deepEqual(await readRequest(root, BACK, '@artifacts/agent/inputs/a b.json'), request);
  assert.deepEqual(await readRequest(root, BACK, '-', Readable.from([input])), request);
  for (const path of ['@../x.json', '@/absolute.json', '@C:/absolute.json', '@artifacts/agent/inputs/../x.json',
    '@artifacts/agent/inputs/linked/valid.json','@elsewhere/valid.json','https://example.invalid']) {
    await assert.rejects(readRequest(root, BACK, path));
  }
  for (const raw of ['{', input.padEnd(4097), 'null', JSON.stringify({ ...request, target:'body' }),
    JSON.stringify({ ...request, through:'close' }), JSON.stringify({ ...request, selector:'body' })]) {
    await assert.rejects(readRequest(root, BACK, '-', Readable.from([raw])));
  }
});

test('a probe captures only its visible checkpoint and leaves replay intact', async t => {
  const scratch = await mkdtemp(join(tmpdir(), 'vrccm-pointer-'));
  t.after(() => rm(scratch, { recursive:true, force:true }));
  for (const path of ['src','scripts','artifacts/agent']) await mkdir(join(scratch, path), { recursive:true });
  const last = join(scratch,'artifacts/agent/last.json');
  await writeFile(last, 'unchanged');
  await withRun(scratch, async () => ({ kind:'observation' }), 'probe');
  assert.equal(await readFile(last,'utf8'), 'unchanged');
  for (const path of ['src', 'scripts/agent', 'scripts/agent.mjs', 'index.html', 'tsconfig.json', 'vite.config.ts',
    'vitest.config.ts', 'package.json', 'package-lock.json']) await cp(path, join(scratch, path), { recursive: true });
  await symlink(join(process.cwd(), 'node_modules'), join(scratch, 'node_modules'), 'junction');
  const result = await probe(scratch, makeRecipe(BACK), request);
  assert.equal(await readFile(last, 'utf8'), 'unchanged');
  assert.equal(result.kind, 'observation');
  assert.equal(result.status, 'observed');
  assert.equal(result.snapshot.drawer, 'W042');
  assert.equal(result.snapshot.viewer, false);
  assert.ok(result.controls.length > 0 && result.controls.length <= 12);
  assert.ok(Buffer.byteLength(JSON.stringify(result)) < 4096);
  assert.ok((await readFile(join(scratch, result.crop))).length > 100);
  const proof = JSON.parse(await readFile(join(scratch, result.trace), 'utf8'));
  assert.deepEqual(proof.steps.map(s => s.step), ['gallery','drawer']);
  assert.ok(!proof.events.some(e => e.cmd === 'pictures_get'));
});

test('an ambiguous or missing probe region is blocked, not a first-match screenshot', async () => {
  const { capture } = await import('../report.mjs');
  await withBrowser(process.cwd(), runtime => runtime.withPage(makeRecipe(BACK), async ({page}) => {
    await page.locator('.view:not([hidden]) .gallery-virtual').waitFor();
    const dir = await mkdtemp(join(tmpdir(), 'vrccm-crop-'));
    try { await assert.rejects(capture(page, dir, 'drawer', 'drawer'), /unavailable/i); }
    finally { await rm(dir, { recursive:true, force:true }); }
    await page.evaluate(() => {
      const view = document.querySelector('.view:not([hidden])');
      for (let i = 0; i < 2; i++) view.append(Object.assign(document.createElement('aside'), {className:'drawer'}));
    });
    await assert.rejects(capture(page, '.', 'drawer', 'drawer', true), /ambiguous/i);
  }));
});
