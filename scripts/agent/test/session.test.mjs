import test from 'node:test';
import assert from 'node:assert/strict';
import { cp, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { setTimeout as delay } from 'node:timers/promises';
import { execFile, fork } from 'node:child_process';
import { once } from 'node:events';
import { createConnection } from 'node:net';
import { endpoint, frame, nonce, sign } from '../session.mjs';
import { bounded } from '../deadline.mjs';
import { promisify } from 'node:util';
import { BACK, makeRecipe } from '../registry.mjs';
import { doctor, stop, warmVerify, sessionFile } from '../session.mjs';
import { childEnv, fingerprint } from '../workspace.mjs';

test('Rust recipes are refused by the warm client before discovery', async () => {
  const recipe = makeRecipe('worlds.tags', false, 'desktop', true);
  await assert.rejects(warmVerify('unavailable-checkout', recipe), /Rust.*cold/i);
});

async function scratch(t) {
  const root = await mkdtemp(join(tmpdir(), 'vrccm-session-'));
  await mkdir(join(root, 'scripts'));
  for (const path of ['src', 'scripts/agent', 'scripts/agent.mjs', 'index.html', 'tsconfig.json', 'vite.config.ts',
    'vitest.config.ts', 'package.json', 'package-lock.json']) await cp(path, join(root, path), { recursive:true });
  await symlink(join(process.cwd(), 'node_modules'), join(root, 'node_modules'), 'junction');
  t.after(async () => {
    await stop(root);
    await rm(root, { recursive:true, force:true, maxRetries:3 });
  });
  return root;
}
async function cli(root, ...args) {
  const { stdout } = await promisify(execFile)(process.execPath, ['scripts/agent.mjs', ...args, '--json'],
    { cwd:root, env:childEnv(), timeout:70000, windowsHide:true });
  return JSON.parse(stdout);
}
async function waitFor(root, predicate, ms = 10000) {
  const end = Date.now() + ms;
  do {
    if (predicate((await doctor(root)).session)) return;
    await delay(40);
  } while (Date.now() < end);
  assert.fail('worker state did not converge');
}
async function drawerWidth(root, result) {
  const check = result.checks.find(c => c.id === BACK);
  assert.equal(check.status, 'pass', JSON.stringify(check));
  const file = check.evidence.find(p => p.endsWith('steps.json'));
  return JSON.parse(await readFile(join(root, file), 'utf8')).steps.find(s => s.step === 'drawer').clip.width;
}

test('separate CLI invocations reuse only the renderer; edited CSS is measured from disk', { timeout: 90000 }, async t => {
  const root = await scratch(t);
  assert.equal((await cli(root, 'doctor')).session.state, 'absent');
  const first = await cli(root, 'verify', BACK, '--shots', '--warm');
  const second = await cli(root, 'rerun', '--warm');
  assert.equal(first.mode, 'cold');
  assert.equal(second.mode, 'warm');
  assert.notEqual(first.runId, second.runId);
  assert.equal(await drawerWidth(root, second), 380);
  const css = join(root, 'src/styles.css');
  await writeFile(css, (await readFile(css, 'utf8')) + '\n.drawer {width: 354px !important;}\n');
  const edited = await cli(root, 'rerun', '--warm');
  assert.notEqual(edited.fingerprint, second.fingerprint);
  assert.equal(await drawerWidth(root, edited), 354);
  assert.equal((await cli(root, 'stop')).state, 'stopped');
  assert.equal((await cli(root, 'doctor')).session.state, 'absent');
  assert.equal((await cli(root, 'stop')).state, 'absent');
});

test('foreign descriptors are rejected and never used to stop a different checkout', async t => {
  const a = await scratch(t), b = await scratch(t);
  await warmVerify(a, makeRecipe(BACK));
  const foreign = await sessionFile(b);
  await cp(await sessionFile(a), foreign, { force:false, errorOnExist:true });
  try {
    await assert.rejects(stop(b), /owner|foreign/i);
    assert.equal((await doctor(a)).session.state, 'ready');
    assert.equal((await doctor(b)).session.state, 'unverified');
  } finally { await rm(foreign); }
  assert.equal((await doctor(b)).session.state, 'absent');
  const stale = join(a, 'scripts/agent/README.md');
  await writeFile(stale, 'changed harness');
  assert.equal((await doctor(a)).session.compatible, false);
  await assert.rejects(warmVerify(a, makeRecipe(BACK)), /stale|revision/i);
});

test('idle expiry is not prolonged by status probes', async t => {
  const root = await scratch(t);
  await warmVerify(root, makeRecipe(BACK), { idleMs: 750 });
  await waitFor(root, s => s.state === 'absent');
});

test('disconnect aborts the one active writer; busy stop never interrupts the run', async t => {
  const root = await scratch(t);
  await warmVerify(root, makeRecipe(BACK));
  const pointer = join(root, 'artifacts/agent/last.json');
  const original = await readFile(pointer, 'utf8');
  const controller = new AbortController();
  const running = warmVerify(root, makeRecipe('worlds.tags', true), { signal:controller.signal });
  const failed = assert.rejects(running, /interrupted|abort|lost/i);
  await waitFor(root, s => s.busy);
  await assert.rejects(stop(root), /busy/i);
  assert.equal((await doctor(root)).session.busy, true, 'refused stop must not initiate shutdown');
  await assert.rejects(warmVerify(root, makeRecipe(BACK)), /busy/i);
  controller.abort();
  await failed;
  await waitFor(root, s => !s.busy);
  assert.equal(await readFile(pointer, 'utf8'), original);
});

test('an authenticated Rust request does not start work in the browser worker', async t => {
  const root = await scratch(t);
  await warmVerify(root, makeRecipe(BACK));
  const record = JSON.parse(await readFile(await sessionFile(root), 'utf8'));
  const expected = await fingerprint(root);
  const socket = createConnection(endpoint(record));
  try {
    const { challenge } = await frame(socket, 512, 2500);
    const message = { kind: 'run', expected, recipe: makeRecipe('worlds.tags', false, 'desktop', true) };
    const token = nonce();
    socket.write(JSON.stringify({ message, token, proof: sign(record, 'client', challenge, token, message) }) + '\n');
    assert.match((await frame(socket, 4096, 2500)).result.error, /Rust.*cold/i);
  } finally { socket.destroy(); }
  assert.equal((await doctor(root)).session.state, 'ready');
});

test('the worker itself refuses stop during a run without closing either socket', async t => {
  const root = await scratch(t);
  await warmVerify(root, makeRecipe(BACK));
  const record = JSON.parse(await readFile(await sessionFile(root), 'utf8'));
  const running = warmVerify(root, makeRecipe('worlds.tags', true));
  const result = running.catch(() => null);
  await waitFor(root, s => s.busy);
  const socket = createConnection(endpoint(record));
  try {
    const { challenge } = await frame(socket, 512, 2500);
    const message = { kind:'stop' }, token = nonce();
    socket.write(JSON.stringify({ message, token, proof:sign(record, 'client', challenge, token, message) }) + '\n');
    assert.match((await frame(socket, 4096, 2500)).result.error, /busy/i);
  } finally { socket.destroy(); }
  assert.equal((await result)?.checks[0].status, 'pass');
  assert.equal((await doctor(root)).session.state, 'ready');
});

test('termination drains an accepted run and releases its lock before exit', { timeout:30000 }, async t => {
  const root = await scratch(t);
  // Windows taskkill is not a graceful signal. Emit the signal inside an owned test child.
  const bootstrap = join(root, 'simulate-signal.mjs');
  await writeFile(bootstrap, `import './scripts/agent/worker.mjs';\nprocess.on('message', msg => { if (msg === 'terminate') process.emit('SIGTERM'); });`);
  const child = fork(bootstrap, [], { cwd:root, env:childEnv(), stdio:['ignore','ignore','ignore','ipc'], windowsHide:true });
  const exited = once(child, 'exit');
  const ready = once(child, 'message');
  child.send({ idleMs:10000 });
  assert.equal((await bounded(ready, 5000))[0].ready, true);
  const running = warmVerify(root, makeRecipe('worlds.drawer', true)).catch(() => null);
  await waitFor(root, s => s.busy);
  const lock = join(root, 'artifacts/agent/active');

  for (let i = 0; i < 100 && !await readFile(lock).catch(() => null); i++) await delay(10);
  assert.ok(await readFile(lock));
  child.send('terminate');
  await bounded(exited, 10000);
  await running;
  await assert.rejects(readFile(lock), { code:'ENOENT' });
  await assert.rejects(readFile(join(root, 'artifacts/agent/last.json')), { code:'ENOENT' });
});

test('an unreachable owner is not silently replaced or treated as a pass', async t => {
  const root = await scratch(t);
  await warmVerify(root, makeRecipe(BACK));
  const file = await sessionFile(root);
  const copy = await readFile(file);
  await stop(root);
  await writeFile(file, copy, { flag:'wx', mode:0o600 });
  try {
    await assert.rejects(warmVerify(root, makeRecipe(BACK)), /lost|unavailable|unreachable/i);
    assert.equal((await doctor(root)).session.state, 'unreachable');
  } finally { await rm(file); }
});
