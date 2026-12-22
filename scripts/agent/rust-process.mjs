import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { lstat, mkdir, mkdtemp, readdir, realpath, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, isAbsolute, join, resolve } from 'node:path';
import { TextDecoder } from 'node:util';
import { fileURLToPath } from 'node:url';
import { bounded } from './deadline.mjs';
import { scenarios } from './registry.mjs';
import { childEnv } from './workspace.mjs';

const FRAME = 1024 * 1024;
const REQUEST = 64 * 1024;
const CALLS = 256;
const elapsed = start => Math.round(performance.now() - start);

export class RustHostError extends Error {
  name = 'RustHostError';
}

function lines(stream, receive, invalid, max = FRAME) {
  const decoder = new TextDecoder('utf-8', { fatal: true });
  let remainder = Buffer.alloc(0), failed = false;
  function reject() { if (!failed) { failed = true; invalid(); } }
  stream.on('error', reject);
  stream.on('end', () => { if (remainder.length) reject(); });
  stream.on('data', chunk => {
    if (failed) return;
    let start = 0;
    while (start < chunk.length && !failed) {
      const end = chunk.indexOf(10, start);
      const part = chunk.subarray(start, end === -1 ? undefined : end);
      if (remainder.length + part.length >= max) { reject(); return; }
      if (end === -1) { remainder = Buffer.concat([remainder, part]); return; }
      try {
        const row = JSON.parse(decoder.decode(remainder.length ? Buffer.concat([remainder, part]) : part));
        remainder = Buffer.alloc(0);
        receive(row);
      } catch { reject(); }
      start = end + 1;
    }
  });
}

export function selectHost(rows, manifest) {
  const finished = rows.filter(row => row?.reason === 'build-finished');
  const matches = rows.filter(row => row?.reason === 'compiler-artifact' &&
    typeof row.manifest_path === 'string' && resolve(row.manifest_path) === resolve(manifest) &&
    row.target?.name === 'vrccm_lib' && row.profile?.test === true &&
    typeof row.executable === 'string' && isAbsolute(row.executable));
  if (finished.length !== 1 || finished[0].success !== true || matches.length !== 1) {
    throw new RustHostError('Cargo did not report exactly one current library test executable');
  }
  return matches[0].executable;
}

function launch(executable, args, options) {
  const child = spawn(executable, args, { ...options, shell: false, windowsHide: true });
  const closed = new Promise(resolve => child.once('close', (code, signal) => resolve({ code, signal })));
  return { child, closed };
}

async function terminate({ child, closed }, tree = false) {
  if (child.pid && tree && process.platform !== 'win32') {
    try { process.kill(-child.pid, 'SIGKILL'); } catch (error) { if (error.code !== 'ESRCH') throw error; }
  }
  if (child.pid && child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
  return closed;
}

export async function buildHost(root, signal, options = {}) {
  signal?.throwIfAborted();
  const start = performance.now();
  const cwd = join(root, 'src-tauri');
  const manifest = join(cwd, 'Cargo.toml');
  const env = childEnv();
  const cargo = options.command ?? 'cargo';
  const args = options.args ?? ['test', '--lib', '--locked', '--offline', '--no-run', '--message-format=json'];
  const windows = process.platform === 'win32';
  const job = fileURLToPath(new URL('./cargo-job.ps1', import.meta.url));
  const proc = launch(windows ? 'powershell.exe' : cargo, windows ?
    ['-NoProfile', '-NonInteractive', '-File', job, cargo, ...args] : args, {
    cwd, env, stdio: ['ignore', 'pipe', 'pipe'], detached: !windows,
  });
  let bad = false, stopped;
  const stop = () => { bad = true; stopped ??= terminate(proc, true); };
  proc.child.on('error', stop);
  proc.child.stderr.resume();
  const rows = [];
  lines(proc.child.stdout, row => {
    if (row?.reason === 'build-finished' || (row?.target?.name === 'vrccm_lib' && row.profile?.test)) {
      if (rows.length >= 16) stop();
      else rows.push(row);
    }
  }, stop, 8 * FRAME);
  const timer = setTimeout(stop, 300000);
  signal?.addEventListener('abort', stop, { once: true });
  if (signal?.aborted) stop();
  try {
    const { code } = await proc.closed;
    await stopped;
    if (bad || code !== 0) throw new RustHostError('Offline Cargo build unavailable, interrupted or failed; run cargo test --lib --locked --offline --no-run in src-tauri');
    const executable = await realpath(selectHost(rows, manifest));
    if (!(await lstat(executable)).isFile()) throw new RustHostError('Cargo test executable unavailable');
    return { executable, buildMs: elapsed(start) };
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener('abort', stop);
  }
}

function sameFile(a, b) { return a.dev === b.dev && a.ino === b.ino; }

async function databaseIdentity(root) {
  const path = join(root, 'case.db');
  const info = await lstat(path, { bigint: true });
  if (!info.isFile() || info.isSymbolicLink() || info.nlink !== 1n || await realpath(path) !== path) {
    throw new RustHostError('Case database ownership changed');
  }
  return info;
}

function exactKeys(row, ...keys) {
  return Object.keys(row).length === keys.length + 3 && keys.every(key => Object.hasOwn(row, key));
}

async function checkRoot(root, identity) {
  const now = await lstat(root, { bigint: true });
  if (!now.isDirectory() || now.isSymbolicLink() || !sameFile(now, identity) || await realpath(root) !== root) {
    throw new RustHostError('Case directory ownership changed');
  }
}

const drawerTiles = ['P042.png', 'P043.png', 'P099.png'];

async function checkFiles(root, parent = root, drawer = false) {
  for (const name of await readdir(parent)) {
    const path = join(parent, name);
    const info = await lstat(path);
    if (info.isSymbolicLink() || await realpath(path) !== path || (info.isFile() && info.nlink !== 1)) {
      throw new RustHostError('Unexpected link in case directory');
    }
    if (info.isDirectory()) {
      if (parent !== root || !['profile', 'temp', ...(drawer ? ['tiles'] : [])].includes(name)) throw new RustHostError('Unexpected case directory');
      await checkFiles(root, path, drawer);
    } else if (!info.isFile() || !(parent === root && ['case.db', 'case.db-wal', 'case.db-shm', 'case.db-journal'].includes(basename(path)) ||
      drawer && parent === join(root, 'tiles') && drawerTiles.includes(name))) {
      throw new RustHostError('Unexpected case file');
    }
  }
}

async function requireDrawerTiles(directory) {
  const tiles = await readdir(join(directory, 'tiles')).catch(() => []);
  if (tiles.length !== drawerTiles.length || !drawerTiles.every(name => tiles.includes(name))) {
    throw new RustHostError('Drawer fixture tiles unavailable');
  }
}

const deferred = () => {
  const value = Promise.withResolvers();
  void value.promise.catch(() => {});
  return value;
};

function stringList(list, size) {
  return Array.isArray(list) && list.length <= size && new Set(list).size === list.length &&
    list.every(value => typeof value === 'string' && value.length <= 80);
}

export async function withHost(build, caseId, seed, signal, use, afterExit, options = {}) {
  signal?.throwIfAborted();
  const start = performance.now();
  const drawer = scenarios.get(caseId)?.needsTiles === true;
  const parent = await realpath(tmpdir());
  const directory = await mkdtemp(join(parent, 'vrccm-rust-'));
  const identity = await lstat(directory, { bigint: true });
  const ready = deferred(), done = deferred(), pending = new Map();
  const nonce = randomUUID();
  let proc, fault, stopping, phase = 'init', sent = 0, received = 0, rejected = 0;
  function fail(message) {
    if (fault) return;
    fault = new RustHostError(message);
    ready.reject(fault);
    done.reject(fault);
    for (const call of pending.values()) call.reject(fault);
    pending.clear();
    if (proc) stopping = terminate(proc);
  }
  const abort = () => fail('Rust fixture interrupted');
  function send(row) {
    if (fault) throw fault;
    const text = JSON.stringify({ version: 1, nonce, ...row }) + '\n';
    if (Buffer.byteLength(text) > (row.kind === 'init' ? FRAME : REQUEST)) {
      fail('Rust fixture request too large');
      throw fault;
    }
    proc.child.stdin.write(text);
  }
  async function wait(value, ms, reason) {
    try { return await bounded(value, ms); }
    catch (error) {
      if (error.name !== 'TimeoutError') throw error;
      fail(reason);
      throw fault;
    }
  }
  try {
    await checkRoot(directory, identity);
    const profile = join(directory, 'profile'), temp = join(directory, 'temp');
    await mkdir(profile);
    await mkdir(temp);
    await checkRoot(directory, identity);
    await checkFiles(directory);
    const env = Object.fromEntries(Object.entries(childEnv()).filter(([key]) =>
      !/^(HOME|USERPROFILE|APPDATA|LOCALAPPDATA|TEMP|TMP|TMPDIR|VRCCM_BENCH_.*)$/i.test(key)));
    proc = launch(build.executable, build.args ?? ['--ignored', '--exact', 'agent_fixture::wire::serve', '--nocapture', '--test-threads=1'], {
      cwd: directory, env: { ...env, HOME: profile, USERPROFILE: profile, APPDATA: profile, LOCALAPPDATA: profile,
        TEMP: temp, TMP: temp, TMPDIR: temp }, stdio: ['pipe', 'pipe', 'pipe'],
    });
    proc.child.on('error', () => fail('Rust fixture process unavailable'));
    proc.child.stdin.on('error', () => fail('Rust fixture input unavailable'));
    proc.child.stdout.resume();
    lines(proc.child.stderr, row => {
      if (fault) return;
      if (row?.version !== 1 || row.nonce !== nonce) throw new Error();
      if (phase === 'init' && row.kind === 'ready' && exactKeys(row, 'commands', 'substitutions', 'initialFavorites') && stringList(row.commands, 32) && row.commands.length &&
          row.commands.every(cmd => /^[a-z_]+$/.test(cmd)) && stringList(row.substitutions, 16) &&
          stringList(row.initialFavorites, 128) && row.initialFavorites.every(id => /^wrld_00000000-0000-4000-8000-000000000\d{3}$/.test(id))) {
        phase = 'calls';
        ready.resolve(row);
      } else if (phase === 'calls' && row.kind === 'result' && Number.isInteger(row.id) && pending.has(row.id) &&
          typeof row.ok === 'boolean' && (row.ok ? exactKeys(row, 'id', 'ok', 'value') : exactKeys(row, 'id', 'ok'))) {
        const call = pending.get(row.id);
        pending.delete(row.id);
        received++;
        if (row.ok) call.resolve(row.value);
        else { rejected++; call.reject(new Error('Rust fixture command rejected')); }
      } else if (phase === 'finish' && row.kind === 'done' && exactKeys(row, 'processed', 'rejected') && row.processed === sent && received === sent && row.rejected === rejected) {
        phase = 'done';
        done.resolve({ processed: sent, rejected });
      } else throw new Error();
    }, () => fail('Invalid or uncorrelated Rust fixture response'));
    void proc.closed.then(({ code }) => {
      if (phase !== 'done' || code !== 0) fail('Rust fixture exited without a successful handshake');
    });
    signal?.addEventListener('abort', abort, { once: true });
    if (signal?.aborted) abort();
    send({ kind: 'init', case: caseId, seed });
    const meta = await wait(ready.promise, options.readyMs ?? 30000, 'Rust fixture readiness timed out');
    await checkRoot(directory, identity);
    const database = await databaseIdentity(directory);
    if (drawer) { await checkFiles(directory, directory, true); await requireDrawerTiles(directory); }
    const readyMs = elapsed(start);
    const invoke = async (cmd, args) => {
      if (fault) throw fault;
      if (phase !== 'calls' || sent >= CALLS || typeof cmd !== 'string' || !/^[a-z_]{1,80}$/.test(cmd)) {
        fail('Invalid or excessive Rust fixture invocation');
        throw fault;
      }
      const id = ++sent;
      const call = deferred();
      pending.set(id, call);
      send({ kind: 'invoke', id, cmd, args });
      return wait(call.promise, options.requestMs ?? 5000, 'Rust fixture request timed out');
    };
    const value = await use({ invoke, admitted: meta.commands, substitutions: meta.substitutions,
      initialFavorites: meta.initialFavorites, directory });
    if (fault) throw fault;
    if (pending.size) throw new RustHostError('Rust fixture calls still pending at teardown');
    const teardown = performance.now();
    phase = 'finish';
    send({ kind: 'finish', id: sent });
    proc.child.stdin.end();
    const [{ code }, summary] = await wait(Promise.all([proc.closed, done.promise]), options.finishMs ?? 5000,
      'Rust fixture shutdown timed out');
    if (fault) throw fault;
    if (code !== 0) throw new RustHostError('Rust fixture exit failed');
    await options.afterChildExit?.(directory);
    await checkRoot(directory, identity);
    await checkFiles(directory, directory, drawer);
    if (drawer) await requireDrawerTiles(directory);
    if (!sameFile(database, await databaseIdentity(directory))) throw new RustHostError('Case database ownership changed');
    const dbPath = join(directory, 'case.db');
    const inspectionStart = performance.now();
    const inspection = afterExit ? await afterExit(dbPath) : undefined;
    const inspectionMs = elapsed(inspectionStart);
    if (fault) throw fault;
    await checkRoot(directory, identity);
    if (!sameFile(database, await databaseIdentity(directory))) throw new RustHostError('Case database ownership changed');
    return { value, inspection, summary, timings: { readyMs, shutdownMs: elapsed(teardown) - inspectionMs, inspectionMs } };
  } finally {
    signal?.removeEventListener('abort', abort);
    if (proc) await (stopping ?? terminate(proc));
    try {
      await checkRoot(directory, identity);
      await checkFiles(directory, directory, drawer);
      await rm(directory, { recursive: true, maxRetries: 3 });
    } catch { throw new RustHostError('Rust fixture scratch cleanup could not be verified'); }
  }
}
