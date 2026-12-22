import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createRequire } from 'node:module';
import { execFileSync } from 'node:child_process';
import { readWorlds } from '../observe.mjs';
import { BACK, CLOSE, makeRecipe } from '../registry.mjs';
import { withBrowser } from '../browser.mjs';
import { buildHost, RustHostError, withHost } from '../rust-process.mjs';
import { runRustCase } from '../rust-case.mjs';
import { caseSeed } from '../fixtures/gallery.mjs';
import { exitFor } from '../report.mjs';
import { rustEvidence as favoriteEvidence } from '../scenarios/world-favorite.mjs';
import { rustEvidence as tagEvidence } from '../scenarios/tag-filter.mjs';
import { observeReply as pictureReply, rustEvidence as pictureEvidence } from '../scenarios/world-picture.mjs';
import { inject } from './faults.mjs';

test('favorite reply evidence does not trust successful command names', () => {
  const steps = [{ step: 'drawer', sequence: 4 }, { step: 'favorite', sequence: 6 },
    { step: 'return', sequence: 7 }, { step: 'filtered', sequence: 9 }];
  const events = [{ cmd: 'world_set_favorite', seq: 5, ms: 0, favorite: false },
    { cmd: 'worlds_search', seq: 8, ms: 0, favoritesOnly: true, count: 1, members: ['W002'] }];
  assert.equal(favoriteEvidence({ steps, events }).status, 'fail');
  events[0].favorite = true;
  assert.equal(favoriteEvidence({ steps, events }).status, 'pass');
  events[1].seq = 7;
  assert.equal(favoriteEvidence({ steps, events }).status, 'blocked');
});

test('failed evidence windows stop at the failure sequence and never skip a newer pending request', () => {
  const steps = [{ step: 'drawer', sequence: 4 }, { step: 'favorite', sequence: 6 }, { step: 'return', sequence: 7 }];
  const query = { cmd: 'worlds_search', seq: 8, ms: 0, favoritesOnly: true, count: 1, members: ['W002'] };
  const events = [{ cmd: 'world_set_favorite', seq: 5, ms: 0, favorite: true }, query];
  const trace = { steps, events, failedStep: 'filtered', failureSequence: 7 };
  assert.equal(favoriteEvidence(trace).status, 'blocked');
  trace.failureSequence = 8;
  assert.equal(favoriteEvidence(trace).status, 'pass');
  events.push({ cmd: 'worlds_search', seq: 9 });
  trace.failureSequence = 9;
  assert.equal(favoriteEvidence(trace).status, 'blocked');
  const tags = { steps: [], events: [{ ...query, tags: [] }], failedStep: 'initial', failureSequence: 7 };
  assert.equal(tagEvidence(tags).status, 'blocked');
  tags.failureSequence = 8;
  assert.equal(tagEvidence(tags).status, 'fail');
});

const root = process.cwd();

test('Rust startup failure does not fall back to the scripted browser', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-rust-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  let browserCalls = 0;
  const result = await runRustCase(root, makeRecipe('worlds.tags', false, 'desktop', true), dir,
    async () => { browserCalls++; }, undefined, async () => false,
    { build: async () => { throw new Error('PRIVATE_SENTINEL'); } });
  assert.equal(browserCalls, 0);
  assert.equal(exitFor(result.checks), 2);
  assert.doesNotMatch(JSON.stringify(result), /PRIVATE_SENTINEL/);
});

test('real tags check exact membership and detect an equal-count regression', { timeout: 425000 }, async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-rust-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const build = await buildHost(root);
  const recipe = makeRecipe('worlds.tags', false, 'desktop', true);
  await withBrowser(root, async runtime => {
    const run = (name, seed, options) => runRustCase(root, recipe, join(dir, name), use => use(runtime), undefined, async () => false,
      { build: async () => build, seed: () => seed, ...options });
    const result = await run('clean', caseSeed());
    assert.equal(exitFor(result.checks), 0, JSON.stringify(result.checks));
    assert.deepEqual(result.checks.map(c => c.layer), ['browser-fixture', 'rust-fixture']);
    assert.equal(result.checks[0].assertions, 8);
    const { steps } = JSON.parse(await readFile(join(dir, 'clean', 'tags.filter', 'steps.json')));
    assert.deepEqual(steps.map(s => s.observation.count), [128, 2, 1, 2, 2, 128, 2, 128]);
    assert.deepEqual(steps[2].observation.cards, ['W002']);
    assert.deepEqual(steps[4].observation.cards, ['W002', 'W003']);
    const seed = caseSeed();
    seed.worlds[0].userTags = ['Quiet'];
    seed.worlds[2].userTags = ['Film'];
    const wrong = await run('wrong-membership', seed);
    assert.equal(exitFor(wrong.checks), 1, JSON.stringify(wrong.checks));
    assert.equal(wrong.checks[0].step, 'film');
    assert.equal(wrong.checks[1].status, 'fail');
    const blocked = await run('wrong-membership-and-teardown', seed, { host: async (...args) => {
      await withHost(...args);
      throw new RustHostError('Scratch cleanup unavailable');
    } });
    assert.equal(exitFor(blocked.checks), 2);
    assert.equal(blocked.checks[1].status, 'fail');
    assert.equal(blocked.checks[1].step, 'film');
    assert.equal(blocked.checks[1].missingEvidence, 'Scratch cleanup unavailable');
    const unsupported = await run('unsupported-startup-read', caseSeed(), { host: (build, id, seed, signal, use, after) =>
      withHost(build, id, seed, signal, host => use({ ...host, admitted: host.admitted.filter(name => name !== 'pictures_count') }), after) });
    assert.equal(exitFor(unsupported.checks), 2);
    assert.equal(unsupported.checks[0].status, 'blocked');
  });
});

function pictureTrace() {
  const steps = [{ step: 'gallery', sequence: 10 }, { step: 'drawer', sequence: 20 }, { step: 'hero', sequence: 30 }];
  const read = (cmd, seq, context, args, value) => {
    const event = { cmd, seq, ms: 0, ...context };
    pictureReply(event, args, value);
    return event;
  };
  const worlds = caseSeed('gallery-v1').worlds, photos = caseSeed('gallery-v1').pictures;
  const filter = worldId => ({ query: '', worldId, includeWithoutMetadata: false, includeStickers: false, favoritedOnly: false });
  const search = worldId => ({ query: { ...filter(worldId), sort: 'taken', months: [] } });
  const events = [read('worlds_search', 1, {}, {}, worlds), read('pictures_search', 2, {}, search(''), photos),
    read('world_pictures', 11, { world: 'W042' }, {}, { total: 2, pictures: photos.slice(1) }),
    read('pictures_search', 19, {}, search(worlds[41].id), photos.slice(1)),
    read('pictures_months', 22, { world: 'W042' }, filter(worlds[41].id), [{ month: '2026-11', count: 2 }]),
    read('pictures_get', 23, { picture: 'P042' }, {}, { ...photos[1], width: 123 })];
  return { steps, events, search, worlds, photos };
}

test('picture evidence keeps the mismatch and blocks for missing reads on either side of it', () => {
  const trace = pictureTrace();
  const { events } = trace;
  let proof = pictureEvidence(trace);
  assert.equal(proof.status, 'fail');
  assert.equal(proof.command, 'pictures_get');
  assert.equal(proof.actual.width, 123);
  assert.equal(exitFor([proof]), 2);
  assert.match(proof.missingEvidence, /hero.*pictures_search/);
  events[3].seq = 21;
  assert.equal(exitFor([pictureEvidence(trace)]), 1);
  events[2].reply.total = 1;
  delete events[4].ms;
  events[5].seq = 31;
  proof = pictureEvidence(trace);
  assert.equal(proof.status, 'fail');
  assert.equal(proof.command, 'world_pictures');
  assert.equal(proof.actual.total, 1);
  assert.equal(proof.assertions, 4);
  assert.match(proof.missingEvidence, /hero.*pictures_months/);
  assert.match(proof.missingEvidence, /hero.*pictures_get/);
  assert.equal(exitFor([proof]), 2);
});

test('picture evidence rejects a stale hero reply and a wrong detail even at the correct checkpoint', () => {
  const { steps, events, worlds, photos, search } = pictureTrace();
  assert.equal(events[5].reply.thumb, true); // A summary-shaped detail is also wrong.
  events[5].reply.thumb = false;
  assert.equal(pictureEvidence({ steps, events }).command, 'pictures_get');
  assert.equal(pictureEvidence({ steps, events }).status, 'fail');
  events[5].reply.width = 960;
  assert.equal(pictureEvidence({ steps, events }).status, 'blocked');
  events[3].seq = 21;
  assert.equal(pictureEvidence({ steps, events }).status, 'pass');
  const wrongDimensions = photos.slice(1).map((p, i) => i ? { ...p, height: 1 } : p);
  pictureReply(events[3], search(worlds[41].id), wrongDimensions);
  assert.equal(pictureEvidence({ steps, events }).status, 'fail');
  pictureReply(events[3], search(worlds[41].id), { invalid: true });
  assert.equal(pictureEvidence({ steps, events }).status, 'fail');
  assert.equal(pictureEvidence({ steps: steps.slice(0, 2), failedStep: 'hero', failureSequence: 20, events }).status, 'blocked');
});

test('picture evidence uses the latest scoped invocation, not a prior success or a different request', () => {
  const { steps, events } = pictureTrace();
  events[3].seq = 21;
  const detail = events[5];
  detail.reply = { ...detail.reply, thumb: false, width: 960 };
  events.push({ ...detail, seq: 24, picture: 'P099', reply: { invalid: true } });
  assert.deepEqual(pictureEvidence({ steps, events }), { status: 'pass', assertions: 6 });
  events.push({ cmd: 'pictures_get', picture: 'P042', seq: 25 });
  const trace = { steps: steps.slice(0, 2), events, failedStep: 'hero', failureSequence: 25 };
  assert.equal(pictureEvidence(trace).status, 'blocked');
  assert.equal(pictureEvidence(trace).command, 'pictures_get');
  trace.failureSequence = 23;
  assert.equal(pictureEvidence(trace).status, 'pass');
});

test('synthetic picture case preserves checkpoint gaps alongside rejection, absent commands and cleanup', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-proof-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  for (const issue of ['stale', 'rejected', 'unmet', 'cleanup', 'missing-only']) {
    const { steps, events } = pictureTrace();
    if (issue === 'unmet' || issue === 'missing-only') events.splice(4, 1);
    if (issue === 'missing-only') events.pop();
    const runtime = { async withPage(_recipe, _run, { respond, onTrace }) {
      for (const event of events) await respond(null, event.cmd, {});
      onTrace({ steps, events });
      return { status: 'pass', assertions: 4, evidence: [] };
    } };
    const result = await runRustCase(root, makeRecipe(CLOSE, false, 'desktop', true), join(dir, issue),
      use => use(runtime), undefined, async () => false, {
        build: async () => ({ buildMs: 0 }),
        host: async (_build, _id, _seed, _signal, use) => {
          const value = await use({ admitted: [], substitutions: [], initialFavorites: [], invoke: async () => null });
          if (issue === 'cleanup') throw new RustHostError('Scratch cleanup unavailable');
          return { value, timings: {}, summary: { rejected: Number(issue === 'rejected') } };
        },
      });
    const proof = result.checks[1];
    assert.equal(exitFor(result.checks), 2, issue);
    assert.match(proof.missingEvidence, /hero.*pictures_search/, issue);
    if (issue === 'missing-only') {
      assert.equal(proof.status, 'blocked');
      assert.equal(proof.step, 'hero');
      assert.equal(proof.command, 'pictures_search');
    } else {
      assert.equal(proof.status, 'fail', issue);
      assert.equal(proof.command, 'pictures_get');
      assert.equal(proof.actual.width, 123);
    }
    if (issue === 'rejected') assert.match(proof.missingEvidence, /rejected/);
    if (issue === 'cleanup') assert.match(proof.missingEvidence, /Scratch cleanup unavailable/);
    if (issue === 'unmet') assert.deepEqual(proof.unmet, ['pictures_months']);
  }
});

test('Rust Close checks exact picture membership and reports the wrong strip independently', { timeout: 425000 }, async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-rust-drawer-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const build = await buildHost(root);
  await withBrowser(root, async runtime => {
    const run = (name, seed, renderer = runtime) => runRustCase(root, makeRecipe(CLOSE, true, 'desktop', true), join(dir, name),
      use => use(renderer), undefined, async () => false, { build: async () => build, seed: () => seed });
    const clean = await run('close', caseSeed('gallery-v1'));
    assert.equal(exitFor(clean.checks), 0, JSON.stringify(clean.checks));
    assert.deepEqual(clean.checks.map(c => c.layer), ['browser-fixture', 'rust-fixture']);
    assert.equal(clean.checks[1].assertions, 6);
    const seed = caseSeed('gallery-v1');
    [seed.pictures[0].worldId, seed.pictures[2].worldId] = [seed.pictures[2].worldId, seed.pictures[0].worldId];
    const wrong = await run('wrong', seed);
    assert.equal(wrong.checks[1].status, 'fail', JSON.stringify(wrong.checks));
    assert.equal(wrong.checks[1].step, 'drawer');
    assert.equal(wrong.checks[1].command, 'world_pictures');
    assert.equal(wrong.checks[1].actual.total, 2);
    const noShots = { ...runtime, withPage: (recipe, use, options) => runtime.withPage(recipe, session => {
      session.page.screenshot = async () => { throw new Error('fixture capture unavailable'); };
      return use(session);
    }, options) };
    const blocked = await run('wrong-and-no-shot', seed, noShots);
    assert.equal(exitFor(blocked.checks), 2);
    assert.equal(blocked.checks[1].status, 'fail');
    assert.equal(blocked.checks[1].command, 'world_pictures');
  });
});

test('Rust Back preserves the anchor; rendered anchor drift does not fail Rust reads', { timeout: 425000 }, async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-rust-back-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const build = await buildHost(root);
  const recipe = makeRecipe(BACK, true, 'desktop', true);
  await withBrowser(root, async runtime => {
    const run = (name, renderer) => runRustCase(root, recipe, join(dir, name), use => use(renderer), undefined,
      async () => false, { build: async () => build });
    const clean = await run('back', runtime);
    assert.equal(exitFor(clean.checks), 0, JSON.stringify(clean.checks));
    const { steps } = JSON.parse(await readFile(join(dir, 'back', BACK, 'steps.json')));
    assert.equal(steps.at(-1).step, 'return');
    const before = steps.find(s => s.step === 'drawer').observation, after = steps.at(-1).observation;
    assert.equal(after.drawer, 'W042');
    assert.equal(after.topId, before.topId);
    assert.ok(Math.abs(after.offset - before.offset) <= 2);
    const wrong = await run('drift', inject(runtime, 'drift'));
    assert.equal(wrong.checks[0].status, 'fail', JSON.stringify(wrong.checks));
    assert.equal(wrong.checks[0].reason, 'restoration mismatch');
    assert.equal(wrong.checks[1].status, 'pass');
  });
});

test('real Rust detail and summaries satisfy frontend types without widening the detail contract', { timeout: 425000 }, async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-picture-types-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const build = await buildHost(root);
  const { value: { detail, summary } } = await withHost(build, CLOSE, caseSeed('gallery-v1'), undefined, async host => {
    const detail = await host.invoke('pictures_get', { path: 'photos/P042.png' });
    const result = await host.invoke('world_pictures', { worldId: caseSeed().worlds[41].id, limit: 16 });
    return { detail, summary: result.pictures[0] };
  });
  assert.equal(Object.hasOwn(detail, 'thumb'), false);
  assert.equal(summary.thumb, 'tiles/P042.png');
  const tsc = createRequire(import.meta.url).resolve('typescript/bin/tsc');
  const config = join(dir, 'tsconfig.json'), example = join(dir, 'example.ts');
  const normalized = file => file.replaceAll('\\', '/');
  await writeFile(config, JSON.stringify({ extends: normalized(join(root, 'tsconfig.json')), include: [], files: ['example.ts'] }));
  const compile = async (payload, type, constraint = type) => {
    await writeFile(example, `import type { ${type} } from ${JSON.stringify(normalized(join(root, 'src', 'types')))};\nexport const example = ${JSON.stringify(payload)} satisfies ${constraint};\n`);
    try { execFileSync(process.execPath, [tsc, '-p', config, '--pretty', 'false'], { encoding: 'utf8', timeout: 20000, windowsHide: true }); return ''; }
    catch (error) { if (error.status !== 2) throw error; return error.stdout; }
  };
  assert.equal(await compile(summary, 'Picture'), '');
  assert.equal(await compile(detail, 'PictureDetail'), '');
  assert.match(await compile(detail, 'PictureDetail', 'PictureDetail & { thumb: string | null }'), /Property 'thumb' is missing/);
});

// A fixed test signal through the event shim; this does not deliver a native event.
test('a real detail-only reply opens outside the filtered gallery and Close preserves the filter', { timeout: 425000 }, async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-picture-external-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const build = await buildHost(root);
  const recipe = makeRecipe(CLOSE, false, 'desktop', true);
  await withBrowser(root, async runtime => {
    const wrapped = { ...runtime, withPage: (recipe, fn, options) => runtime.withPage(recipe, async session => {
        const check = await fn(session);
      assert.equal(check.status, 'pass');
      const { page, ledger } = session;
      assert.deepEqual((await readWorlds(page)).pictures, ['P042', 'P043']);
      const since = ledger.events.at(-1).seq;
      assert.equal(await page.evaluate(() => window.fixtureOpenOutsideGallery()), true);
      await page.waitForFunction(() => {
        const image = document.querySelector('.view:not([hidden]) .picture-hero');
        return image?.complete && image.naturalWidth === 800 && image.naturalHeight === 600;
      });
      const opened = await readWorlds(page);
      assert.equal(opened.original, 'P099');
      assert.equal(opened.worldFilter, true);
      assert.deepEqual(opened.members, ['P042', 'P043']);
      const detail = ledger.events.findLast(e => e.seq > since && e.cmd === 'pictures_get' && e.reply?.picture === 'P099');
      assert.deepEqual(detail?.reply, { picture: 'P099', world: 'W099', width: 800, height: 600, thumb: false });
      await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click();
      await page.getByRole('dialog').waitFor({ state: 'hidden' });
      const after = await readWorlds(page);
      assert.equal(after.worldFilter, true);
      assert.deepEqual(after.pictures, ['P042', 'P043']);
      return check;
    }, { ...options, externalPicture: true }) };
    const result = await runRustCase(root, recipe, dir, use => use(wrapped), undefined,
      async () => false, { build: async () => build });
    assert.equal(exitFor(result.checks), 0, JSON.stringify(result.checks));
  });
});

test('favorite persists after child exit and the next case starts empty', { timeout: 425000 }, async t => {
  const dir = await mkdtemp(join(tmpdir(), 'vrccm-rust-write-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const build = await buildHost(root);
  const recipe = makeRecipe('worlds.favorite');
  assert.equal(recipe.backend, 'rust');
  await withBrowser(root, async runtime => {
    const run = (name, options) => runRustCase(root, recipe, join(dir, name), use => use(runtime), undefined,
      async () => false, { build: async () => build, ...options });
    const first = await run('committed');
    assert.equal(exitFor(first.checks), 0, JSON.stringify(first.checks));
    assert.deepEqual(first.checks[2].actual, ['W002']);
    assert.deepEqual(first.checks[1].initialFavorites, []);
    const lost = await run('lost-write', { beforeInspect: async dbPath => {
      const { DatabaseSync } = await import('node:sqlite');
      const db = new DatabaseSync(dbPath);
      try { db.exec('UPDATE worlds SET favorited = 0'); } finally { db.close(); }
    } });
    assert.equal(lost.checks[0].status, 'pass');
    assert.deepEqual(lost.checks[1].initialFavorites, []);
    assert.equal(lost.checks[2].status, 'fail');
    assert.deepEqual(lost.checks[2].actual, []);
    assert.equal(exitFor(lost.checks), 1);
    const blocked = await run('no-inspection', { beforeInspect: () => { throw new RustHostError('Test inspection failure'); } });
    assert.equal(blocked.checks[0].status, 'pass');
    assert.equal(exitFor(blocked.checks), 2);
  });
});
