import { AsyncLocalStorage } from 'node:async_hooks';
import { createHash, randomUUID } from 'node:crypto';
import { lstatSync, mkdirSync, readdirSync, readFileSync, realpathSync, renameSync, rmdirSync, unlinkSync, watch, writeFileSync } from 'node:fs';
import { readFile, readdir } from 'node:fs/promises';
import { dirname, join, resolve, sep } from 'node:path';
import { setImmediate } from 'node:timers/promises';
import { isDeepStrictEqual } from 'node:util';
import { makeRecipe, resolve as selection, scenarios, UsageError } from './registry.mjs';

const uuid = /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;
const base = root => resolve(root, 'artifacts', 'agent');
const artifact = id => `artifacts/agent/runs/${id}/result.json`;
const unsafe = () => new UsageError('Unsafe or replaced verification artifact. Check artifacts/agent ownership.');
const activeRun = new AsyncLocalStorage();

export function exitFor(checks) {
  if (!checks.length || checks.some(c => c.missingEvidence || !['pass', 'fail'].includes(c.status) || !(c.assertions > 0))) return 2;
  return checks.some(c => c.status === 'fail') ? 1 : 0;
}

function identity(path, directory = false) {
  const info = lstatSync(path, { bigint: true });
  if (info.isSymbolicLink() || (directory ? !info.isDirectory() : !info.isFile() || info.nlink !== 1n) ||
      realpathSync.native(path) !== path) throw unsafe();
  return `${info.dev}:${info.ino}`;
}

// Check each parent before creating the next component. A realpath check only
// on the final leaf would already have followed a redirected mkdir parent.
function directory(path, mode = 'existing') {
  const components = [];
  for (let dir = resolve(path); dirname(dir) !== dir; dir = dirname(dir)) components.unshift(dir);
  const ids = components.map(dir => {
    if (mode === 'fresh' && dir === path) mkdirSync(dir);
    else if (mode === 'create' && !lstatSync(dir, { throwIfNoEntry: false })) {
      try { mkdirSync(dir); } catch (error) { if (error.code !== 'EEXIST') throw error; }
    }
    return identity(dir, true);
  });
  return () => {
    for (const [i, dir] of components.entries()) if (identity(dir, true) !== ids[i]) throw unsafe();
  };
}

// Measurements add a warmup/pair directory. Direct case tests use a standalone
// scratch directory; inside withRun, evidence must still belong to that writer.
export function evidenceWriter(path, create = false) {
  const run = activeRun.getStore();
  const dir = resolve(path);
  if (run && !dir.startsWith(run.dir + sep)) throw unsafe();
  run?.assertOwned();
  if (create) directory(dirname(dir), 'create');
  const check = directory(dir, create ? 'fresh' : 'existing');
  const written = new Map();
  run?.evidence.push(() => {
    check();
    for (const [file, original] of written) if (identity(file) !== original) throw unsafe();
  });
  return (path, bytes) => {
    const file = resolve(path);
    if (dirname(file) !== dir) throw unsafe();
    run?.assertOwned();
    check();
    writeFileSync(file, bytes, { flag: 'wx' });
    if (run) written.set(file, identity(file));
  };
}

function readMetadata(path, limit = 4 * 1024 * 1024) {
  identity(path);
  if (lstatSync(path).size > limit) throw unsafe();
  return readFileSync(path, 'utf8');
}

const inputs = ['scripts/agent.mjs', 'index.html', 'package.json', 'package-lock.json', 'tsconfig.json',
  'vite.config.ts', 'vitest.config.ts'];

const rustRoots = ['src-tauri/src', 'src-tauri/icons', 'src-tauri/capabilities', 'src-tauri/.cargo'];
const rustFiles = ['schema.sql', 'Cargo.toml', 'Cargo.lock', 'build.rs', 'tauri.conf.json'].map(f => `src-tauri/${f}`);

export function childEnv(env = process.env) {
  return Object.fromEntries(Object.entries(env).filter(([key]) => !/^(VITE_DEV_BRIDGE_|VRCCM_DEV_BRIDGE_)/i.test(key)));
}

function inputStamp(root, file) {
  try {
    const s = lstatSync(join(root, file), { bigint: true });
    return `${s.dev}:${s.ino}:${s.size}:${s.mtimeNs}:${s.ctimeNs}`;
  } catch (error) {
    if (error.code === 'ENOENT') return undefined;
    throw error;
  }
}

function inputStamps(root) {
  const stamps = new Map([...inputs, ...rustFiles].map(file => [file, inputStamp(root, file)]));
  function walk(dir) {
    let entries;
    try { entries = readdirSync(join(root, dir), { withFileTypes: true }); }
    catch (error) { if (error.code === 'ENOENT') return; throw error; }
    for (const entry of entries) {
      if (entry.name.startsWith('.') || entry.name === 'node_modules') continue;
      const file = `${dir}/${entry.name}`;
      if (entry.isDirectory()) walk(file);
      else stamps.set(file, inputStamp(root, file));
    }
  }
  for (const dir of ['src', 'scripts/agent', ...rustRoots]) walk(dir);
  return stamps;
}

// Hashes validate endpoints. A short-lived watcher also catches saves undone
// between endpoints, when Vite or Vitest could have seen intermediate bytes.
function trackInputs(root, signal, rust) {
  let dirty = false;
  // Windows file reads can change access time and notify the watcher. An actual
  // edit (including an undo) changes the write/change stamps or replaces the file.
  const stamps = rust && process.platform === 'win32' ? inputStamps(root) : null;
  const dirs = ['', 'src', 'scripts', ...(rust ? ['src-tauri', ...rustRoots] : [])];
  for (const dir of dirs) {
    let watcher;
    try {
      watcher = watch(join(root, dir), { signal, recursive: !!dir && dir !== 'src-tauri' }, (event, name) => {
        if (!name) { dirty = true; return; }
        const file = [dir, name.replaceAll('\\', '/')].filter(Boolean).join('/');
        // Windows can notify the parent on directory access; recursive watchers see actual edits.
        if (!(inputs.includes(file) || file.startsWith('src/') || file.startsWith('scripts/agent/') ||
            rust && (rustFiles.includes(file) || event === 'rename' && rustRoots.includes(file) ||
              rustRoots.some(d => file.startsWith(d + '/'))))) return;
        if (!stamps || event === 'rename') { dirty = true; return; }
        try { if (stamps.get(file) !== inputStamp(root, file)) dirty = true; }
        catch { dirty = true; }
      });
    } catch (error) {
      if (error.code === 'ENOENT' && rustRoots.includes(dir) && dir !== 'src-tauri/src') continue;
      throw error;
    }
    watcher.on('error', () => { dirty = true; });
  }
  return () => dirty;
}

export async function fingerprint(root, harnessOnly = false, rust = false) {
  const files = harnessOnly ? inputs.filter(path => path !== 'index.html') : [...inputs];
  async function walk(dir) {
    for (const entry of await readdir(join(root, dir), { withFileTypes: true })) {
      if (entry.name.startsWith('.') || entry.name === 'node_modules') continue;
      const name = `${dir}/${entry.name}`;
      if (entry.isDirectory()) await walk(name);
      else if (entry.isFile()) files.push(name);
    }
  }
  await Promise.all([!harnessOnly && walk('src'), walk('scripts/agent'), ...(rust ? rustRoots.map(dir =>
    walk(dir).catch(error => { if (error.code !== 'ENOENT' || dir === 'src-tauri/src') throw error; })) : [])]);
  if (rust) {
    const names = await readdir(join(root, 'src-tauri'));
    files.push(...rustFiles.filter(file => names.includes(file.slice('src-tauri/'.length))));
  }
  const hash = createHash('sha256');
  const contents = await Promise.all(files.sort().map(file => readFile(join(root, file))));
  contents.forEach((bytes, i) => hash.update(`${files[i]}\0${bytes.length}:`).update(bytes));
  return hash.digest('hex');
}

export function canonicalRecipe(recipe) {
  const preset = recipe?.viewport?.width === 960 ? 'compact' : 'desktop';
  const canonical = makeRecipe(recipe?.selectionId, recipe?.shots, preset, recipe?.backend === 'rust');
  if (!isDeepStrictEqual(recipe, canonical)) throw new UsageError('Invalid verification recipe');
  return canonical;
}

function pointerId(home) {
  const pointer = JSON.parse(readMetadata(join(home, 'last.json'), 256));
  if (typeof pointer?.runId !== 'string' || !uuid.test(pointer.runId) || Object.keys(pointer).length !== 1) throw unsafe();
  return pointer.runId;
}

function pointerSnapshot(home) {
  const last = join(home, 'last.json');
  if (!lstatSync(last, { throwIfNoEntry: false })) return undefined;
  return { file: identity(last), runId: pointerId(home) };
}

// This is a local identity stamp, not authentication. Bind the exact record and
// its claimed evidence to the checkout, run and case directories that made it.
function inventory(root, id, record) {
  if (record?.schemaVersion !== 1 || record.runId !== id || record.artifact !== artifact(id) ||
      (record.replay !== undefined && record.replay !== `node scripts/agent.mjs rerun ${id}`) ||
      (record.fingerprint !== undefined && (typeof record.fingerprint !== 'string' || !/^[a-f0-9]{64}$/.test(record.fingerprint))) ||
      !Array.isArray(record.checks)) throw unsafe();
  canonicalRecipe(record.recipe);
  const { owner, ...data } = record;
  const dir = join(base(root), 'runs', id);
  const hash = createHash('sha256').update('vrccm-run-v1:').update(JSON.stringify(data));
  hash.update(`:${identity(resolve(root), true)}:${identity(dir, true)}`);
  const cases = selection(record.recipe.selectionId).cases;
  const folders = new Set(), files = new Set();
  for (const check of record.checks) {
    if (!check || !Array.isArray(check.evidence ?? [])) throw unsafe();
    if (!check.evidence?.length) continue;
    if (!cases.includes(check.id)) throw unsafe();
    const folder = join(dir, check.id), steps = scenarios.get(check.id).targets;
    hash.update(`:${identity(folder, true)}`);
    folders.add(folder);
    for (const name of check.evidence) {
      const prefix = `artifacts/agent/runs/${id}/${check.id}/`;
      if (typeof name !== 'string' || !name.startsWith(prefix)) throw unsafe();
      const leaf = name.slice(prefix.length);
      const shot = /^([a-z][a-z0-9-]*)-(crop|viewport)\.png$/.exec(leaf);
      if (leaf !== 'steps.json' && !(shot && Object.hasOwn(steps, shot[1]))) throw unsafe();
      const path = join(folder, leaf);
      hash.update(`:${identity(path)}`);
      files.add(path);
    }
  }
  return { stamp: hash.digest('hex'), files, folders };
}

function readRun(root, id) {
  if (typeof id !== 'string' || !uuid.test(id)) throw unsafe();
  const file = resolve(root, artifact(id)), dir = dirname(file);
  directory(dir);
  const record = JSON.parse(readMetadata(file));
  const { stamp, files, folders } = inventory(root, id, record);
  // Full M1/M2 reports remain readable, but never authorize deletion.
  if (record.owner === undefined) {
    if (!record.replay || !record.fingerprint) throw unsafe();
  } else if (record.owner !== stamp) throw unsafe();
  return { record, files, folders, dir, file };
}

export async function loadRecord(root, runId) {
  try {
    directory(base(root));
    return readRun(root, runId === undefined ? pointerId(base(root)) : runId).record;
  } catch {
    throw new UsageError('Missing or incompatible replay. Run a named verification first.');
  }
}

export async function loadRecipe(root, id) {
  return (await loadRecord(root, id)).recipe;
}

function pruneCandidate(root, id) {
  const { record, files, folders, dir, file } = readRun(root, id);
  if (!record.owner) throw unsafe();
  for (const name of readdirSync(dir)) {
    if (name !== 'result.json' && !folders.has(join(dir, name))) throw unsafe();
  }
  for (const folder of folders) {
    for (const name of readdirSync(folder)) if (!files.has(join(folder, name))) throw unsafe();
  }
  return { id, time: lstatSync(file).mtimeMs, files: [...files, file], folders: [...folders, dir] };
}

function prune(root, current, pointer, assertOwned) {
  const completed = [];
  for (const id of readdirSync(join(base(root), 'runs'))) {
    if (id === current || !uuid.test(id)) continue;
    try { completed.push(pruneCandidate(root, id)); }
    catch { /* Never prune an incomplete or unrecognized run. */ }
  }
  const others = completed.filter(run => run.id !== pointer).sort((a, b) => b.time - a.time);
  const keep = completed.length === others.length ? 19 : 18;
  for (const old of others.slice(keep)) {
    assertOwned();
    // Never recursively remove an unchecked tree. A late addition must survive.
    const run = pruneCandidate(root, old.id);
    for (const path of run.files) unlinkSync(path);
    for (const folder of run.folders) rmdirSync(folder);
  }
}

function acquire(home, runId) {
  const checkHome = directory(home, 'create');
  const lock = join(home, 'active');
  try { writeFileSync(lock, runId, { flag: 'wx' }); }
  catch (error) {
    if (error.code !== 'EEXIST') throw error;
    let busy;
    try { busy = readMetadata(lock, 36); } catch { /* Unknown owner. */ }
    throw new UsageError(`Checkout busy (${uuid.test(busy) ? busy : 'unknown owner'}). Check the owner before removing artifacts/agent/active.`);
  }
  const original = identity(lock);
  const check = () => {
    checkHome();
    if (identity(lock) !== original || readMetadata(lock, 36) !== runId) throw unsafe();
  };
  return { check, release() { check(); unlinkSync(lock); } };
}

async function publish(root, run, result, interrupted, rust) {
  const { dir, runId, assertOwned, prior } = run;
  const home = base(root), last = join(home, 'last.json');
  result.runId ??= runId;
  result.artifact ??= artifact(runId);
  const file = join(dir, 'result.json'), temp = join(home, `${runId}.tmp`);
  // Give pending watcher notifications a chance to invalidate the result.
  await setImmediate();
  assertOwned();
  if (interrupted() && !result.checks.some(c => c.status === 'stale')) {
    result.checks.push({ id: 'source', layer: 'browser-fixture', status: 'stale', assertions: 0, durationMs: 0,
      evidence: [], actual: 'Interrupted or edited during verification' });
  }
  for (const check of run.evidence) check();
  result.owner = inventory(root, runId, result).stamp;
  if ((result.recipe.backend === 'rust') !== rust) throw unsafe();
  const text = JSON.stringify(result, null, 2);
  if (Buffer.byteLength(text) > 4 * 1024 * 1024) throw unsafe();
  const replace = exitFor(result.checks) !== 2;
  let pointer = prior?.runId;
  assertOwned();
  if (!isDeepStrictEqual(pointerSnapshot(home), prior)) throw unsafe();
  writeFileSync(file, text, { flag: 'wx' });
  if (replace) {
    writeFileSync(temp, JSON.stringify({ runId }), { flag: 'wx' });
    const original = identity(temp);
    try {
      assertOwned();
      if (identity(temp) !== original || readMetadata(temp, 256) !== JSON.stringify({ runId }) ||
          readMetadata(file) !== text || !isDeepStrictEqual(pointerSnapshot(home), prior)) throw unsafe();
      // No await between the final freshness decision and publication.
      if (interrupted()) throw new UsageError('Verification interrupted or stale before publication');
      renameSync(temp, last);
      pointer = runId;
    } finally {
      if (pointer !== runId) {
        assertOwned();
        if (identity(temp) === original) unlinkSync(temp);
      }
    }
  }
  prune(root, runId, pointer, assertOwned);
}

export async function withRun(root, fn, kind = 'verify', external, { rust = false } = {}) {
  external?.throwIfAborted();
  const runId = randomUUID();
  const home = base(root);
  const measuring = kind === 'measure';
  const dir = join(home, measuring ? 'measurements' : kind === 'probe' ? 'probes' : 'runs', runId);
  directory(root);
  const lock = acquire(home, runId);
  const controller = new AbortController();
  const cancel = () => controller.abort();
  const timer = setTimeout(cancel, rust ? 420000 : measuring ? 300000 : 180000);
  external?.addEventListener('abort', cancel, { once: true });
  process.once('SIGINT', cancel);
  process.once('SIGTERM', cancel);
  try {
    external?.throwIfAborted();
    directory(dirname(dir), 'create');
    const checkDir = directory(dir, 'fresh');
    const assertOwned = () => { lock.check(); checkDir(); };
    const changed = trackInputs(root, controller.signal, rust);
    const run = { runId, dir, assertOwned, evidence: [], prior: kind === 'verify' ? pointerSnapshot(home) : undefined };
    const result = await activeRun.run(run, fn, { runId, dir, signal: controller.signal, changed });
    assertOwned();
    const interrupted = () => controller.signal.aborted || changed();
    if (kind === 'probe') {
      for (const check of run.evidence) check();
      if (interrupted()) throw new UsageError('Probe interrupted or source changed');
    }
    if (kind === 'verify') await publish(root, run, result, interrupted, rust);
    return result;
  } finally {
    clearTimeout(timer);
    controller.abort();
    external?.removeEventListener('abort', cancel);
    process.off('SIGINT', cancel);
    process.off('SIGTERM', cancel);
    lock.release();
  }
}
