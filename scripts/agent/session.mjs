import { fork } from 'node:child_process';
import { createHash, createHmac, randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { access, lstat, mkdir, readFile, realpath } from 'node:fs/promises';
import { createConnection } from 'node:net';
import { homedir, tmpdir } from 'node:os';
import { isAbsolute, join, relative } from 'node:path';
import { bounded } from './deadline.mjs';
import { UsageError, validate } from './registry.mjs';
import { canonicalRecipe, childEnv, fingerprint } from './workspace.mjs';

const windows = process.platform === 'win32';
const protocol = 1;
const unavailable = 'Unverified session owner. Use --cold; check the previous worker manually.';
const lost = 'Worker unavailable or connection lost. No automatic retry; check doctor.';
const packages = ['playwright', 'playwright-core', 'vite', 'vitest', '@vitejs/plugin-react', 'react', 'react-dom'];
const hex = /^[a-f0-9]{64}$/;
export const nonce = () => randomBytes(32).toString('hex');
const digest = text => createHash('sha256').update(text).digest('hex');

export async function sessionFile(root) {
  const tmp = await realpath(tmpdir());
  const home = await realpath(homedir());
  const rel = relative(home, tmp);
  if (windows && (!rel || rel.startsWith('..') || isAbsolute(rel))) throw new UsageError(unavailable);
  const dir = join(tmp, windows ? 'vrccm-agent' : `vrccm-agent-${process.getuid()}`);
  await mkdir(dir, { recursive:true, mode:0o700 });
  const info = await lstat(dir);
  if (!info.isDirectory() || info.isSymbolicLink() || !windows && (info.uid !== process.getuid() || (info.mode & 0o077))) {
    throw new UsageError(unavailable);
  }
  const path = await realpath(root);
  return join(dir, `${digest(windows ? path.toLowerCase() : path)}.json`);
}

export async function revision(root) {
  const versions = await Promise.all(packages.map(async name =>
    JSON.parse(await readFile(join(root, 'node_modules', name, 'package.json'), 'utf8')).version));
  return digest(JSON.stringify([process.version, versions, await fingerprint(root, true)]));
}

export async function newOwner(root) {
  const file = await sessionFile(root);
  return { protocol, scope: digest(file), instance: nonce(), secret: nonce(), pid: process.pid,
    started: Date.now(), revision: await revision(root) };
}

async function owner(root) {
  const file = await sessionFile(root);
  try {
    const st = await lstat(file);
    if (!st.isFile() || st.size > 2048 || st.nlink !== 1 || !windows && (st.uid !== process.getuid() || st.mode & 0o077)) throw new Error();
    const value = JSON.parse(await readFile(file, 'utf8'));
    if (value.protocol !== protocol || value.scope !== digest(file) || !Number.isSafeInteger(value.pid) ||
        !Number.isSafeInteger(value.started) || ![value.revision, value.instance, value.secret].every(v => typeof v === 'string' && hex.test(v))) throw new Error();
    return value;
  } catch (error) {
    if (error.code === 'ENOENT') return null;

    throw new UsageError(unavailable);
  }
}

export function endpoint(record) {
  return windows ? `\\\\.\\pipe\\vrccm-${record.instance}` : join(tmpdir(), `vrccm-${record.instance.slice(0, 32)}.sock`);
}

// Bind both directions to this particular worker and connection. The capability
// stays in private user storage and is not sent to an unverified listener.
export function sign(record, ...fields) {
  const { secret, scope, instance, started, pid, revision } = record;
  return createHmac('sha256', secret).update(JSON.stringify([protocol, scope, instance, started, pid, revision, ...fields])).digest('hex');
}

export function frame(socket, max, ms) {
  return new Promise((resolve, reject) => {
    let buffer = '';
    const timer = setTimeout(fail, ms);
    function clear() {
      clearTimeout(timer);
      socket.off('data', receive);
      socket.off('close', fail);
      socket.off('error', fail);
    }
    function fail() { clear(); reject(new UsageError(lost)); }
    function receive(chunk) {
      buffer += chunk;
      if (Buffer.byteLength(buffer) > max) return fail();
      if (!buffer.includes('\n')) return;
      clear();
      try { resolve(JSON.parse(buffer)); } catch { fail(); }
    }
    socket.setEncoding('utf8');
    socket.on('data', receive);
    socket.once('close', fail);
    socket.once('error', fail);
  });
}

async function request(record, message, signal) {

  signal?.throwIfAborted();
  const socket = createConnection(endpoint(record));
  socket.on('error', () => {});
  const cancel = () => socket.destroy();
  signal?.addEventListener('abort', cancel, { once:true });
  try {
    const { challenge, proof } = await frame(socket, 512, 2500);

    if (!hex.test(challenge) || proof !== sign(record, 'worker', challenge)) throw new UsageError(unavailable);
    const token = nonce();
    socket.write(JSON.stringify({ token, message, proof:sign(record, 'client', challenge, token, message) }) + '\n');

    const { result, mac } = await frame(socket, 65536, message.kind === 'run' ? 185000 : 10000);

    if (mac !== sign(record, 'result', token, result)) throw new UsageError(unavailable);
    if (result.error) throw new UsageError(result.error);
    return result;
  } catch (error) {

    throw error instanceof UsageError ? error : new UsageError(lost);
  } finally {
    signal?.removeEventListener('abort', cancel);
    socket.destroy();
  }
}

async function start(root, idleMs) {

  const child = fork(new URL('./worker.mjs', import.meta.url), [], { cwd:root, detached:true, execArgv:[],
    env:childEnv(), stdio:['ignore','ignore','ignore','ipc'], windowsHide:true });
  try {
    const ready = Promise.race([once(child, 'message'), once(child, 'exit').then(() => { throw new UsageError(lost); })]);
    child.send({ idleMs });
    const [message] = await bounded(ready, 60000);
    if (!message.ready) throw new UsageError('Worker startup busy or unavailable. Use --cold.');
    const record = await owner(root);
    if (!record || record.pid !== child.pid || record.instance !== message.instance) throw new UsageError(unavailable);
    return record;
  } finally {
    if (child.connected) child.disconnect();
    child.channel?.unref?.();
    child.unref();
  }
}

export async function warmVerify(root, recipe, { previous, signal, idleMs = 300000 } = {}) {
  const canonical = canonicalRecipe(recipe);
  if (canonical.backend === 'rust') throw new UsageError('Rust verification is cold only');
  const expected = await fingerprint(root);
  const current = await revision(root);
  const record = await owner(root) ?? await start(root, idleMs);
  if (record.revision !== current) throw new UsageError('Stale worker revision; run stop before restarting or use --cold.');
  return request(record, { kind:'run', recipe:canonical, previous, expected }, signal);
}

export async function stop(root) {
  const record = await owner(root);
  if (!record) return { state:'absent' };
  return request(record, { kind:'stop' });
}

export async function doctor(root) {
  const checks = {};
  try { validate(root); checks.registry = true; } catch { checks.registry = false; }
  let current;
  try { current = await revision(root); checks.dependencies = true; } catch { checks.dependencies = false; }
  try {
    const { chromium } = await import('playwright');
    await access(chromium.executablePath());
    checks.chromium = true;
  } catch { checks.chromium = false; }
  try { await access(join(root, 'artifacts/agent/active')); checks.unlocked = false; }
  catch (error) { checks.unlocked = error.code === 'ENOENT'; }
  let session = { state:'absent', busy:false, compatible:true, idleMs:0 };
  try {
    const record = await owner(root);
    if (record) session = { ...await request(record, { kind:'health' }), compatible:record.revision === current };
  } catch (error) {
    session = { state:error.message === lost ? 'unreachable' : 'unverified', busy:false, compatible:false, idleMs:null };
  }
  const hint = !checks.dependencies ? 'Run npm install to provision project dependencies.'
    : !checks.chromium ? 'Run npm exec --no -- playwright install chromium once before verification.'
    : !checks.registry ? 'Check feature paths and declarations with list.'
    : !checks.unlocked ? 'Wait for the current verification to drain.'
    : !session.compatible ? 'Use --cold. Only stop a verified idle worker.' : undefined;
  return { ready:Object.values(checks).every(Boolean), checks, session, hint };
}
