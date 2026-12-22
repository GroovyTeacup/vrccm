import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { access, link, mkdir, mkdtemp, readFile, rename, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { buildHost, selectHost, withHost } from '../rust-process.mjs';
import { caseSeed } from '../fixtures/gallery.mjs';

const root = process.cwd();
const manifest = join(root, 'src-tauri', 'Cargo.toml');
const artifact = { reason: 'compiler-artifact', manifest_path: manifest,
  target: { name: 'vrccm_lib' }, profile: { test: true }, executable: join(root, 'test.exe') };
const finished = { reason: 'build-finished', success: true };
const fake = mode => ({ executable: process.execPath,
  args: [fileURLToPath(new URL('./rust-peer.mjs', import.meta.url)), mode], buildMs: 0 });

test('selects exactly one library test executable from a successful build', () => {
  assert.equal(selectHost([artifact, finished], manifest), artifact.executable);
  for (const rows of [[], [artifact], [finished], [artifact, artifact, finished],
    [{ ...artifact, profile: { test: false } }, finished], [artifact, { ...finished, success: false }]]) {
    assert.throws(() => selectHost(rows, manifest));
  }
});

test('split frames and repeated commands stay correlated across concurrent calls', async () => {
  const result = await withHost(fake('split'), 'tags.filter', caseSeed(), undefined, async host => {
    assert.deepEqual(host.initialFavorites, []);
    return Promise.all([host.invoke('worlds_search', {}), host.invoke('worlds_search', {})]);
  });
  assert.deepEqual(result.value, [1, 2]);
  assert.equal(result.summary.processed, 2);
});

test('zero tests, missing replies, hung children and duplicate replies block', async () => {
  for (const mode of ['empty', 'missing', 'hung', 'duplicate', 'truncated', 'stalled-exit']) {
    let inspected = false;
    await assert.rejects(withHost(fake(mode), 'tags.filter', caseSeed(), undefined,
      host => host.invoke('worlds_search', {}), () => { inspected = true; }, { requestMs: 250, finishMs: 250 }), { name: 'RustHostError' });
    assert.equal(inspected, false, mode);
  }
});

test('malformed response envelopes never reach inspection', async () => {
  for (const mode of ['extra-key', 'extra-frame', 'bad-nonce', 'bad-json', 'bad-utf8', 'oversized']) {
    let inspected = false;
    await assert.rejects(withHost(fake(mode), 'tags.filter', caseSeed(), undefined,
      host => host.invoke('worlds_search', {}), () => { inspected = true; }, { readyMs: 2000 }), { name: 'RustHostError' }, mode);
    assert.equal(inspected, false, mode);
  }
});

test('replacement databases and roots cannot redirect post-exit inspection', async t => {
  const outside = await mkdtemp(join(tmpdir(), 'vrccm-outside-'));
  t.after(() => rm(outside, { recursive: true, force: true }));
  const sentinel = join(outside, 'case.db');
  await writeFile(sentinel, 'untouched');
  for (const kind of ['regular file', 'hardlink', 'junction']) {
    let directory, moved, inspected = false;
    try {
      await assert.rejects(withHost(fake('split'), 'tags.filter', caseSeed(), undefined, async () => {},
        () => { inspected = true; }, { afterChildExit: async root => {
        directory = root;
        if (kind === 'junction') {
          moved = `${directory}-original`;
          await rename(directory, moved);
          await symlink(outside, directory, 'junction');
        } else {
          const db = join(directory, 'case.db');
          await rename(db, join(directory, 'temp', 'retired.db'));
          if (kind === 'hardlink') await link(sentinel, db);
          else await writeFile(db, 'replacement');
          await rm(join(directory, 'temp', 'retired.db'));
        }
      } }), { name: 'RustHostError' }, kind);
      assert.equal(inspected, false, kind);
      assert.equal(await readFile(sentinel, 'utf8'), 'untouched');
    } finally {
      if (directory) await rm(directory, { recursive: true, force: true });
      if (moved) await rm(moved, { recursive: true, force: true });
    }
  }
});

test('abort drains the child before removing its sandbox', async () => {
  const abort = new AbortController();
  let directory;
  await assert.rejects(withHost(fake('hung'), 'tags.filter', caseSeed(), abort.signal, async host => {
    directory = host.directory;
    abort.abort();
    await host.invoke('worlds_search', {});
  }));
  assert.ok(directory);
  await assert.rejects(access(directory), { code: 'ENOENT' });
});

test('cancelled build closes inherited pipes even after its launcher exits', { timeout: 15000 }, async t => {
  const scratch = await mkdtemp(join(tmpdir(), 'vrccm-build-'));
  t.after(() => rm(scratch, { recursive: true, force: true }));
  await mkdir(join(scratch, 'src-tauri'));
  const abort = new AbortController();
  const marker = join(scratch, 'grandchild-started');
  const promise = assert.rejects(buildHost(scratch, abort.signal, { command: process.execPath,
    args: [fileURLToPath(new URL('./rust-peer.mjs', import.meta.url)), 'build-tree', marker] }), { name: 'RustHostError' });
  const deadline = Date.now() + 8000;
  while (!await access(marker).then(() => true, () => false)) {
    assert.ok(Date.now() < deadline, 'the owned grandchild must start');
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  const pid = Number(await readFile(marker, 'utf8'));
  abort.abort();
  try {
    await promise;
    const until = Date.now() + 3000;
    while (true) {
      try { process.kill(pid, 0); } catch (error) { if (error.code === 'ESRCH') break; throw error; }
      assert.ok(Date.now() < until, 'owned grandchild must be gone');
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  } finally { abort.abort(); }
});

test('drawer reads actual detail and cached tiles without admitting writes or jobs', { timeout: 425000 }, async () => {
  const build = await buildHost(root);
  await withHost(build, 'navigation.world-picture-close', caseSeed('gallery-v1'), undefined, async host => {
    assert.ok(host.admitted.includes('pictures_get'));
    assert.ok(!host.admitted.includes('world_set_favorite'));
    const last = await host.invoke('pictures_get', { path: 'photos/P042.png' });
    assert.equal(last.width, 960);
    assert.equal(last.height, 540);
    assert.equal(Object.hasOwn(last, 'thumb'), false);
    assert.deepEqual(await host.invoke('thumbs_request', { paths: ['photos/P042.png'], replace: false }),
      [{ path: 'photos/P042.png', thumb: 'tiles/P042.png', failed: false }]);
    await assert.rejects(host.invoke('pictures_get', { path: '../outside.png' }));
    await assert.rejects(host.invoke('thumbs_request', { paths: ['photos/missing.png'] }));
    await assert.rejects(host.invoke('world_set_favorite', { id: caseSeed().worlds[1].id, favorited: true }));
    const tile = join(host.directory, 'tiles', 'P042.png');
    const pixels = await readFile(tile);
    await rm(tile);
    try { await assert.rejects(host.invoke('thumbs_request', { paths: ['photos/P042.png'] })); }
    finally { await writeFile(tile, pixels, { flag: 'wx' }); }
  });
  await withHost(build, 'tags.filter', caseSeed(), undefined, async host => {
    assert.ok(!host.admitted.includes('pictures_get'));
    await assert.rejects(host.invoke('pictures_get', { path: 'photos/P042.png' }));
  });
});

test('real Rust process serves tags, refuses writes in tag cases, and cleans up', { timeout: 425000 }, async () => {
  const build = await buildHost(root);
  let directory;
  const result = await withHost(build, 'tags.filter', caseSeed(), undefined, async host => {
    directory = host.directory;
    const quiet = await host.invoke('worlds_search', { query: { tags: ['Quiet'] } });
    const both = await host.invoke('worlds_search', { query: { tags: ['Film', 'Quiet'] } });
    assert.deepEqual(quiet.map(w => w.name), ['W002', 'W003']);
    assert.deepEqual(both.map(w => w.name), ['W002']);
    assert.deepEqual(host.initialFavorites, []);
    await assert.rejects(host.invoke('world_set_favorite', { id: both[0].id, favorited: true }));
    await assert.rejects(host.invoke('worlds_search', {}));
  });
  assert.equal(result.summary.processed, 4);
  assert.equal(result.summary.rejected, 2);
  await assert.rejects(access(directory), { code: 'ENOENT' });
});
